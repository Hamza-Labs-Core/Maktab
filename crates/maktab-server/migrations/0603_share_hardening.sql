-- 0603_share_hardening.sql - S06-02 review hardening for sharing.
--
-- Applied independently on each regional primary after 0602_acl.sql. Nothing here is
-- replicated across regions.
--
-- * A Private Vault item may be inserted only under another Vault item or directly under
--   the workspace root. 0601_drive.sql enforced the Vault-parent rule on UPDATE only.
-- * `share_links.token_box` keeps the link secret sealed under a regional key, bound to
--   the tenant, workspace, link and generation, so a holder of link management can copy
--   the URL again. `guard_share_link()` treats it as part of the secret and pins `pg_temp`
--   last in its search path.
-- * `share_receipts` binds an `Idempotency-Key` to its actor, operation, target and a keyed
--   request digest, written in the same transaction as the sharing change it records.
-- * `ownership_transfers` holds the one pending transfer of an item until its successor
--   accepts it in their own authenticated request. A row is never updated: it is
--   inserted, and deleted when accepted, cancelled or replaced.
-- * `link_failures` is the shared store of failed passcode and one-time-code attempts,
--   one row per link and source pseudonym, behind the exponential back-off and the daily
--   cap. One visitor cannot use it to lock another out. `link_pressure` is the per-link
--   daily total behind the high ceiling that makes a link ask for a one-time code, with
--   the day of its last alert and the slow lane for passcode checks at the ceiling. Both
--   hold counters only, and the sweeper removes rows more than a day old.
-- * `link_challenges.passcode_checked` records whether a challenge checked the passcode.
-- * Every table ENABLEs and FORCEs row-level security under the same tenant, workspace
--   and region policy as the rest of Drive.

BEGIN;

CREATE FUNCTION validate_vault_insert() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    p_vault boolean;
    p_parent uuid;
BEGIN
    IF NOT NEW.vault OR NEW.parent_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT vault, parent_id
      INTO p_vault, p_parent
      FROM public.drive_items
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND item_id = NEW.parent_id;
    -- A missing parent is refused by `validate_drive_item_parent`.
    IF FOUND AND NOT p_vault AND p_parent IS NOT NULL THEN
        RAISE EXCEPTION 'vault boundary violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER check_vault_insert BEFORE INSERT ON drive_items
    FOR EACH ROW EXECUTE FUNCTION validate_vault_insert();

-- Both migrations ship together, so no link exists without its box.
ALTER TABLE share_links
    ADD COLUMN token_box bytea NOT NULL CHECK (octet_length(token_box) BETWEEN 48 AND 256);

CREATE OR REPLACE FUNCTION guard_share_link() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.link_id, NEW.item_id) IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.link_id, OLD.item_id) THEN
        RAISE EXCEPTION 'immutable share link binding';
    END IF;
    IF OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at THEN
        RAISE EXCEPTION 'revoked share link cannot be restored';
    END IF;
    IF NEW.generation < OLD.generation THEN
        RAISE EXCEPTION 'share link generation cannot decrease';
    END IF;
    IF NEW.generation = OLD.generation
       AND (NEW.token_mac, NEW.token_box, NEW.audience, NEW.role, NEW.tiles_only,
            NEW.passcode_phc, NEW.otp_required, NEW.expires_at, NEW.revoked_at)
           IS DISTINCT FROM
           (OLD.token_mac, OLD.token_box, OLD.audience, OLD.role, OLD.tiles_only,
            OLD.passcode_phc, OLD.otp_required, OLD.expires_at, OLD.revoked_at) THEN
        RAISE EXCEPTION 'share link change must raise generation';
    END IF;
    -- A new secret always comes with its own box.
    IF NEW.token_mac IS DISTINCT FROM OLD.token_mac
       AND NEW.token_box IS NOT DISTINCT FROM OLD.token_box THEN
        RAISE EXCEPTION 'share link secret and box must change together';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TABLE share_receipts (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    op_id uuid NOT NULL,
    actor_id uuid NOT NULL,
    operation text NOT NULL CHECK (octet_length(operation) BETWEEN 1 AND 64),
    target_id uuid NOT NULL,
    request_mac bytea NOT NULL CHECK (octet_length(request_mac) = 32),
    result bytea NOT NULL CHECK (octet_length(result) <= 256),
    created_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, op_id),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces
);

CREATE INDEX share_receipts_by_age ON share_receipts (tenant_id, workspace_id, created_at);

CREATE TABLE ownership_transfers (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    from_owner uuid NOT NULL,
    successor uuid NOT NULL,
    created_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, item_id),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items ON DELETE CASCADE,
    CHECK (from_owner <> successor),
    CHECK (expires_at > created_at),
    CHECK (expires_at <= created_at + interval '7 days')
);

-- An offer is dated by the application. One dated in the future would outlive the seven
-- days, so it is refused, with a small allowance for clock skew.
CREATE FUNCTION validate_transfer_offer() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.created_at > pg_catalog.statement_timestamp() + interval '5 minutes' THEN
        RAISE EXCEPTION 'ownership transfer dated in the future';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER check_transfer_offer BEFORE INSERT ON ownership_transfers
    FOR EACH ROW EXECUTE FUNCTION validate_transfer_offer();

CREATE TABLE link_failures (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    link_id uuid NOT NULL,
    source_mac bytea NOT NULL CHECK (octet_length(source_mac) = 32),
    failures integer NOT NULL CHECK (failures >= 0),
    day bigint NOT NULL,
    day_failures integer NOT NULL CHECK (day_failures >= 0),
    blocked_until timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, link_id, source_mac),
    FOREIGN KEY (tenant_id, workspace_id, link_id) REFERENCES share_links ON DELETE CASCADE
);

CREATE TABLE link_pressure (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    link_id uuid NOT NULL,
    day bigint NOT NULL,
    day_failures integer NOT NULL CHECK (day_failures >= 0),
    -- The day the link's ceiling alert was last raised: one alert per link and day.
    alerted_day bigint,
    -- The slow lane of a link at its ceiling: passcode checks run in `lane_minute`.
    lane_minute bigint NOT NULL DEFAULT 0,
    lane_checks integer NOT NULL DEFAULT 0 CHECK (lane_checks >= 0),
    PRIMARY KEY (tenant_id, workspace_id, link_id),
    FOREIGN KEY (tenant_id, workspace_id, link_id) REFERENCES share_links ON DELETE CASCADE
);

-- A challenge records whether it checked the passcode before its code was mailed. A link
-- at its daily ceiling mails the code first, so redeeming such a code checks the passcode
-- whatever the day. Written once with the challenge: the app role may update only
-- `attempts` and `consumed_at` (0602_acl.sql).
ALTER TABLE link_challenges ADD COLUMN passcode_checked boolean NOT NULL DEFAULT false;

-- Migration-only helper, as in 0601_drive.sql and 0602_acl.sql.
CREATE FUNCTION drive_rls(rel regclass) RETURNS void LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', rel);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', rel);
    EXECUTE format('CREATE POLICY drive_only ON %s USING
        (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))
        WITH CHECK (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))', rel);
END;
$$;

SELECT drive_rls('share_receipts'),
       drive_rls('ownership_transfers'),
       drive_rls('link_failures'),
       drive_rls('link_pressure');

DROP FUNCTION drive_rls(regclass);

ALTER POLICY drive_only ON share_receipts TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON ownership_transfers TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON link_failures TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON link_pressure TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

REVOKE ALL ON FUNCTION validate_vault_insert() FROM PUBLIC;
REVOKE ALL ON FUNCTION validate_transfer_offer() FROM PUBLIC;

REVOKE ALL ON share_receipts, ownership_transfers, link_failures, link_pressure FROM PUBLIC;

-- Runtime application role. A receipt is written once and never changed. A pending
-- transfer is only inserted and deleted. Failure counters move only through the listed
-- columns. The sealed link secret is written with the link and replaced with its secret.
GRANT SELECT, INSERT ON share_receipts TO maktab_drive_app;
GRANT SELECT, INSERT, DELETE ON ownership_transfers TO maktab_drive_app;
GRANT SELECT, INSERT ON link_failures TO maktab_drive_app;
GRANT UPDATE (failures, day, day_failures, blocked_until) ON link_failures TO maktab_drive_app;
GRANT SELECT, INSERT ON link_pressure TO maktab_drive_app;
GRANT UPDATE (day, day_failures, alerted_day, lane_minute, lane_checks)
    ON link_pressure TO maktab_drive_app;
GRANT UPDATE (token_box) ON share_links TO maktab_drive_app;

-- The sweeper retires receipts older than seven days.
GRANT SELECT, DELETE ON share_receipts TO maktab_drive_purge;

-- It also removes failure counters more than a day old. It can read and delete them,
-- never write them.
GRANT SELECT, DELETE ON link_failures, link_pressure TO maktab_drive_purge;

COMMIT;

-- 0603_share_hardening.sql - S06-02 review hardening for sharing.
--
-- Applied independently on each regional primary after 0602_acl.sql. Nothing here is
-- replicated across regions.
--
-- * A Private Vault item may be inserted only under another Vault item or directly under
--   the workspace root. 0601_drive.sql enforced the Vault-parent rule on UPDATE only.
-- * `guard_share_link()` pins `pg_temp` last in its search path.
-- * `share_receipts` binds an `Idempotency-Key` to its actor, operation, target and a keyed
--   request digest, written in the same transaction as the sharing change it records.
-- * `ownership_transfers` holds the one pending transfer of an item until its successor
--   accepts it in their own authenticated request.
-- * `link_failures` is the shared, per-link store of failed passcode and one-time-code
--   attempts behind the exponential back-off and the daily cap. It holds counters only.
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

ALTER FUNCTION guard_share_link() SET search_path = pg_catalog, public, pg_temp;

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
    CHECK (expires_at > created_at)
);

CREATE TABLE link_failures (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    link_id uuid NOT NULL,
    failures integer NOT NULL CHECK (failures >= 0),
    day bigint NOT NULL,
    day_failures integer NOT NULL CHECK (day_failures >= 0),
    blocked_until timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, link_id),
    FOREIGN KEY (tenant_id, workspace_id, link_id) REFERENCES share_links ON DELETE CASCADE
);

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
       drive_rls('link_failures');

DROP FUNCTION drive_rls(regclass);

ALTER POLICY drive_only ON share_receipts TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON ownership_transfers TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON link_failures TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

REVOKE ALL ON FUNCTION validate_vault_insert() FROM PUBLIC;

REVOKE ALL ON share_receipts, ownership_transfers, link_failures FROM PUBLIC;

-- Runtime application role. A receipt is written once and never changed. A pending
-- transfer is replaced by deleting and inserting it: the one updatable column exists so
-- that acceptance may read the row FOR UPDATE, and it cannot change who the transfer
-- names. Failure counters only move through the listed columns.
GRANT SELECT, INSERT ON share_receipts TO maktab_drive_app;
GRANT SELECT, INSERT, DELETE ON ownership_transfers TO maktab_drive_app;
GRANT UPDATE (expires_at) ON ownership_transfers TO maktab_drive_app;
GRANT SELECT, INSERT ON link_failures TO maktab_drive_app;
GRANT UPDATE (failures, day, day_failures, blocked_until) ON link_failures TO maktab_drive_app;

-- The sweeper retires old receipts.
GRANT SELECT, DELETE ON share_receipts TO maktab_drive_purge;

COMMIT;

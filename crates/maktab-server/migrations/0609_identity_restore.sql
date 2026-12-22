-- 0609_identity_restore.sql - S06-02 follow-up: sign-outs, device removals and membership
-- changes survive a restore, and permission caches cannot match across one.
--
-- Applied independently in every regional database after 0608_tile_cleanup.sql. Nothing
-- here is replicated across regions.
--
-- * Every change that ends or narrows a session, a native sign-in, a device, a membership
--   or an organization binding appends an entry to the region's object-locked identity
--   ledger (outside PostgreSQL) and records the entry's id in `auth_ledger_applied` in the
--   same transaction. The functions below are the only way to make such a change, and
--   each one needs the entry id: `maktab_app` may update `web_sessions` only to extend
--   the idle deadline.
-- * A restored database is fenced (`auth_restore_state.reconcile_pending`) until the
--   restore reconcile has made every ledger entry it lacks again. While fenced, no one
--   can sign in (inserts of sessions, login and native transactions, devices and native
--   sign-ins are refused) and no session, refresh secret or socket ticket is honored.
--   `auth_restore_lift` then signs out every session and native sign-in issued before the
--   later of the restore point and the newest ledger entry, and opens the store.
-- * Drive: `drive_reconcile_lift` gives the workspace a new `restore_generation`. Cached
--   permission decisions are keyed by it as well as by the ACL epoch, which a restore
--   winds back, so a server that kept running cannot match an old decision.

BEGIN;

CREATE TABLE auth_ledger_applied (
    entry_id   uuid PRIMARY KEY,
    applied_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE auth_restore_state (
    singleton         boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    reconcile_pending boolean NOT NULL DEFAULT false
);

INSERT INTO auth_restore_state DEFAULT VALUES;

ALTER TABLE auth_ledger_applied ENABLE ROW LEVEL SECURITY;
ALTER TABLE auth_ledger_applied FORCE ROW LEVEL SECURITY;
ALTER TABLE auth_restore_state ENABLE ROW LEVEL SECURITY;
ALTER TABLE auth_restore_state FORCE ROW LEVEL SECURITY;

CREATE POLICY auth_ledger_applied_preauth ON auth_ledger_applied TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY auth_restore_state_preauth ON auth_restore_state TO maktab_preauth
    USING (true) WITH CHECK (true);

REVOKE ALL ON auth_ledger_applied, auth_restore_state FROM PUBLIC;
-- Append-only: an applied record is never changed or removed.
GRANT SELECT, INSERT ON auth_ledger_applied TO maktab_preauth;
GRANT SELECT, UPDATE (reconcile_pending) ON auth_restore_state TO maktab_preauth;

-- A session may only be extended by the app role; ending one takes a ledger entry.
REVOKE UPDATE ON web_sessions FROM maktab_app;
GRANT UPDATE (idle_until) ON web_sessions TO maktab_app;

-- Whether the store waits for its restore reconcile. A missing state row is a damaged
-- database: fenced.
CREATE FUNCTION auth_restore_pending()
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT coalesce((SELECT reconcile_pending FROM public.auth_restore_state), true);
$$;

-- No sign-in while fenced: every row a sign-in starts with is refused.
-- SECURITY DEFINER owned by `maktab_preauth` (NOLOGIN NOBYPASSRLS) so table-owner
-- inserts on non-superuser databases can invoke `auth_restore_pending()` without
-- granting EXECUTE on `auth_restore_pending()` to PUBLIC or the owner login.
CREATE FUNCTION auth_restore_fence_insert()
RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF public.auth_restore_pending() THEN
        RAISE EXCEPTION 'identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER web_sessions_restore_fence BEFORE INSERT ON web_sessions
    FOR EACH ROW EXECUTE FUNCTION auth_restore_fence_insert();
CREATE TRIGGER login_tx_restore_fence BEFORE INSERT ON login_tx
    FOR EACH ROW EXECUTE FUNCTION auth_restore_fence_insert();
CREATE TRIGGER socket_tickets_restore_fence BEFORE INSERT ON socket_tickets
    FOR EACH ROW EXECUTE FUNCTION auth_restore_fence_insert();
CREATE TRIGGER devices_restore_fence BEFORE INSERT ON devices
    FOR EACH ROW EXECUTE FUNCTION auth_restore_fence_insert();
CREATE TRIGGER native_tx_restore_fence BEFORE INSERT ON native_tx
    FOR EACH ROW EXECUTE FUNCTION auth_restore_fence_insert();
CREATE TRIGGER grant_families_restore_fence BEFORE INSERT ON grant_families
    FOR EACH ROW EXECUTE FUNCTION auth_restore_fence_insert();
REVOKE ALL ON FUNCTION auth_restore_fence_insert() FROM PUBLIC;

-- The definer role writes what the functions below write.
GRANT UPDATE ON org_members, org_identity_bindings TO maktab_preauth;
CREATE POLICY org_members_preauth ON org_members TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY org_identity_bindings_preauth_update ON org_identity_bindings
    FOR UPDATE TO maktab_preauth USING (true) WITH CHECK (true);
GRANT SELECT ON org_members TO maktab_preauth;
GRANT DELETE ON socket_tickets TO maktab_preauth;

-- Non-superuser owners temporarily assume `maktab_preauth` (with temporary schema CREATE)
-- to replace, drop, grant, and create functions owned by `maktab_preauth`.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_preauth;
    END IF;
END
$$;

ALTER FUNCTION auth_restore_pending() OWNER TO maktab_preauth;
ALTER FUNCTION auth_restore_fence_insert() OWNER TO maktab_preauth;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        SET LOCAL ROLE maktab_preauth;
    END IF;
END
$$;

-- Record a ledger entry as applied in the caller's transaction. Every change below names
-- its entry: a missing id refuses the change.
CREATE FUNCTION auth_record_applied(p_entry uuid)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_entry IS NULL THEN
        RAISE EXCEPTION 'an identity revocation needs its ledger entry' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO public.auth_ledger_applied (entry_id) VALUES (p_entry)
    ON CONFLICT (entry_id) DO NOTHING;
END;
$$;

-- The lookups and sign-in steps of 0401/0402 again, refused while fenced.

CREATE OR REPLACE FUNCTION auth_find_session(p_handle_mac bytea)
RETURNS SETOF web_sessions
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT * FROM public.web_sessions
     WHERE handle_mac = p_handle_mac AND NOT public.auth_restore_pending();
$$;

CREATE OR REPLACE FUNCTION auth_consume_login_tx(p_state_mac bytea, p_browser_mac bytea)
RETURNS SETOF login_tx
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.login_tx
       SET used_at = now()
     WHERE state_mac = p_state_mac
       AND browser_mac = p_browser_mac
       AND used_at IS NULL
       AND expires_at > now()
       AND NOT public.auth_restore_pending()
    RETURNING *;
$$;

CREATE OR REPLACE FUNCTION auth_consume_socket_ticket(p_ticket_mac bytea)
RETURNS bytea
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    DELETE FROM public.socket_tickets
     WHERE ticket_mac = p_ticket_mac
       AND expires_at > now()
       AND NOT public.auth_restore_pending()
    RETURNING handle_mac;
$$;

CREATE OR REPLACE FUNCTION auth_consume_native_tx(p_id uuid, p_jkt bytea)
RETURNS SETOF native_tx
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.native_tx
       SET used_at = now()
     WHERE id = p_id
       AND jkt = p_jkt
       AND used_at IS NULL
       AND expires_at > now()
       AND NOT public.auth_restore_pending()
    RETURNING *;
$$;

CREATE OR REPLACE FUNCTION auth_find_refresh(p_handle_mac bytea)
RETURNS TABLE (handle_mac bytea, family_id uuid, generation bigint, spent_at timestamptz,
               idle_until timestamptz, tenant_id uuid, device_id uuid, jkt bytea,
               policy_ver bigint, absolute_until timestamptz, revoked_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT r.handle_mac, r.family_id, r.generation, r.spent_at, r.idle_until,
           f.tenant_id, f.device_id, f.jkt, f.policy_ver, f.absolute_until, f.revoked_at
      FROM public.refreshes r
      JOIN public.grant_families f ON f.id = r.family_id
     WHERE r.handle_mac = p_handle_mac AND NOT public.auth_restore_pending();
$$;

-- 0402's rotation, refused while fenced; a reused secret revokes the family under the
-- ledger entry `p_entry`, which the caller appends before it commits.
DROP FUNCTION auth_rotate_refresh(bytea, bytea, bytea);
CREATE FUNCTION auth_rotate_refresh(
    p_handle_mac bytea, p_jkt bytea, p_successor bytea, p_entry uuid)
RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_family_id uuid;
    v_refresh   public.refreshes%ROWTYPE;
    v_family    public.grant_families%ROWTYPE;
    v_device    public.devices%ROWTYPE;
BEGIN
    IF public.auth_restore_pending() THEN
        RETURN 'invalid';
    END IF;
    -- Lock order as in 0402: device, then family, then refresh.
    SELECT r.family_id INTO v_family_id FROM public.refreshes r
     WHERE r.handle_mac = p_handle_mac;
    IF NOT FOUND THEN
        RETURN 'invalid';
    END IF;
    SELECT d.* INTO v_device
      FROM public.devices d
      JOIN public.grant_families f
        ON f.tenant_id = d.tenant_id AND f.device_id = d.device_id
     WHERE f.id = v_family_id
       FOR SHARE OF d;
    IF NOT FOUND THEN
        RETURN 'invalid';
    END IF;
    SELECT * INTO v_family FROM public.grant_families
     WHERE id = v_family_id FOR UPDATE;
    SELECT * INTO v_refresh FROM public.refreshes
     WHERE handle_mac = p_handle_mac FOR UPDATE;
    IF NOT FOUND OR v_family.jkt <> p_jkt THEN
        RETURN 'invalid';
    END IF;
    IF v_device.status <> 'active' OR v_device.jkt <> p_jkt
       OR v_family.revoked_at IS NOT NULL OR v_family.absolute_until <= now() THEN
        RETURN 'invalid';
    END IF;
    IF v_refresh.spent_at IS NOT NULL THEN
        PERFORM public.auth_record_applied(p_entry);
        UPDATE public.grant_families SET revoked_at = now() WHERE id = v_family.id;
        RETURN 'reused';
    END IF;
    IF v_refresh.idle_until <= now() THEN
        RETURN 'invalid';
    END IF;
    UPDATE public.refreshes SET spent_at = now() WHERE handle_mac = p_handle_mac;
    INSERT INTO public.refreshes (handle_mac, family_id, generation, idle_until)
    VALUES (p_successor, v_family.id, v_refresh.generation + 1,
            least(now() + interval '30 days', v_family.absolute_until));
    RETURN 'rotated';
END;
$$;

-- One browser session ends: sign-out, rotation (the old handle), a planted handle
-- replaced, a binding or membership no longer current, or a timeout. Tenant-bound.
CREATE FUNCTION auth_revoke_session(p_handle_mac bytea, p_entry uuid)
RETURNS SETOF web_sessions
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM public.auth_record_applied(p_entry);
    RETURN QUERY
        UPDATE public.web_sessions
           SET revoked_at = now()
         WHERE handle_mac = p_handle_mac
           AND revoked_at IS NULL
           AND tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        RETURNING *;
END;
$$;

-- 0401's upstream logout, under a ledger entry.
DROP FUNCTION auth_revoke_sessions_for_sid(text, bytea);
CREATE FUNCTION auth_revoke_sessions_for_sid(p_issuer text, p_sid_mac bytea, p_entry uuid)
RETURNS SETOF web_sessions
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM public.auth_record_applied(p_entry);
    RETURN QUERY
        UPDATE public.web_sessions
           SET revoked_at = now()
         WHERE issuer = p_issuer COLLATE "C"
           AND sid_mac = p_sid_mac
           AND revoked_at IS NULL
        RETURNING *;
END;
$$;

-- One native sign-in ends (native sign-out, a failed live recheck). Tenant-bound.
CREATE FUNCTION auth_revoke_family(p_tenant uuid, p_family uuid, p_entry uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid THEN
        RETURN false;
    END IF;
    PERFORM public.auth_record_applied(p_entry);
    UPDATE public.grant_families
       SET revoked_at = now()
     WHERE tenant_id = p_tenant AND id = p_family AND revoked_at IS NULL;
    RETURN FOUND;
END;
$$;

-- 0402's upstream logout of native sign-ins, under a ledger entry.
DROP FUNCTION auth_revoke_families_for_sid(bytea);
CREATE FUNCTION auth_revoke_families_for_sid(p_sid_mac bytea, p_entry uuid)
RETURNS SETOF uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM public.auth_record_applied(p_entry);
    RETURN QUERY
        UPDATE public.grant_families
           SET revoked_at = now()
         WHERE sid_mac = p_sid_mac AND revoked_at IS NULL
        RETURNING id;
END;
$$;

-- 0402's device removal, under a ledger entry. Same locks, same order.
DROP FUNCTION auth_revoke_device(uuid, uuid);
CREATE FUNCTION auth_revoke_device(p_tenant uuid, p_device uuid, p_entry uuid)
RETURNS SETOF uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_jkt bytea;
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid THEN
        RETURN;
    END IF;
    PERFORM public.auth_record_applied(p_entry);
    UPDATE public.devices
       SET status = 'revoked', revoked_at = coalesce(revoked_at, now())
     WHERE tenant_id = p_tenant AND device_id = p_device
    RETURNING jkt INTO v_jkt;
    IF NOT FOUND THEN
        RETURN;
    END IF;
    UPDATE public.native_tx
       SET used_at = now()
     WHERE tenant_id = p_tenant AND jkt = v_jkt AND used_at IS NULL
       AND expires_at > now();
    RETURN QUERY
        WITH revoked AS (
            UPDATE public.grant_families
               SET revoked_at = coalesce(revoked_at, now())
             WHERE tenant_id = p_tenant AND device_id = p_device
            RETURNING id
        )
        SELECT revoked.id FROM revoked;
END;
$$;

-- A member suspended or removed, or their account deleted (`removed`). Never moves a
-- member back towards active. Tenant-bound. Their sessions end at the next request.
CREATE FUNCTION auth_end_membership(p_tenant uuid, p_actor uuid, p_status text, p_entry uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid
       OR p_status NOT IN ('suspended', 'removed') THEN
        RETURN false;
    END IF;
    PERFORM public.auth_record_applied(p_entry);
    UPDATE public.org_members
       SET status = p_status, updated_at = now()
     WHERE tenant_id = p_tenant AND actor_id = p_actor
       AND (status = 'active' OR (status = 'suspended' AND p_status = 'removed'));
    RETURN FOUND;
END;
$$;

-- An organization binding moved to a newer version (ending every session of an older
-- one) or turned off. The version only goes up; a binding turned off stays off until an
-- operator turns it on again. Tenant-bound.
CREATE FUNCTION auth_lower_binding(
    p_tenant uuid, p_binding_ver bigint, p_enabled boolean, p_entry uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid THEN
        RETURN false;
    END IF;
    PERFORM public.auth_record_applied(p_entry);
    UPDATE public.org_identity_bindings
       SET binding_ver = greatest(binding_ver, p_binding_ver),
           enabled = enabled AND p_enabled,
           updated_at = now()
     WHERE tenant_id = p_tenant
       AND (binding_ver < p_binding_ver OR (enabled AND NOT p_enabled));
    RETURN FOUND;
END;
$$;

-- The restore path: fence the store right after the restore, before anything serves.
CREATE FUNCTION auth_restore_fence()
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    UPDATE public.auth_restore_state SET reconcile_pending = true
     WHERE NOT reconcile_pending;
    RETURN FOUND;
END;
$$;

-- Which of `p_entries` this database has applied.
CREATE FUNCTION auth_ledger_applied_ids(p_entries uuid[])
RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT entry_id FROM public.auth_ledger_applied WHERE entry_id = ANY (p_entries);
$$;

-- End the reconcile: every entry of `p_entries` must be applied. Signs out every session
-- and native sign-in issued no later than the restore point (the newest one the database
-- holds; nothing signs in while fenced) or `p_newest`, the newest ledger entry, ends every
-- open sign-in transaction and socket ticket, and opens the store. Returns the number of
-- sessions and native sign-ins signed out.
CREATE FUNCTION auth_restore_lift(p_newest timestamptz, p_entries uuid[])
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_cutoff timestamptz;
    v_sessions bigint;
    v_families bigint;
BEGIN
    PERFORM 1 FROM public.auth_restore_state WHERE reconcile_pending FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'identity store is not fenced' USING ERRCODE = 'MK409';
    END IF;
    IF EXISTS (
        SELECT 1 FROM pg_catalog.unnest(coalesce(p_entries, '{}'::uuid[])) AS e(entry_id)
         WHERE NOT EXISTS (
            SELECT 1 FROM public.auth_ledger_applied a WHERE a.entry_id = e.entry_id)
    ) THEN
        RAISE EXCEPTION 'an identity ledger entry is not applied' USING ERRCODE = 'MK409';
    END IF;
    v_cutoff := greatest(
        p_newest,
        (SELECT max(created_at) FROM public.web_sessions),
        (SELECT max(created_at) FROM public.grant_families));
    UPDATE public.web_sessions SET revoked_at = now()
     WHERE revoked_at IS NULL AND created_at <= v_cutoff;
    GET DIAGNOSTICS v_sessions = ROW_COUNT;
    UPDATE public.grant_families SET revoked_at = now()
     WHERE revoked_at IS NULL AND created_at <= v_cutoff;
    GET DIAGNOSTICS v_families = ROW_COUNT;
    UPDATE public.login_tx SET used_at = now()
     WHERE used_at IS NULL AND expires_at > now();
    UPDATE public.native_tx SET used_at = now()
     WHERE used_at IS NULL AND expires_at > now();
    DELETE FROM public.socket_tickets;
    UPDATE public.auth_restore_state SET reconcile_pending = false;
    RETURN v_sessions + v_families;
END;
$$;

REVOKE ALL ON FUNCTION
    auth_restore_pending(),
    auth_record_applied(uuid),
    auth_rotate_refresh(bytea, bytea, bytea, uuid),
    auth_revoke_session(bytea, uuid),
    auth_revoke_sessions_for_sid(text, bytea, uuid),
    auth_revoke_family(uuid, uuid, uuid),
    auth_revoke_families_for_sid(bytea, uuid),
    auth_revoke_device(uuid, uuid, uuid),
    auth_end_membership(uuid, uuid, text, uuid),
    auth_lower_binding(uuid, bigint, boolean, uuid),
    auth_restore_fence(),
    auth_ledger_applied_ids(uuid[]),
    auth_restore_lift(timestamptz, uuid[])
FROM PUBLIC;

-- auth_record_applied is called only by the functions above.
GRANT EXECUTE ON FUNCTION
    auth_restore_pending(),
    auth_rotate_refresh(bytea, bytea, bytea, uuid),
    auth_revoke_session(bytea, uuid),
    auth_revoke_sessions_for_sid(text, bytea, uuid),
    auth_revoke_family(uuid, uuid, uuid),
    auth_revoke_families_for_sid(bytea, uuid),
    auth_revoke_device(uuid, uuid, uuid),
    auth_end_membership(uuid, uuid, text, uuid),
    auth_lower_binding(uuid, bigint, boolean, uuid),
    auth_restore_fence(),
    auth_ledger_applied_ids(uuid[]),
    auth_restore_lift(timestamptz, uuid[])
TO maktab_app;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = session_user) THEN
        RESET ROLE;
        REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    ELSE
        ALTER FUNCTION auth_record_applied(uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_find_session(bytea) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_consume_login_tx(bytea, bytea) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_consume_socket_ticket(bytea) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_consume_native_tx(uuid, bytea) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_find_refresh(bytea) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_rotate_refresh(bytea, bytea, bytea, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_revoke_session(bytea, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_revoke_sessions_for_sid(text, bytea, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_revoke_family(uuid, uuid, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_revoke_families_for_sid(bytea, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_revoke_device(uuid, uuid, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_end_membership(uuid, uuid, text, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_lower_binding(uuid, bigint, boolean, uuid) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_fence() OWNER TO maktab_preauth;
        ALTER FUNCTION auth_ledger_applied_ids(uuid[]) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_lift(timestamptz, uuid[]) OWNER TO maktab_preauth;
    END IF;
END
$$;

-- Drive: a restore generation that never repeats, set by every reconcile.
ALTER TABLE workspaces
    ADD COLUMN restore_generation uuid NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_storage_definer TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_storage_definer;
        SET LOCAL ROLE maktab_storage_definer;
    END IF;
END
$$;

CREATE OR REPLACE FUNCTION drive_reconcile_lift(
    p_tenant uuid, p_workspace uuid, p_epoch bigint, p_entries uuid[])
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    -- The workspace row first, as in every sharing change.
    UPDATE public.workspaces
       SET acl_epoch = p_epoch, reconcile_pending = false,
           restore_generation = pg_catalog.gen_random_uuid()
     WHERE tenant_id = p_tenant AND workspace_id = p_workspace
       AND reconcile_pending AND acl_epoch < p_epoch;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'workspace is not fenced below this epoch' USING ERRCODE = 'MK409';
    END IF;
    IF p_entries IS NULL OR pg_catalog.cardinality(p_entries) = 0 OR EXISTS (
        SELECT 1 FROM pg_catalog.unnest(p_entries) AS e(entry_id)
         WHERE NOT EXISTS (
            SELECT 1 FROM public.drive_ledger_applied a
             WHERE a.tenant_id = p_tenant AND a.workspace_id = p_workspace
               AND a.entry_id = e.entry_id)
    ) THEN
        RAISE EXCEPTION 'a ledger entry is not applied' USING ERRCODE = 'MK409';
    END IF;
    UPDATE public.drive_ledger_applied
       SET audit_pending = false
     WHERE tenant_id = p_tenant AND workspace_id = p_workspace AND audit_pending
       AND entry_id = ANY (p_entries);
END
$$;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = session_user) THEN
        RESET ROLE;
        REVOKE CREATE ON SCHEMA public FROM maktab_storage_definer;
        EXECUTE format('REVOKE maktab_storage_definer FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END
$$;

GRANT UPDATE (restore_generation) ON workspaces TO maktab_storage_definer;

COMMIT;

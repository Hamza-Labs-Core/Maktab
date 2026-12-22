-- 0610_identity_restore_fence.sql - S06-02 follow-up: the identity restore fence is set by
-- the database itself, only the restore reconcile can lift it, and the reconcile reads the
-- ledger from a checkpoint.
--
-- Applied independently in every regional database after 0609_identity_restore.sql.
--
-- * The database knows where it runs: the cluster's system identifier and the WAL timeline
--   of its primary, recorded when this migration is applied and again by every reconcile.
--   A restore into another cluster (a logical or physical copy) changes the first; a
--   point-in-time recovery or a promoted standby starts a new timeline. Either fences the
--   identity store at once, before anything serves, also when the restore path never
--   called `auth_restore_fence()`. A standby compares only the system identifier.
-- * The reconcile runs as `maktab_identity_restore`, a role of its own. The application
--   role can no longer fence, read the applied entries or lift the fence.
-- * `ledger_checkpoint`: every ledger entry older than it is applied. The reconcile and
--   the startup check read the ledger from there, not from the start. A restore takes it
--   back with the database, so a restored database reads from its own, older, checkpoint.

BEGIN;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_identity_restore') THEN
        CREATE ROLE maktab_identity_restore NOLOGIN NOBYPASSRLS;
    END IF;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_identity_restore;

ALTER TABLE auth_restore_state
    ADD COLUMN system_identifier bigint,
    ADD COLUMN timeline integer,
    ADD COLUMN ledger_checkpoint timestamptz;

GRANT UPDATE (system_identifier, timeline, ledger_checkpoint) ON auth_restore_state
    TO maktab_preauth;

-- Non-superuser owners temporarily assume `maktab_preauth` (with temporary schema CREATE)
-- to create, replace, drop, and adjust privileges on functions owned by `maktab_preauth`.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_preauth;
        SET LOCAL ROLE maktab_preauth;
    END IF;
END
$$;

-- The system identifier of the cluster this database runs in.
CREATE FUNCTION auth_restore_system()
RETURNS bigint
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT system_identifier FROM pg_catalog.pg_control_system();
$$;

-- The WAL timeline of the primary, or NULL on a standby (which cannot tell).
CREATE FUNCTION auth_restore_timeline()
RETURNS integer
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT CASE WHEN pg_catalog.pg_is_in_recovery() THEN NULL
           ELSE ('x' || pg_catalog.substr(
                    pg_catalog.pg_walfile_name(pg_catalog.pg_current_wal_lsn()), 1, 8)
                )::bit(32)::integer
           END;
$$;

UPDATE auth_restore_state
   SET system_identifier = auth_restore_system(),
       timeline = auth_restore_timeline();

-- Whether the store waits for its restore reconcile: fenced by the restore path or by a
-- startup that found an entry it lacks, or running somewhere other than where the last
-- reconcile left it. A missing state row is a damaged database: fenced.
CREATE OR REPLACE FUNCTION auth_restore_pending()
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT coalesce((
        SELECT s.reconcile_pending
            OR s.system_identifier IS DISTINCT FROM public.auth_restore_system()
            OR (public.auth_restore_timeline() IS NOT NULL
                AND s.timeline IS DISTINCT FROM public.auth_restore_timeline())
          FROM public.auth_restore_state s), true);
$$;

-- Every ledger entry older than this is applied; NULL reads the whole ledger.
CREATE FUNCTION auth_restore_checkpoint()
RETURNS timestamptz
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT ledger_checkpoint FROM public.auth_restore_state;
$$;

-- Startup, with no restore found: the entries it lacked (a commit that failed after the
-- append) are applied now, one by one; move the checkpoint forward. Never while fenced:
-- then only the reconcile moves it.
CREATE FUNCTION auth_restore_advance(p_checkpoint timestamptz)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM 1 FROM public.auth_restore_state FOR UPDATE;
    IF NOT FOUND OR public.auth_restore_pending() THEN
        RETURN false;
    END IF;
    IF p_checkpoint IS NOT NULL THEN
        UPDATE public.auth_restore_state
           SET ledger_checkpoint = greatest(ledger_checkpoint, p_checkpoint);
    END IF;
    RETURN true;
END;
$$;

-- 0609's lift, which also records where the database runs now and the new checkpoint.
DROP FUNCTION auth_restore_lift(timestamptz, uuid[]);
CREATE FUNCTION auth_restore_lift(
    p_newest timestamptz, p_entries uuid[], p_checkpoint timestamptz)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_cutoff timestamptz;
    v_sessions bigint;
    v_families bigint;
BEGIN
    PERFORM 1 FROM public.auth_restore_state FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'auth_restore_state row missing' USING ERRCODE = 'MK409';
    END IF;
    IF NOT public.auth_restore_pending() THEN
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
    UPDATE public.auth_restore_state
       SET reconcile_pending = false,
           system_identifier = public.auth_restore_system(),
           timeline = coalesce(public.auth_restore_timeline(), timeline),
           ledger_checkpoint = greatest(ledger_checkpoint, p_checkpoint);
    RETURN v_sessions + v_families;
END;
$$;

REVOKE ALL ON FUNCTION
    auth_restore_system(),
    auth_restore_timeline(),
    auth_restore_checkpoint(),
    auth_restore_advance(timestamptz),
    auth_restore_lift(timestamptz, uuid[], timestamptz)
FROM PUBLIC;

-- Only the reconcile fences, reads what is applied, and lifts.
REVOKE EXECUTE ON FUNCTION
    auth_restore_fence(),
    auth_ledger_applied_ids(uuid[])
FROM maktab_app;

GRANT EXECUTE ON FUNCTION
    auth_restore_pending(),
    auth_restore_fence(),
    auth_ledger_applied_ids(uuid[]),
    auth_restore_checkpoint(),
    auth_restore_advance(timestamptz),
    auth_restore_lift(timestamptz, uuid[], timestamptz),
    auth_revoke_session(bytea, uuid),
    auth_revoke_sessions_for_sid(text, bytea, uuid),
    auth_revoke_family(uuid, uuid, uuid),
    auth_revoke_families_for_sid(bytea, uuid),
    auth_revoke_device(uuid, uuid, uuid),
    auth_end_membership(uuid, uuid, text, uuid),
    auth_lower_binding(uuid, bigint, boolean, uuid)
TO maktab_identity_restore;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = session_user) THEN
        RESET ROLE;
        REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    ELSE
        ALTER FUNCTION auth_restore_system() OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_timeline() OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_pending() OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_checkpoint() OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_advance(timestamptz) OWNER TO maktab_preauth;
        ALTER FUNCTION auth_restore_lift(timestamptz, uuid[], timestamptz) OWNER TO maktab_preauth;
    END IF;
END
$$;

COMMIT;

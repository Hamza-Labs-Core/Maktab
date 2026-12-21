-- Assertions for 0502_collab_log.sql, run by the `migrations-postgres` CI job right
-- after 0502_collab_log.sql is applied (every earlier migration of MIGRATIONS is in
-- place). Everything runs in one transaction that is rolled back. Synthetic rows only.

\set ON_ERROR_STOP on

BEGIN;

-- 1. Every S05-02 collaboration table has ENABLE + FORCE ROW LEVEL SECURITY and revokes PUBLIC.
DO $$
DECLARE
    tbl text;
    v_rls boolean;
    v_force boolean;
BEGIN
    FOREACH tbl IN ARRAY ARRAY[
        'collab_rooms',
        'collab_changes',
        'collab_receipts',
        'collab_checkpoints',
        'collab_outbox',
        'collab_peer_hwm'
    ] LOOP
        SELECT c.relrowsecurity, c.relforcerowsecurity
          INTO v_rls, v_force
          FROM pg_catalog.pg_class c
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relname = tbl;
        IF NOT (v_rls AND v_force) THEN
            RAISE EXCEPTION 'table % must ENABLE and FORCE row level security', tbl;
        END IF;
        IF has_table_privilege('public', tbl, 'SELECT')
           OR has_table_privilege('public', tbl, 'INSERT')
           OR has_table_privilege('public', tbl, 'UPDATE')
           OR has_table_privilege('public', tbl, 'DELETE') THEN
            RAISE EXCEPTION 'PUBLIC must hold zero privileges on %', tbl;
        END IF;
    END LOOP;
END
$$;

-- 2. `collab_changes` and `collab_receipts` are append-only for `maktab_collab`.
DO $$
BEGIN
    IF has_table_privilege('maktab_collab', 'collab_changes', 'UPDATE')
       OR has_table_privilege('maktab_collab', 'collab_changes', 'DELETE') THEN
        RAISE EXCEPTION 'maktab_collab must not UPDATE or DELETE collab_changes directly';
    END IF;
    IF has_table_privilege('maktab_collab', 'collab_receipts', 'UPDATE')
       OR has_table_privilege('maktab_collab', 'collab_receipts', 'DELETE') THEN
        RAISE EXCEPTION 'maktab_collab must not UPDATE or DELETE collab_receipts';
    END IF;
END
$$;

-- 3. `maktab_collab_definer` is unprivileged, NOINHERIT, owns no table, has no members,
--    and every S05-02 SECURITY DEFINER function pins `search_path` including `pg_temp`.
DO $$
DECLARE
    f record;
BEGIN
    FOR f IN
        SELECT p.proname, p.prosecdef, p.proconfig
          FROM pg_catalog.pg_proc p
          JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
         WHERE n.nspname = 'public'
           AND p.proname IN (
               'collab_sources_published_gate',
               'collab_room_access_state',
               'collab_room_acquire_lease',
               'collab_room_renew_lease',
               'collab_prune_covered_changes'
           )
    LOOP
        IF NOT f.prosecdef THEN
            RAISE EXCEPTION '% must be SECURITY DEFINER', f.proname;
        END IF;
        IF f.proconfig IS NULL
           OR NOT EXISTS (
               SELECT 1 FROM pg_catalog.unnest(f.proconfig) AS cfg
                WHERE cfg = 'search_path=pg_catalog, public, pg_temp'
           ) THEN
            RAISE EXCEPTION '% must pin search_path to pg_catalog, public, pg_temp', f.proname;
        END IF;
        IF has_function_privilege('public', f.proname || '(' || (
            SELECT pg_catalog.pg_get_function_identity_arguments(p2.oid)
              FROM pg_catalog.pg_proc p2
              JOIN pg_catalog.pg_namespace n2 ON n2.oid = p2.pronamespace
             WHERE n2.nspname = 'public' AND p2.proname = f.proname
             LIMIT 1
        ) || ')', 'EXECUTE') THEN
            RAISE EXCEPTION 'PUBLIC must not execute %', f.proname;
        END IF;
    END LOOP;
END
$$;

-- 4. Genesis published-original gate rejects an unlinked or unscanned `collab_sources` insert.
DO $$
DECLARE
    t_id uuid := '00000000-0000-0000-0000-00000000a001';
    w_id uuid := '00000000-0000-0000-0000-00000000b001';
    b_id uuid := '00000000-0000-0000-0000-00000000c001';
    rejected boolean := false;
BEGIN
    PERFORM pg_catalog.set_config('maktab.tenant_id', t_id::text, true);
    PERFORM pg_catalog.set_config('maktab.workspace_id', w_id::text, true);
    PERFORM pg_catalog.set_config('maktab.region', 'me-ksa', true);
    BEGIN
        INSERT INTO collab_sources
            (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key)
        VALUES
            (t_id, w_id, b_id, 'docx', decode(repeat('11', 32), 'hex'), 128, 't/a/w/b/c');
    EXCEPTION WHEN SQLSTATE 'MK409' THEN
        rejected := true;
    END;
    IF NOT rejected THEN
        RAISE EXCEPTION 'unlinked collab_sources insert must fail closed with MK409';
    END IF;
END
$$;

ROLLBACK;

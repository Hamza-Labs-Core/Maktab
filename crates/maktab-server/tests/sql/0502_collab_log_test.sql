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

-- 2. `collab_changes` and `collab_receipts` are append-only for `maktab_collab`, and
--    `collab_rooms` restricts `maktab_collab` UPDATE so it cannot bypass lease/epoch functions.
DO $$
DECLARE
    col text;
BEGIN
    IF has_table_privilege('maktab_collab', 'collab_changes', 'UPDATE')
       OR has_table_privilege('maktab_collab', 'collab_changes', 'DELETE') THEN
        RAISE EXCEPTION 'maktab_collab must not UPDATE or DELETE collab_changes directly';
    END IF;
    IF has_table_privilege('maktab_collab', 'collab_receipts', 'UPDATE')
       OR has_table_privilege('maktab_collab', 'collab_receipts', 'DELETE') THEN
        RAISE EXCEPTION 'maktab_collab must not UPDATE or DELETE collab_receipts';
    END IF;
    FOREACH col IN ARRAY ARRAY[
        'lease_owner',
        'lease_until',
        'writer_fence',
        'epoch',
        'policy_rev',
        'home_region',
        'codec',
        'schema_ver',
        'manifest_digest'
    ] LOOP
        IF has_column_privilege('maktab_collab', 'collab_rooms', col, 'UPDATE') THEN
            RAISE EXCEPTION 'maktab_collab must not UPDATE collab_rooms.% directly', col;
        END IF;
    END LOOP;
END
$$;

-- 3. `maktab_collab_definer` is unprivileged, NOINHERIT, owns no table, has no members
--    (excluding only the PG 16+ CREATEROLE creator's pure ADMIN-only grant), and every
--    S05-02 SECURITY DEFINER function is owned by `maktab_collab_definer` and pins
--    `search_path` including `pg_temp`.
DO $$
DECLARE
    f record;
    v_count integer := 0;
BEGIN
    IF EXISTS (
        SELECT 1
          FROM pg_catalog.pg_auth_members m
          JOIN pg_catalog.pg_roles def ON def.oid = m.roleid
          JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
         WHERE def.rolname = 'maktab_collab_definer'
           AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                    AND mr.rolcreaterole)
    ) THEN
        RAISE EXCEPTION 'maktab_collab_definer has unexpected members';
    END IF;

    FOR f IN
        SELECT p.oid, p.proname, p.prosecdef, p.proconfig, r.rolname AS owner_name,
               r.rolsuper, r.rolbypassrls, r.rolcanlogin
          FROM pg_catalog.pg_proc p
          JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
          JOIN pg_catalog.pg_roles r ON r.oid = p.proowner
         WHERE n.nspname = 'public'
           AND p.proname IN (
               'collab_sources_published_gate',
               'collab_room_access_state',
               'collab_room_access_state_locked',
               'collab_actor_access_state',
               'collab_actors_access_state',
               'collab_touch_web_session',
               'collab_room_acquire_lease',
               'collab_room_renew_lease',
               'collab_room_publish_shallow_epoch',
               'collab_prune_covered_changes'
           )
    LOOP
        v_count := v_count + 1;
        IF NOT f.prosecdef THEN
            RAISE EXCEPTION '% must be SECURITY DEFINER', f.proname;
        END IF;
        IF f.owner_name <> 'maktab_collab_definer' OR f.rolsuper OR f.rolbypassrls OR f.rolcanlogin THEN
            RAISE EXCEPTION '% must be owned by unprivileged NOLOGIN NOBYPASSRLS maktab_collab_definer (found %)',
                f.proname, f.owner_name;
        END IF;
        IF f.proconfig IS NULL
           OR NOT EXISTS (
               SELECT 1 FROM pg_catalog.unnest(f.proconfig) AS cfg
                WHERE cfg = 'search_path=pg_catalog, public, pg_temp'
           ) THEN
            RAISE EXCEPTION '% must pin search_path to pg_catalog, public, pg_temp', f.proname;
        END IF;
        IF has_function_privilege('public', f.oid, 'EXECUTE') THEN
            RAISE EXCEPTION 'PUBLIC must not execute %', f.proname;
        END IF;
    END LOOP;
    IF v_count <> 10 THEN
        RAISE EXCEPTION 'expected 10 S05-02 SECURITY DEFINER functions, found %', v_count;
    END IF;
END
$$;

-- 4. Composite FK binds `collab_manifests.doc_id` to `collab_sources.source_item_id`.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM pg_catalog.pg_constraint c
          JOIN pg_catalog.pg_class rel ON rel.oid = c.conrelid
         WHERE rel.relname = 'collab_manifests'
           AND c.conname = 'collab_manifests_source_doc_fk'
           AND c.contype = 'f'
    ) THEN
        RAISE EXCEPTION 'collab_manifests_source_doc_fk must bind doc_id to source_item_id';
    END IF;
END
$$;

-- 5. Genesis published-original gate rejects an unlinked or unscanned `collab_sources` insert.
DO $$
DECLARE
    t_id uuid := '00000000-0000-0000-0000-00000000a001';
    w_id uuid := '00000000-0000-0000-0000-00000000b001';
    b_id uuid := '00000000-0000-0000-0000-00000000c001';
    a_id uuid := '00000000-0000-0000-0000-00000000d001';
    rejected boolean := false;
BEGIN
    PERFORM pg_catalog.set_config('maktab.tenant_id', t_id::text, true);
    PERFORM pg_catalog.set_config('maktab.workspace_id', w_id::text, true);
    PERFORM pg_catalog.set_config('maktab.region', 'me-ksa', true);
    PERFORM pg_catalog.set_config('maktab.actor_id', a_id::text, true);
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

-- 6. Sealed genesis & manifest columns and BEFORE INSERT triggers exist on 0501 tables.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_attribute a
        JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
        WHERE c.relname = 'collab_genesis' AND a.attname = 'dek_id' AND NOT a.attisdropped
    ) THEN
        RAISE EXCEPTION 'collab_genesis.dek_id column missing';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_attribute a
        JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
        WHERE c.relname = 'collab_manifests' AND a.attname = 'encrypted_manifest' AND NOT a.attisdropped
    ) THEN
        RAISE EXCEPTION 'collab_manifests.encrypted_manifest column missing';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_trigger t
        JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
        WHERE c.relname = 'collab_genesis' AND t.tgname = 'collab_genesis_sealed_guard'
    ) THEN
        RAISE EXCEPTION 'collab_genesis_sealed_guard trigger missing';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_trigger t
        JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
        WHERE c.relname = 'collab_manifests' AND t.tgname = 'collab_manifests_sealed_guard'
    ) THEN
        RAISE EXCEPTION 'collab_manifests_sealed_guard trigger missing';
    END IF;
END
$$;

-- 7. A6: maktab_collab_definer SELECT on auth tables is column-scoped (cannot read token/handle hashes).
DO $$
BEGIN
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.web_sessions', 'handle_mac', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on web_sessions.handle_mac';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.web_sessions', 'sid_mac', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on web_sessions.sid_mac';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.web_sessions', 'csrf_mac', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on web_sessions.csrf_mac';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.grant_families', 'sid_mac', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on grant_families.sid_mac';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.grant_families', 'jkt', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on grant_families.jkt';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.grant_families', 'upstream_box', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on grant_families.upstream_box';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.devices', 'jkt', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on devices.jkt';
    END IF;
    IF pg_catalog.has_column_privilege('maktab_collab_definer', 'public.org_members', 'role', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must NOT have SELECT on org_members.role';
    END IF;
    IF NOT pg_catalog.has_column_privilege('maktab_collab_definer', 'public.web_sessions', 'idle_until', 'SELECT') THEN
        RAISE EXCEPTION 'A6: maktab_collab_definer must have SELECT on web_sessions.idle_until';
    END IF;
END
$$;

-- 8. `collab_touch_web_session` is executable ONLY by `maktab_collab` (never PUBLIC or other roles).
DO $$
BEGIN
    IF NOT pg_catalog.has_function_privilege(
        'maktab_collab', 'public.collab_touch_web_session(uuid, uuid, integer)', 'EXECUTE'
    ) THEN
        RAISE EXCEPTION 'maktab_collab must have EXECUTE on collab_touch_web_session';
    END IF;
    IF pg_catalog.has_function_privilege(
        'public', 'public.collab_touch_web_session(uuid, uuid, integer)', 'EXECUTE'
    )
    OR pg_catalog.has_function_privilege(
        'maktab_app', 'public.collab_touch_web_session(uuid, uuid, integer)', 'EXECUTE'
    )
    OR pg_catalog.has_function_privilege(
        'maktab_drive_app', 'public.collab_touch_web_session(uuid, uuid, integer)', 'EXECUTE'
    ) THEN
        RAISE EXCEPTION 'collab_touch_web_session must be executable ONLY by maktab_collab';
    END IF;
END
$$;

ROLLBACK;

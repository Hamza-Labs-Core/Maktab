-- Assertions for 0605_storage.sql, run by the `migrations-postgres` CI job against a
-- throwaway PostgreSQL after every migration was applied in MIGRATIONS order.
-- Everything runs in one transaction that is rolled back. All rows are synthetic.

\set ON_ERROR_STOP on

BEGIN;

-- Run a statement and require one exact SQLSTATE.
CREATE FUNCTION storage_test_expect(p_sql text, p_state text)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    BEGIN
        EXECUTE p_sql;
    EXCEPTION WHEN OTHERS THEN
        IF SQLSTATE = p_state THEN
            RETURN;
        END IF;
        RAISE EXCEPTION 'expected % but got % (%) for: %', p_state, SQLSTATE, SQLERRM, p_sql;
    END;
    RAISE EXCEPTION 'expected % but the statement succeeded: %', p_state, p_sql;
END
$$;

CREATE FUNCTION t_assert(p_ok boolean, p_what text)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    IF p_ok IS NOT TRUE THEN
        RAISE EXCEPTION 'assertion failed: %', p_what;
    END IF;
END
$$;

-- Synthetic identifiers and byte strings.
CREATE FUNCTION tid(n integer)
RETURNS uuid
LANGUAGE sql IMMUTABLE
AS $$
    SELECT ('00000000-0000-4000-8000-' || lpad(to_hex(n), 12, '0'))::uuid;
$$;

CREATE FUNCTION b32(n integer)
RETURNS bytea
LANGUAGE sql IMMUTABLE
AS $$
    SELECT decode(repeat(lpad(to_hex(n), 2, '0'), 32), 'hex');
$$;

CREATE FUNCTION wrapped_key()
RETURNS bytea
LANGUAGE sql IMMUTABLE
AS $$
    SELECT decode(repeat('ab', 60), 'hex');
$$;

-- The runtime binding: a pinned search_path and the transaction-local scope.
CREATE FUNCTION t_scope(p_tenant uuid, p_workspace uuid, p_region text, p_actor uuid)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);
    PERFORM pg_catalog.set_config('maktab.tenant_id', coalesce(p_tenant::text, ''), true);
    PERFORM pg_catalog.set_config('maktab.workspace_id', coalesce(p_workspace::text, ''), true);
    PERFORM pg_catalog.set_config('maktab.region', coalesce(p_region, ''), true);
    PERFORM pg_catalog.set_config('maktab.actor_id', coalesce(p_actor::text, ''), true);
END
$$;

-- Run every deferred closure check now.
CREATE FUNCTION t_flush()
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$$;

-- A write reservation in tenant 1, workspace 20.
CREATE FUNCTION t_reserve(p_dek uuid, p_salt integer, p_item integer, p_object integer,
                          p_purpose integer)
RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version,
                                    purpose, dek_id, salt, chunk_count, total_len)
    VALUES (tid(1), tid(20), tid(p_item), tid(p_object), 1, p_purpose, p_dek, b32(p_salt), 1, 10);
$$;

-- A blob row in tenant 1, workspace 20. A NULL key makes a Vault-shaped row.
CREATE FUNCTION t_blob(p_blob integer, p_item integer, p_mode text, p_purpose text,
                       p_code integer, p_dek uuid, p_salt integer, p_object integer)
RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt,
                       purpose, object_version, storage_mac, size_bytes, state, item_id,
                       encryption_mode, purpose_code, schema_ver, sealed_digest)
    VALUES (tid(1), tid(20), b32(p_blob), tid(p_object), p_dek,
            CASE WHEN p_dek IS NULL THEN NULL ELSE 1 END,
            CASE WHEN p_salt IS NULL THEN NULL ELSE b32(p_salt) END,
            p_purpose, 1, b32(p_blob + 100), 10, 'ready', tid(p_item),
            p_mode::encryption_mode, p_code, 1, b32(p_blob + 50));
$$;

-- A version of an item in tenant 1, workspace 20, with one blob in all four slots.
CREATE FUNCTION t_version(p_item integer, p_version integer, p_blob integer)
RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id,
                          frontier, kind, original, snapshot, manifest, projection)
    VALUES (tid(1), tid(20), tid(p_item), tid(p_version), p_version, tid(11), tid(p_version),
            '\x00', 'import', b32(p_blob), b32(p_blob), b32(p_blob), b32(p_blob));
$$;

-- Tenants 1 and 2 with one owner each (11 and 12). Workspace 20 and root 30 exist in
-- both tenants; tenant 1 also has workspace 22.
INSERT INTO org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode,
                                   enabled)
VALUES (tid(1), 'tenant-a', 'me-ksa', 'qa', 'default_hamza_sso', true),
       (tid(2), 'tenant-b', 'me-ksa', 'qa', 'default_hamza_sso', true);
INSERT INTO identities (id, iss, sub)
VALUES (tid(11), 'https://auth.example.test', 'synthetic-subject-a'),
       (tid(12), 'https://auth.example.test', 'synthetic-subject-b');
INSERT INTO org_members (tenant_id, actor_id, role, status)
VALUES (tid(1), tid(11), 'owner', 'active'),
       (tid(2), tid(12), 'owner', 'active');

INSERT INTO organizations (tenant_id) VALUES (tid(1)), (tid(2));
INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes)
VALUES (tid(1), tid(20), 'me-ksa', 1000000),
       (tid(1), tid(22), 'me-ksa', 1000000),
       (tid(2), tid(20), 'me-ksa', 1000000);
INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id,
                         boundary, encryption_mode)
VALUES (tid(1), tid(20), tid(30), NULL, 'folder', 'root', tid(11), 'restricted', 'standard'),
       (tid(2), tid(20), tid(30), NULL, 'folder', 'root', tid(12), 'restricted', 'standard');
INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth)
VALUES (tid(1), tid(20), tid(30), tid(30), 0),
       (tid(2), tid(20), tid(30), tid(30), 0);
SELECT t_flush();

-- Every storage table enables and forces row-level security, and there is no second
-- workspace, item, closure or version table.
SELECT t_assert((
    SELECT count(*) = 5 AND bool_and(c.relrowsecurity AND c.relforcerowsecurity)
      FROM pg_class c
     WHERE c.relnamespace = 'public'::regnamespace
       AND c.relname IN (
           'item_identities', 'workspace_keys', 'write_reservations',
           'idempotency_keys', 'standard_search_index')
), 'row-level security is enabled and forced on every storage table');
SELECT t_assert((
    SELECT count(*) = 0
      FROM pg_class c
     WHERE c.relnamespace = 'public'::regnamespace
       AND c.relname IN ('storage_workspaces', 'objects', 'object_identities',
                         'object_ancestors', 'object_versions', 'doc_acl')
), 'no parallel storage or sharing tables');
-- Sharing has one model, 0602_acl.sql: this schema adds no grant table, group table,
-- sharing function or second revocation counter.
SELECT t_assert((
    SELECT count(*) = 0
      FROM pg_proc p
     WHERE p.pronamespace = 'public'::regnamespace
       AND p.proname IN ('storage_put_acl', 'storage_delete_acl', 'group_members_bump_epoch')
), 'no second sharing API');
SELECT t_assert((
    SELECT count(*) = 0
      FROM information_schema.columns c
     WHERE c.table_schema = 'public' AND c.table_name = 'drive_items'
       AND c.column_name = 'link_generation'
), 'no second link generation');
SELECT t_assert((
    SELECT count(*) = 1
      FROM pg_class c
     WHERE c.relnamespace = 'public'::regnamespace AND c.relname = 'group_members'
), 'one group membership table');
-- SECURITY DEFINER functions of this file are owned by a role that is not a superuser,
-- cannot log in, does not bypass row-level security and owns no table.
SELECT t_assert((
    SELECT count(*) = 2 AND bool_and(r.rolname = 'maktab_storage_definer'
                                     AND NOT r.rolsuper AND NOT r.rolbypassrls
                                     AND NOT r.rolcanlogin AND NOT r.rolinherit)
      FROM pg_proc p
      JOIN pg_roles r ON r.oid = p.proowner
     WHERE p.pronamespace = 'public'::regnamespace
       AND p.prosecdef
       AND p.proname IN ('blobs_guard', 'storage_create_object')
), 'definer functions are owned by the definer role');
-- The gateway epoch fence has its own owner, and only that owner's policy on
-- drive_access_grants is not bound to the request scope.
SELECT t_assert((
    SELECT count(*) = 1 AND bool_and(r.rolname = 'maktab_epoch_fence_definer'
                                     AND NOT r.rolsuper AND NOT r.rolbypassrls
                                     AND NOT r.rolcanlogin AND NOT r.rolinherit)
      FROM pg_proc p
      JOIN pg_roles r ON r.oid = p.proowner
     WHERE p.pronamespace = 'public'::regnamespace
       AND p.prosecdef
       AND p.proname = 'workspaces_epoch_fences_gateway'
), 'the epoch fence is owned by its own definer role');
SELECT t_assert((
    SELECT count(*) = 0
      FROM pg_policies
     WHERE tablename = 'drive_access_grants'
       AND 'maktab_storage_definer' = ANY (roles)
), 'the storage definer has no policy on gateway grants');
SELECT t_assert(NOT has_table_privilege('maktab_storage_definer', 'drive_access_grants', 'SELECT')
    AND NOT has_column_privilege('maktab_epoch_fence_definer', 'drive_access_grants', 'role',
                                 'SELECT'),
    'the fence role reads only what it moves');
SELECT t_assert((
    SELECT count(*) = 0
       AND (SELECT count(*)
              FROM pg_auth_members m
              JOIN pg_roles r2 ON r2.oid = m.member
             WHERE r2.rolname IN ('maktab_storage_definer', 'maktab_epoch_fence_definer')) = 0
       AND (SELECT count(*)
              FROM pg_auth_members m
              JOIN pg_roles r2 ON r2.oid = m.roleid
              JOIN pg_roles mr ON mr.oid = m.member
             WHERE r2.rolname IN ('maktab_storage_definer', 'maktab_epoch_fence_definer')
               AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                        AND mr.rolcreaterole)) = 0
      FROM pg_class c
      JOIN pg_roles r ON r.oid = c.relowner
     WHERE r.rolname IN ('maktab_storage_definer', 'maktab_epoch_fence_definer')
), 'the definer roles own no table and have no membership');
-- Every function of 0601_drive.sql and 0605_storage.sql pins a search_path that ends in
-- pg_temp, except the inlineable row-level scope predicate.
SELECT t_assert((
    SELECT count(*) = 0
      FROM pg_proc p
     WHERE p.pronamespace = 'public'::regnamespace
       AND p.proname <> 'drive_scope'
       AND p.proname NOT LIKE 't\_%' AND p.proname NOT IN
           ('tid', 'b32', 'wrapped_key', 'storage_test_expect')
       AND (p.proname LIKE 'storage\_%' OR p.proname LIKE '%guard%' OR p.proname LIKE 'bind\_%'
            OR p.proname LIKE 'freeze\_%' OR p.proname LIKE 'verify\_%'
            OR p.proname IN ('validate_drive_item_parent', 'forbid_root_delete'))
       AND NOT coalesce(p.proconfig, '{}') @> ARRAY['search_path=pg_catalog, public, pg_temp']
), 'every function pins pg_catalog, public, pg_temp');
-- Storage is not granted to the identity role.
SELECT t_assert(NOT has_table_privilege('maktab_app', 'workspace_keys', 'SELECT')
    AND NOT has_table_privilege('maktab_app', 'acl_entries', 'SELECT')
    AND NOT has_table_privilege('maktab_app', 'item_identities', 'SELECT'),
    'the identity role has no storage grant');

-- Non-superuser owners lack SET on roles they created until explicitly granted;
-- grant temporary SET (rolled back at the end of this test transaction) so the
-- assertions below can exercise each service role.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_drive_app, maktab_drive_admin, maktab_drive_purge, '
            'maktab_worker, maktab_indexer, maktab_epoch_fence_definer '
            'TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
    END IF;
END
$$;

-- 1. A transaction with no bound scope sees nothing and writes nothing.
SET LOCAL ROLE maktab_drive_app;
SELECT t_scope(NULL, NULL, NULL, NULL);
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 0, 'unscoped keys');
SELECT t_assert((SELECT count(*) FROM item_identities) = 0, 'unscoped identities');
SELECT t_assert((SELECT count(*) FROM drive_items) = 0, 'unscoped items');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(41), 'standard', tid(30), 'file', 'a.txt', 'key-1',
                                    b32(1))$q$, 'MK401');
SELECT t_assert((SELECT count(*) FROM acl_entries) = 0, 'unscoped grants');
RESET ROLE;

-- 2. Keys: names approved for the home region only, one active generation, admin only.
SET LOCAL ROLE maktab_drive_admin;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(51), 1, 'kms://me-ksa/local/ws-a', 1, wrapped_key())$q$,
    'MK409');
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(51), 1, 'kms://eu/cranl-eu/ws-a', 1, wrapped_key())$q$,
    'MK409');
INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version,
                            wrapped_dek)
VALUES (tid(1), tid(20), tid(51), 1, 'kms://me-ksa/cranl-ksa/ws-a', 1, wrapped_key());
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(52), 2, 'kms://me-ksa/cranl-ksa/ws-a', 1, wrapped_key())$q$,
    '23505');
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek, status)
       VALUES (tid(1), tid(20), tid(52), 2, 'kms://me-ksa/cranl-ksa/ws-a', 1, wrapped_key(),
               'retiring')$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET kek_ref = 'kms://me-ksa/oci-riyadh/other'
        WHERE dek_id = tid(51)$q$, '42501');
-- Workspace policy belongs to the admin role. A ceiling change moves the epoch with it
-- (section 15).
UPDATE workspaces SET ceiling_bits = 127, acl_epoch = acl_epoch + 1 WHERE workspace_id = tid(20);
UPDATE workspaces SET ceiling_bits = 255, acl_epoch = acl_epoch + 1 WHERE workspace_id = tid(20);
SELECT storage_test_expect(
    $q$UPDATE workspaces SET ceiling_bits = 256, acl_epoch = acl_epoch + 1
        WHERE workspace_id = tid(20)$q$, '23514');
RESET ROLE;

SET LOCAL ROLE maktab_drive_app;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 1, 'the request role reads its key');
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(53), 3, 'kms://me-ksa/cranl-ksa/ws-a', 1, wrapped_key())$q$,
    '42501');
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET status = 'disabled' WHERE dek_id = tid(51)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE workspaces SET ceiling_bits = 1 WHERE workspace_id = tid(20)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE workspaces SET legal_hold = true WHERE workspace_id = tid(20)$q$, '42501');

-- 3. Items: the mode is explicit, creation is idempotent and the creator grant does not
-- bump the epoch.
SELECT acl_epoch AS e0 FROM workspaces \gset
SELECT t_assert(
    storage_create_object(tid(41), 'standard', tid(30), 'file', 'a.txt', 'key-1', b32(1)),
    'created');
SELECT t_assert(
    NOT storage_create_object(tid(41), 'standard', tid(30), 'file', 'a.txt', 'key-1', b32(1)),
    'replayed');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(41), 'standard', tid(30), 'file', 'a.txt', 'key-1',
                                    b32(2))$q$, 'MK409');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(49), NULL, tid(30), 'file', 'n.txt', 'key-null',
                                    b32(1))$q$, 'MK409');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(49), 'standard', NULL, 'folder', 'r', 'key-root',
                                    b32(1))$q$, 'MK409');
SELECT t_assert(storage_create_object(tid(42), 'standard', tid(30), 'folder', 'docs', 'key-2',
                                      b32(1)), 'standard folder');
SELECT t_assert(storage_create_object(tid(43), 'standard', tid(30), 'file', 'gone.txt', 'key-3',
                                      b32(1)), 'file to delete');
SELECT t_assert(storage_create_object(tid(44), 'vault', tid(30), 'folder', 'vault', 'key-4',
                                      b32(1)), 'vault folder');
SELECT t_assert(storage_create_object(tid(45), 'vault', tid(44), 'file', 'secret', 'key-5',
                                      b32(1)), 'vault file');
SELECT t_assert(storage_create_object(tid(46), 'standard', tid(30), 'folder', 'f1', 'key-6',
                                      b32(1)), 'folder f1');
SELECT t_assert(storage_create_object(tid(47), 'standard', tid(46), 'folder', 'f2', 'key-7',
                                      b32(1)), 'folder f2');
SELECT t_flush();
-- A Standard item cannot live below a Vault folder.
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(48), 'standard', tid(44), 'file', 'leak', 'key-8',
                                    b32(1))$q$, 'P0001');
-- A Vault item is created under a Vault item or directly under the root, never under a
-- nested Standard folder.
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(48), 'vault', tid(46), 'file', 'stray', 'key-stray',
                                    b32(1))$q$, 'P0001');
SELECT t_assert((SELECT acl_epoch FROM workspaces) = :e0, 'creation keeps the epoch');
-- The creator's grant is ownership (0602_acl.sql): no Owner row is stored.
SELECT t_assert((SELECT owner_id FROM drive_items WHERE item_id = tid(41)) = tid(11),
                'the creator owns the item');
SELECT t_assert((SELECT count(*) FROM acl_entries WHERE item_id = tid(41)) = 0,
                'no stored owner grant');
SELECT t_assert((SELECT count(*) FROM item_ancestors WHERE descendant_id = tid(47)) = 3,
                'closure of a nested folder');
SELECT t_assert((SELECT vault FROM drive_items WHERE item_id = tid(45))
    AND NOT (SELECT vault FROM drive_items WHERE item_id = tid(41)), 'vault follows the mode');
SELECT t_assert((SELECT encryption_mode FROM item_identities WHERE item_id = tid(45)) = 'vault',
                'identity registered');
-- The request role cannot change the mode, and `vault` is not writable.
SELECT storage_test_expect(
    $q$UPDATE drive_items SET encryption_mode = 'vault' WHERE item_id = tid(41)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE drive_items SET vault = true WHERE item_id = tid(41)$q$, '428C9');
-- A direct item insert must name the mode.
SELECT storage_test_expect(
    $q$INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id)
       VALUES (tid(1), tid(20), tid(49), tid(30), 'file', 'nomode', tid(11))$q$, '23502');

-- 4. Sharing lives in 0602_acl.sql's `acl_entries`, scoped like every Drive table. The
-- idempotency records stay closed to the request role.
SELECT storage_test_expect(
    $q$INSERT INTO idempotency_keys (tenant_id, workspace_id, actor_id, idempotency_key,
                                     body_digest, item_id)
       VALUES (tid(1), tid(20), tid(11), 'forged', b32(1), tid(41))$q$, '42501');
INSERT INTO acl_entries (tenant_id, workspace_id, item_id, subject_kind, subject_id, role)
VALUES (tid(1), tid(20), tid(41), 'user', tid(12), 1);
SELECT t_assert((SELECT role FROM acl_entries
                  WHERE item_id = tid(41) AND subject_id = tid(12)) = 1, 'grant stored');
-- A grant of another tenant or workspace cannot be written from this scope.
SELECT storage_test_expect(
    $q$INSERT INTO acl_entries (tenant_id, workspace_id, item_id, subject_kind, subject_id, role)
       VALUES (tid(2), tid(20), tid(41), 'user', tid(12), 1)$q$, '42501');
DELETE FROM acl_entries WHERE item_id = tid(41) AND subject_id = tid(12);
-- The epoch never moves back.
SELECT storage_test_expect(
    $q$UPDATE workspaces SET acl_epoch = acl_epoch - 1 WHERE workspace_id = tid(20)$q$, 'MK409');

RESET ROLE;

-- 6. The mode never changes, not even for the table owner, and an item ID keeps its
-- mode after the item is deleted.
SELECT storage_test_expect(
    $q$UPDATE drive_items SET encryption_mode = 'vault'
        WHERE tenant_id = tid(1) AND item_id = tid(41)$q$, 'P0001');
SELECT storage_test_expect(
    $q$UPDATE drive_items SET vault = true WHERE tenant_id = tid(1) AND item_id = tid(41)$q$,
    '428C9');
SELECT storage_test_expect(
    $q$UPDATE item_identities SET encryption_mode = 'vault' WHERE item_id = tid(41)$q$, 'MK409');
SELECT storage_test_expect($q$DELETE FROM item_identities WHERE item_id = tid(41)$q$, 'MK409');
SELECT storage_test_expect($q$TRUNCATE item_identities CASCADE$q$, 'MK409');
SELECT storage_test_expect($q$TRUNCATE write_reservations CASCADE$q$, 'MK409');

SET LOCAL ROLE maktab_drive_purge;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
DELETE FROM item_ancestors WHERE descendant_id = tid(43);
DELETE FROM drive_items WHERE item_id = tid(43);
SELECT t_flush();
SELECT t_assert((SELECT count(*) FROM drive_items WHERE item_id = tid(43)) = 0, 'item purged');
RESET ROLE;
SELECT t_assert((SELECT count(*) FROM acl_entries WHERE tenant_id = tid(1) AND item_id = tid(43)) = 0,
                'grants of a purged item are removed');
SELECT t_assert((SELECT encryption_mode FROM item_identities
                  WHERE tenant_id = tid(1) AND item_id = tid(43)) = 'standard',
                'the identity outlives the item');

SET LOCAL ROLE maktab_drive_app;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(43), 'vault', tid(44), 'file', 'again', 'key-9',
                                    b32(1))$q$, 'MK409');
SELECT storage_test_expect(
    $q$INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name,
                                owner_id, encryption_mode)
       VALUES (tid(1), tid(20), tid(43), tid(44), 'file', 'again', tid(11), 'vault')$q$,
    '23503');
SELECT t_assert(storage_create_object(tid(43), 'standard', tid(30), 'file', 'again', 'key-10',
                                      b32(1)), 'the same mode may reuse the ID');
SELECT t_flush();

-- 7. A move cannot create a cycle: the closure checks reject it.
SELECT storage_test_expect(
    $q$UPDATE drive_items SET parent_id = tid(47) WHERE item_id = tid(46);
       SET CONSTRAINTS ALL IMMEDIATE$q$, 'P0001');
SELECT storage_test_expect(
    $q$UPDATE drive_items SET parent_id = tid(47) WHERE item_id = tid(46);
       INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth)
       VALUES (tid(1), tid(20), tid(46), tid(46), 2)$q$, '23514');

-- 8. Reservations: one use per (dek_id, salt), Standard items only, permanent.
SELECT t_reserve(tid(51), 7, 41, 61, 1);
SELECT storage_test_expect($q$SELECT t_reserve(tid(51), 7, 41, 62, 1)$q$, '23505');
SELECT storage_test_expect($q$SELECT t_reserve(tid(51), 8, 45, 63, 1)$q$, '23503');
SELECT storage_test_expect($q$SELECT t_reserve(tid(59), 8, 41, 63, 1)$q$, '23503');
SELECT storage_test_expect(
    $q$UPDATE write_reservations SET total_len = 1 WHERE dek_id = tid(51)$q$, '42501');
SELECT storage_test_expect(
    $q$DELETE FROM write_reservations WHERE dek_id = tid(51)$q$, '42501');
SELECT storage_test_expect(
    $q$INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version,
                                       purpose, dek_id, salt, chunk_count, total_len)
       VALUES (tid(1), tid(20), tid(41), tid(64), 1, 1, tid(51), b32(9), 1, 4194305)$q$,
    '23514');

-- 9. Blobs: a Standard blob needs its exact reservation and a key; a Vault blob has no
-- server key and no server-produced purpose; the mode follows the item identity.
SELECT t_blob(71, 41, 'standard', 'original', 1, tid(51), 7, 61);
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 41, 'standard', 'original', 1, tid(51), 10, 65)$q$, '23503');
SELECT t_reserve(tid(51), 11, 41, 66, 3);
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 41, 'standard', 'original', 1, tid(51), 11, 66)$q$, '23503');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 41, 'standard', 'snapshot', 1, tid(51), 11, 66)$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 41, 'standard', 'unknown', 0, tid(51), 11, 66)$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 41, 'standard', 'snapshot', 3, NULL, NULL, 66)$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 45, 'vault', 'original', 1, tid(51), 11, 66)$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 45, 'vault', 'preview', 6, NULL, NULL, 66)$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 45, 'vault', 'signed_pdf', 11, NULL, NULL, 66)$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 45, 'standard', 'snapshot', 3, tid(51), 11, 66)$q$, '23503');
SELECT storage_test_expect(
    $q$SELECT t_blob(72, 41, 'vault', 'original', 1, NULL, NULL, 66)$q$, '23503');
SELECT t_blob(72, 41, 'standard', 'snapshot', 3, tid(51), 11, 66);
SELECT t_blob(73, 45, 'vault', 'original', 1, NULL, NULL, 67);
SELECT storage_test_expect(
    $q$UPDATE blobs SET encryption_mode = 'vault' WHERE blob_id = b32(71)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE blobs SET sealed_digest = b32(1) WHERE blob_id = b32(71)$q$, '42501');

-- 10. Versions carry the mode of their item, and their blobs must match it.
SELECT t_version(41, 81, 71);
SELECT t_assert((SELECT encryption_mode FROM versions WHERE version_id = tid(81)) = 'standard',
                'a version takes the mode of its item');
SELECT t_version(45, 82, 73);
SELECT t_assert((SELECT encryption_mode FROM versions WHERE version_id = tid(82)) = 'vault',
                'a vault version');
SELECT storage_test_expect($q$SELECT t_version(45, 83, 71)$q$, '23503');
SELECT storage_test_expect($q$SELECT t_version(43, 84, 73)$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id,
                             frontier, kind, original, snapshot, manifest, projection,
                             encryption_mode)
       VALUES (tid(1), tid(20), tid(45), tid(85), 2, tid(11), tid(85), '\x00', 'import',
               b32(71), b32(71), b32(71), b32(71), 'standard')$q$, '23503');
-- The request role cannot run key or envelope maintenance.
SELECT storage_test_expect(
    $q$SELECT storage_swap_envelope(b32(71), b32(121), tid(51), 1, b32(12), b32(200),
                                    b32(201))$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT storage_rotate_active_key(tid(52), 2, 'kms://me-ksa/cranl-ksa/ws-a', 1,
                                        wrapped_key(), now())$q$, '42501');
RESET ROLE;

-- The table owner cannot rewrite a logical blob or a reservation either.
SELECT storage_test_expect(
    $q$UPDATE blobs SET item_id = tid(42) WHERE tenant_id = tid(1) AND blob_id = b32(71)$q$,
    'MK409');
SELECT storage_test_expect(
    $q$UPDATE write_reservations SET total_len = 1 WHERE dek_id = tid(51)$q$, 'MK409');
SELECT storage_test_expect($q$DELETE FROM write_reservations WHERE dek_id = tid(51)$q$, 'MK409');

-- 11. Rotation and envelope swaps. New envelopes need the active generation; a swap
-- may target an active or retiring generation and nothing else.
SET LOCAL ROLE maktab_drive_admin;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
SELECT storage_test_expect(
    $q$SELECT storage_rotate_active_key(tid(52), 3, 'kms://me-ksa/cranl-ksa/ws-a', 1,
                                        wrapped_key(), now() + interval '30 days')$q$, 'MK409');
SELECT storage_rotate_active_key(tid(52), 2, 'kms://me-ksa/cranl-ksa/ws-a', 1, wrapped_key(),
                                 now() + interval '30 days');
SELECT t_assert((SELECT status FROM workspace_keys WHERE dek_id = tid(51)) = 'retiring'
    AND (SELECT status FROM workspace_keys WHERE dek_id = tid(52)) = 'active'
    AND (SELECT retain_until FROM workspace_keys WHERE dek_id = tid(51)) IS NOT NULL,
    'rotation demotes the old generation');
-- Swap blob 71 to the new generation: it needs its own reservation for the same scope.
SELECT storage_test_expect(
    $q$SELECT storage_swap_envelope(b32(71), b32(121), tid(52), 1, b32(13), b32(210),
                                    b32(211))$q$, '23503');
SELECT t_reserve(tid(52), 13, 41, 61, 1);
SELECT t_assert(NOT storage_swap_envelope(b32(71), b32(1), tid(52), 1, b32(13), b32(210),
                                          b32(211)), 'a stale digest does not swap');
SELECT t_assert(storage_swap_envelope(b32(71), b32(121), tid(52), 1, b32(13), b32(210),
                                      b32(211)), 'swap to the active generation');
SELECT t_assert(NOT storage_swap_envelope(b32(71), b32(121), tid(52), 1, b32(13), b32(210),
                                          b32(211)), 'a swap applies once');
SELECT t_assert((SELECT dek_id FROM blobs WHERE blob_id = b32(71)) = tid(52), 'pointer moved');
-- Swapping back to the retiring generation is allowed.
SELECT t_reserve(tid(51), 14, 41, 61, 1);
SELECT t_assert(storage_swap_envelope(b32(71), b32(211), tid(51), 1, b32(14), b32(212),
                                      b32(213)), 'swap to a retiring generation');
-- A Vault blob never swaps.
SELECT t_assert(NOT storage_swap_envelope(b32(73), b32(123), tid(52), 1, b32(13), b32(214),
                                          b32(215)), 'a vault blob has no server envelope');
-- Once the old generation is disabled nothing can move to it.
SELECT t_assert(storage_swap_envelope(b32(71), b32(213), tid(52), 1, b32(13), b32(210),
                                      b32(211)), 'back to the active generation');
UPDATE workspace_keys SET status = 'disabled' WHERE dek_id = tid(51);
SELECT t_reserve(tid(51), 15, 41, 61, 1);
SELECT storage_test_expect(
    $q$SELECT storage_swap_envelope(b32(71), b32(211), tid(51), 1, b32(15), b32(216),
                                    b32(217))$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET status = 'active' WHERE dek_id = tid(51)$q$, 'MK409');
-- The admin role cannot rewrite the logical blob.
SELECT storage_test_expect(
    $q$UPDATE blobs SET purpose = 'snapshot' WHERE blob_id = b32(71)$q$, '42501');
RESET ROLE;

SET LOCAL ROLE maktab_drive_app;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
-- A new envelope under a generation that is not active is refused.
SELECT t_reserve(tid(51), 16, 41, 68, 1);
SELECT storage_test_expect(
    $q$SELECT t_blob(74, 41, 'standard', 'original', 1, tid(51), 16, 68)$q$, 'MK409');
SELECT t_reserve(tid(52), 17, 41, 69, 1);
SELECT t_blob(74, 41, 'standard', 'original', 1, tid(52), 17, 69);

-- 12. Isolation: another tenant, another workspace and another region see nothing.
SELECT t_scope(tid(2), tid(20), 'me-ksa', tid(12));
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 0, 'foreign keys');
SELECT t_assert((SELECT count(*) FROM acl_entries) = 0, 'foreign grants');
SELECT t_assert((SELECT count(*) FROM item_identities) = 1, 'own identities only');
SELECT t_assert((SELECT count(*) FROM write_reservations) = 0, 'foreign reservations');
SELECT storage_test_expect($q$SELECT t_reserve(tid(52), 18, 41, 60, 1)$q$, '42501');
-- The same local item ID in another tenant is a different item.
SELECT t_assert(storage_create_object(tid(41), 'vault', tid(30), 'file', 'mine', 'key-1',
                                      b32(1)), 'two tenants reuse a local ID');
SELECT t_flush();
SELECT t_scope(tid(1), tid(22), 'me-ksa', tid(11));
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 0, 'another workspace');
SELECT t_scope(tid(1), tid(20), 'eu', tid(11));
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 0, 'another region');
SELECT t_assert((SELECT count(*) FROM acl_entries) = 0, 'another region grants');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(90), 'standard', tid(30), 'file', 'x', 'key-eu',
                                    b32(1))$q$, 'MK404');
RESET ROLE;

-- 13. Workers read scoped rows; the indexer writes the Standard-only index.
SET LOCAL ROLE maktab_worker;
SELECT t_scope(tid(1), tid(20), 'me-ksa', NULL);
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 2, 'worker reads keys');
SELECT t_assert((SELECT count(*) FROM blobs) = 4, 'worker reads blobs');
SELECT storage_test_expect($q$SELECT count(*) FROM acl_entries$q$, '42501');
SELECT storage_test_expect($q$SELECT t_reserve(tid(52), 19, 41, 60, 1)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE drive_items SET name = 'x' WHERE item_id = tid(41)$q$, '42501');
SELECT t_scope(tid(2), tid(20), 'me-ksa', NULL);
SELECT t_assert((SELECT count(*) FROM workspace_keys) = 0, 'worker scope');
RESET ROLE;

SET LOCAL ROLE maktab_indexer;
SELECT t_scope(tid(1), tid(20), 'me-ksa', NULL);
INSERT INTO standard_search_index (tenant_id, workspace_id, item_id, version, terms)
VALUES (tid(1), tid(20), tid(41), 1, to_tsvector('simple', 'synthetic terms'));
SELECT storage_test_expect(
    $q$INSERT INTO standard_search_index (tenant_id, workspace_id, item_id, version, terms)
       VALUES (tid(1), tid(20), tid(45), 1, to_tsvector('simple', 'secret'))$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO standard_search_index (tenant_id, workspace_id, item_id, version,
                                          encryption_mode, terms)
       VALUES (tid(1), tid(20), tid(45), 1, 'vault', to_tsvector('simple', 'secret'))$q$,
    '23514');
SELECT storage_test_expect($q$SELECT count(*) FROM workspace_keys$q$, '42501');
RESET ROLE;

-- 14. The R2 gateway's grants follow acl_epoch: moving the epoch of a workspace moves the
--     generation of each of its gateway grants, and of no other workspace's, so a grant
--     signed before the ACL changed fails the gateway's generation check.
INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                       object_version, blob_id, storage_mac, total_bytes)
VALUES (tid(1), tid(20), tid(41), 'eu', 'v1', b32(71), b32(72), 10);
INSERT INTO drive_access_grants (tenant_id, workspace_id, doc_id, subject_id, actor_id, role)
VALUES (tid(1), tid(20), tid(41), 'owner:a', tid(11), 'owner'),
       (tid(1), tid(20), tid(41), 'link:b', tid(12), 'viewer');
SELECT t_assert((SELECT bool_and(generation = 1) FROM drive_access_grants), 'fresh grants');
UPDATE workspaces SET acl_epoch = acl_epoch WHERE workspace_id = tid(20);
SELECT t_assert((SELECT bool_and(generation = 1) FROM drive_access_grants),
    'an unchanged epoch moves nothing');
UPDATE workspaces SET acl_epoch = acl_epoch + 1 WHERE workspace_id <> tid(20);
SELECT t_assert((SELECT bool_and(generation = 1) FROM drive_access_grants),
    'another workspace moves nothing here');
SET LOCAL ROLE maktab_drive_admin;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
UPDATE workspaces SET acl_epoch = acl_epoch + 1 WHERE workspace_id = tid(20);
RESET ROLE;
SELECT t_assert((SELECT count(*) = 2 AND bool_and(generation = 2) FROM drive_access_grants),
    'an epoch move fences every gateway grant of the workspace');
SELECT t_assert(NOT has_table_privilege('maktab_drive_admin', 'drive_access_grants', 'UPDATE'),
    'the admin role itself cannot write gateway grants');
SELECT t_assert(coalesce(current_setting('maktab.epoch_fence', true), '') = '',
    'the fence clears its workspace setting');
-- The fence role reaches no row outside the workspace it is fencing.
SET LOCAL ROLE maktab_epoch_fence_definer;
SELECT t_assert((SELECT count(*) FROM drive_access_grants) = 0,
    'the fence role sees nothing without a fence in progress');
RESET ROLE;

-- 15. Lowering the organization ceiling moves the epoch in the same statement, so the
--     gateway grants signed under the old ceiling are fenced; a ceiling change that leaves
--     the epoch where it is is refused.
SET LOCAL ROLE maktab_drive_admin;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
SELECT storage_test_expect(
    $q$UPDATE workspaces SET ceiling_bits = 1 WHERE workspace_id = tid(20)$q$, 'MK409');
UPDATE workspaces SET ceiling_bits = 1, acl_epoch = acl_epoch + 1 WHERE workspace_id = tid(20);
-- Legal hold alone is not a ceiling change.
UPDATE workspaces SET legal_hold = legal_hold WHERE workspace_id = tid(20);
RESET ROLE;
SELECT t_assert((SELECT count(*) = 2 AND bool_and(generation = 3) FROM drive_access_grants),
    'a ceiling change fences every gateway grant of the workspace');

-- 16. A revoked gateway row keeps its generation through an epoch move: it grants
--     nothing, and a restore reconcile revokes at the epoch from which only a newer ACL
--     change may grant again.
UPDATE drive_access_grants SET revoked = true, generation = 50 WHERE subject_id = 'link:b';
SET LOCAL ROLE maktab_drive_admin;
SELECT t_scope(tid(1), tid(20), 'me-ksa', tid(11));
UPDATE workspaces SET acl_epoch = acl_epoch + 1 WHERE workspace_id = tid(20);
RESET ROLE;
SELECT t_assert((SELECT generation = 50 AND revoked FROM drive_access_grants
                  WHERE subject_id = 'link:b'), 'a revoked row is not moved');
SELECT t_assert((SELECT generation = 4 AND NOT revoked FROM drive_access_grants
                  WHERE subject_id = 'owner:a'), 'a live row still is');

ROLLBACK;

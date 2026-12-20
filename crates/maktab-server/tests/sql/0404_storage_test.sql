-- Assertions for 0404_storage.sql, run by the `migrations-postgres` CI job against a
-- throwaway PostgreSQL after 0401_identity.sql and 0404_storage.sql were applied.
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

CREATE FUNCTION storage_test_scope(p_tenant uuid, p_actor uuid)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM set_config('maktab.tenant_id', coalesce(p_tenant::text, ''), true);
    PERFORM set_config('maktab.actor_id', coalesce(p_actor::text, ''), true);
END
$$;

-- Current ACL generation of the shared workspace ID in the scoped tenant.
CREATE FUNCTION storage_test_gen()
RETURNS bigint
LANGUAGE sql VOLATILE
AS $$
    SELECT acl_generation FROM storage_workspaces WHERE workspace_id = tid(20);
$$;

-- Tenants 1 and 2 with one owner each (11 and 12). Workspace 20 is used by both.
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

-- Every storage table enables and forces row-level security.
DO $$
BEGIN
    ASSERT (
        SELECT count(*) = 11 AND bool_and(c.relrowsecurity AND c.relforcerowsecurity)
          FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace
           AND c.relname IN (
               'storage_workspaces', 'workspace_keys', 'object_identities', 'objects',
               'write_reservations', 'object_versions', 'doc_acl', 'group_members',
               'object_ancestors', 'idempotency_keys', 'standard_search_index')
    ), 'row-level security must be enabled and forced on every storage table';
END
$$;

SET LOCAL ROLE maktab_app;

-- 1. A transaction with no bound scope sees nothing and writes nothing.
SELECT storage_test_scope(NULL, NULL);
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM storage_workspaces) = 0, 'unscoped storage_workspaces';
    ASSERT (SELECT count(*) FROM objects) = 0, 'unscoped objects';
END
$$;
SELECT storage_test_expect(
    $q$INSERT INTO storage_workspaces (tenant_id, workspace_id, home_region)
       VALUES (tid(1), tid(20), 'me-ksa')$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(20), tid(41), 'standard', NULL, 'key-1', b32(1))$q$,
    'MK401');
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(41), 'standard', 1, 1::smallint,
           1::smallint, tid(32), b32(51), b32(61), b32(71), 0, 1)$q$, 'MK401');
SELECT storage_test_expect(
    $q$SELECT storage_rotate_active_key(tid(20), tid(31), 1,
           'kms://me-ksa/local/standard-test', 1, wrapped_key(), now())$q$, 'MK401');

-- 2. Tenant 1: workspace, regional key references and key generations.
SELECT storage_test_scope(tid(1), tid(11));
INSERT INTO storage_workspaces (tenant_id, workspace_id, home_region)
VALUES (tid(1), tid(20), 'me-ksa');
-- A workspace is homed in the region of its tenant.
SELECT storage_test_expect(
    $q$INSERT INTO storage_workspaces (tenant_id, workspace_id, home_region)
       VALUES (tid(1), tid(21), 'eu')$q$, '23503');
-- Foreign, unverified and out-of-region key references are refused.
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(31), 1, 'kms://me-ksa/aws-bahrain/standard', 1,
               wrapped_key())$q$, 'MK409');
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(31), 1, 'kms://eu/cranl-eu/standard', 1,
               wrapped_key())$q$, 'MK409');
SELECT storage_rotate_active_key(tid(20), tid(31), 1, 'kms://me-ksa/local/standard-test', 1,
                                 wrapped_key(), now() + interval '35 days');
-- One active generation per workspace.
SELECT storage_test_expect(
    $q$INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                   kek_version, wrapped_dek)
       VALUES (tid(1), tid(20), tid(39), 2, 'kms://me-ksa/cranl-ksa/standard', 1,
               wrapped_key())$q$, '23505');
SELECT storage_test_expect(
    $q$SELECT storage_rotate_active_key(tid(20), tid(32), 4,
           'kms://me-ksa/local/standard-test', 1, wrapped_key(), now())$q$, 'MK409');
SELECT storage_rotate_active_key(tid(20), tid(32), 2, 'kms://me-ksa/local/standard-test', 1,
                                 wrapped_key(), now() + interval '35 days');
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM workspace_keys WHERE status = 'active') = 1, 'one active key';
    ASSERT (SELECT status = 'retiring' AND retain_until IS NOT NULL
              FROM workspace_keys WHERE dek_id = tid(31)), 'old generation is retiring';
END
$$;
-- A retiring generation never becomes the write generation again, key identity is
-- immutable and a wrapping never moves to an older version.
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET status = 'active' WHERE dek_id = tid(31)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET kek_ref = 'kms://me-ksa/cranl-ksa/other'
        WHERE dek_id = tid(31)$q$, '42501');
UPDATE workspace_keys SET kek_version = 2, wrapped_dek = wrapped_key() WHERE dek_id = tid(32);
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET kek_version = 1 WHERE dek_id = tid(32)$q$, 'MK409');
-- The home region is not updatable by the application role.
SELECT storage_test_expect(
    $q$UPDATE storage_workspaces SET home_region = 'eu' WHERE workspace_id = tid(20)$q$, '42501');

-- 3. Objects: explicit permanent mode, idempotent creation, creator grant.
DO $$
BEGIN
    ASSERT storage_create_object(tid(20), tid(41), 'standard', NULL, 'key-1', b32(1)),
        'created';
    ASSERT NOT storage_create_object(tid(20), tid(41), 'standard', NULL, 'key-1', b32(1)),
        'replayed';
    ASSERT storage_create_object(tid(20), tid(42), 'vault', NULL, 'key-2', b32(2)), 'vault';
    ASSERT (SELECT allow_bits = 127 FROM doc_acl WHERE object_id = tid(41)), 'creator grant';
    -- Creator grants do not invalidate outstanding grants of the workspace.
    ASSERT storage_test_gen() = 1, 'bootstrap grants keep the generation';
END
$$;
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(20), tid(48), 'standard', NULL, 'key-1', b32(9))$q$,
    'MK409');
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(20), tid(48), NULL, NULL, 'key-9', b32(9))$q$,
    'MK409');
SELECT storage_test_expect(
    $q$UPDATE objects SET encryption_mode = 'vault' WHERE object_id = tid(41)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE objects SET workspace_id = tid(21) WHERE object_id = tid(41)$q$, '42501');
SELECT storage_test_expect(
    $q$DELETE FROM object_identities WHERE object_id = tid(41)$q$, '42501');

-- 4. Versions: reservation, atomic publication, head and generation preconditions.
INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose, dek_id,
                                salt, chunk_count, total_len)
VALUES (tid(1), tid(20), tid(41), 1, 1, tid(32), b32(51), 1, 10);
-- The request names the other mode.
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(41), 'vault', 1, 1::smallint, 1::smallint,
           NULL, NULL, b32(61), b32(71), 0, storage_test_gen())$q$, 'MK409');
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(41), 'standard', 1, 1::smallint,
           1::smallint, tid(32), b32(51), b32(61), b32(71), 0, storage_test_gen() + 1)$q$,
    'MK412');
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(41), 'standard', 2, 1::smallint,
           1::smallint, tid(32), b32(51), b32(61), b32(71), 1, storage_test_gen())$q$,
    'MK412');
DO $$
BEGIN
    ASSERT storage_publish_version(tid(20), tid(41), 'standard', 1, 1::smallint, 1::smallint,
               tid(32), b32(51), b32(61), b32(71), 0, storage_test_gen()) = 1, 'published';
    ASSERT (SELECT head_version = 1 FROM objects WHERE object_id = tid(41)), 'head moved';
END
$$;
-- Replaying the same head loses.
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(41), 'standard', 1, 1::smallint,
           1::smallint, tid(32), b32(51), b32(61), b32(71), 0, storage_test_gen())$q$,
    'MK412');
-- A (dek_id, salt) pair is reserved once, for Standard objects only.
SELECT storage_test_expect(
    $q$INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose,
                                       dek_id, salt, chunk_count, total_len)
       VALUES (tid(1), tid(20), tid(41), 2, 1, tid(32), b32(51), 1, 10)$q$, '23505');
SELECT storage_test_expect(
    $q$INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose,
                                       dek_id, salt, chunk_count, total_len)
       VALUES (tid(1), tid(20), tid(42), 1, 1, tid(32), b32(52), 1, 10)$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose,
                                       dek_id, salt, chunk_count, total_len)
       VALUES (tid(1), tid(20), tid(41), 2, 1, tid(32), b32(52), 1, 4194305)$q$, '23514');
SELECT storage_test_expect(
    $q$UPDATE write_reservations SET total_len = 0 WHERE salt = b32(51)$q$, '42501');
-- A Standard version needs a key and a matching reservation.
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, blob_ref, sealed_digest)
       VALUES (tid(1), tid(20), tid(41), 'standard', 2, 1, 1, b32(62), b32(72))$q$, '23514');
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, dek_id, salt, blob_ref,
                                    sealed_digest)
       VALUES (tid(1), tid(20), tid(41), 'standard', 2, 1, 1, tid(32), b32(59), b32(62),
               b32(72))$q$, '23503');
-- The logical version is not updatable; only its physical envelope is.
SELECT storage_test_expect(
    $q$UPDATE object_versions SET version = 9 WHERE object_id = tid(41)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE object_versions SET encryption_mode = 'vault' WHERE object_id = tid(41)$q$,
    '42501');

-- Derivatives pin an existing original and leave the head alone.
INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose, dek_id,
                                salt, chunk_count, total_len)
VALUES (tid(1), tid(20), tid(41), 1, 6, tid(32), b32(53), 1, 10),
       (tid(1), tid(20), tid(41), 7, 6, tid(32), b32(54), 1, 10);
DO $$
BEGIN
    ASSERT storage_publish_version(tid(20), tid(41), 'standard', 1, 6::smallint, 1::smallint,
               tid(32), b32(53), b32(63), b32(73), 1, storage_test_gen()) = 1, 'derivative';
END
$$;
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(41), 'standard', 7, 6::smallint,
           1::smallint, tid(32), b32(54), b32(64), b32(74), 1, storage_test_gen())$q$,
    'MK404');

-- Envelope swap: compare-and-swap on the old digest, to a reserved salt only.
INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose, dek_id,
                                salt, chunk_count, total_len)
VALUES (tid(1), tid(20), tid(41), 1, 1, tid(32), b32(55), 1, 10);
DO $$
BEGIN
    ASSERT storage_swap_envelope(tid(20), tid(41), 1, 1::smallint, b32(71), tid(32), b32(55),
               b32(65), b32(75)), 'swapped';
    ASSERT NOT storage_swap_envelope(tid(20), tid(41), 1, 1::smallint, b32(71), tid(32),
               b32(55), b32(66), b32(76)), 'stale digest swaps nothing';
    ASSERT (SELECT version = 1 AND purpose = 1 AND salt = b32(55) AND sealed_digest = b32(75)
              FROM object_versions
             WHERE object_id = tid(41) AND purpose = 1), 'logical version unchanged';
END
$$;
SELECT storage_test_expect(
    $q$SELECT storage_swap_envelope(tid(20), tid(41), 1, 1::smallint, b32(75), tid(32),
           b32(58), b32(67), b32(77))$q$, '23503');

-- 5. Vault: opaque ciphertext only. No server key, no derivative, no quarantine.
DO $$
BEGIN
    ASSERT storage_publish_version(tid(20), tid(42), 'vault', 1, 1::smallint, 1::smallint,
               NULL, NULL, b32(81), b32(91), 0, storage_test_gen()) = 1, 'vault published';
END
$$;
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(42), 'standard', 2, 1::smallint,
           1::smallint, tid(32), b32(56), b32(82), b32(92), 1, storage_test_gen())$q$,
    'MK409');
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, blob_ref, sealed_digest)
       VALUES (tid(1), tid(20), tid(42), 'vault', 1, 6, 1, b32(83), b32(93))$q$, '23514');
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, blob_ref, sealed_digest)
       VALUES (tid(1), tid(20), tid(42), 'vault', 1, 12, 1, b32(83), b32(93))$q$, '23514');
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, dek_id, salt, blob_ref,
                                    sealed_digest)
       VALUES (tid(1), tid(20), tid(42), 'vault', 1, 2, 1, tid(32), b32(57), b32(83),
               b32(93))$q$, '23514');
-- A child row cannot claim another mode than its parent.
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, blob_ref, sealed_digest)
       VALUES (tid(1), tid(20), tid(41), 'vault', 2, 1, 1, b32(83), b32(93))$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO standard_search_index (tenant_id, workspace_id, object_id, version, terms)
       VALUES (tid(1), tid(20), tid(42), 1, to_tsvector('simple', 'synthetic'))$q$, '42501');

-- 6. A deleted object keeps its ID bound to the original mode.
DO $$
BEGIN
    ASSERT storage_create_object(tid(20), tid(43), 'standard', NULL, 'key-3', b32(3)),
        'created';
END
$$;
DELETE FROM objects WHERE object_id = tid(43);
SELECT storage_test_expect(
    $q$SELECT storage_create_object(tid(20), tid(43), 'vault', NULL, 'key-4', b32(4))$q$,
    'MK409');
DO $$
BEGIN
    ASSERT storage_create_object(tid(20), tid(43), 'standard', NULL, 'key-5', b32(5)),
        'same mode may reuse the ID';
END
$$;

-- 7. ACL changes, group changes and moves invalidate outstanding grants.
DO $$
DECLARE
    v_before bigint := storage_test_gen();
BEGIN
    INSERT INTO doc_acl (tenant_id, workspace_id, object_id, principal_type, principal_id,
                         allow_bits)
    VALUES (tid(1), tid(20), tid(41), 'group', tid(60), 1);
    ASSERT storage_test_gen() = v_before + 1, 'grant bumps the generation';
    UPDATE doc_acl SET deny_bits = 4 WHERE principal_id = tid(60);
    ASSERT storage_test_gen() = v_before + 2, 'denial bumps the generation';
    INSERT INTO group_members (tenant_id, group_id, actor_id) VALUES (tid(1), tid(60), tid(11));
    ASSERT storage_test_gen() = v_before + 3, 'group change bumps the generation';
    DELETE FROM doc_acl WHERE principal_id = tid(60);
    ASSERT storage_test_gen() = v_before + 4, 'revocation bumps the generation';
END
$$;
-- A group cannot contain an actor of another tenant, and a link grant needs a generation.
SELECT storage_test_expect(
    $q$INSERT INTO group_members (tenant_id, group_id, actor_id)
       VALUES (tid(1), tid(60), tid(12))$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO doc_acl (tenant_id, workspace_id, object_id, principal_type, principal_id,
                            allow_bits)
       VALUES (tid(1), tid(20), tid(41), 'link', tid(61), 1)$q$, '23514');

DO $$
DECLARE
    v_before bigint;
BEGIN
    ASSERT storage_create_object(tid(20), tid(44), 'standard', NULL, 'key-6', b32(6)), 'folder';
    ASSERT storage_create_object(tid(20), tid(45), 'vault', tid(44), 'key-7', b32(7)), 'child';
    ASSERT storage_create_object(tid(20), tid(46), 'standard', tid(45), 'key-8', b32(8)),
        'grandchild';
    ASSERT (SELECT count(*) FROM object_ancestors WHERE descendant_id = tid(46)) = 2, 'closure';
    ASSERT (SELECT depth FROM object_ancestors
             WHERE descendant_id = tid(46) AND ancestor_id = tid(44)) = 2, 'depth';
    v_before := storage_test_gen();
    UPDATE objects SET parent_id = NULL WHERE object_id = tid(45);
    ASSERT storage_test_gen() = v_before + 1, 'move bumps the generation';
    ASSERT (SELECT count(*) FROM object_ancestors WHERE descendant_id = tid(45)) = 0, 'detached';
    ASSERT (SELECT count(*) FROM object_ancestors WHERE descendant_id = tid(46)) = 1, 'subtree';
    UPDATE objects SET parent_id = tid(44) WHERE object_id = tid(45);
    ASSERT (SELECT count(*) FROM object_ancestors WHERE descendant_id = tid(46)) = 2, 'reattached';
    -- A move never changes the mode.
    ASSERT (SELECT encryption_mode = 'vault' FROM objects WHERE object_id = tid(45)), 'mode';
END
$$;
SELECT storage_test_expect(
    $q$UPDATE objects SET parent_id = tid(46) WHERE object_id = tid(44)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE objects SET parent_id = tid(44) WHERE object_id = tid(44)$q$, '23514');

-- 8. Tenant 2 reuses the same local IDs and shares nothing with tenant 1.
SELECT storage_test_scope(tid(2), tid(12));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM storage_workspaces) = 0, 'storage_workspaces are tenant scoped';
    ASSERT (SELECT count(*) FROM objects) = 0, 'objects are tenant scoped';
    ASSERT (SELECT count(*) FROM object_versions) = 0, 'versions are tenant scoped';
    ASSERT (SELECT count(*) FROM workspace_keys) = 0, 'keys are tenant scoped';
    ASSERT (SELECT count(*) FROM doc_acl) = 0, 'grants are tenant scoped';
    ASSERT (SELECT count(*) FROM write_reservations) = 0, 'reservations are tenant scoped';
    ASSERT (SELECT count(*) FROM idempotency_keys) = 0, 'idempotency is tenant scoped';
END
$$;
INSERT INTO storage_workspaces (tenant_id, workspace_id, home_region)
VALUES (tid(2), tid(20), 'me-ksa');
SELECT storage_rotate_active_key(tid(20), tid(33), 1, 'kms://me-ksa/local/standard-test', 1,
                                 wrapped_key(), now() + interval '35 days');
DO $$
BEGIN
    ASSERT storage_create_object(tid(20), tid(41), 'vault', NULL, 'key-1', b32(1)),
        'the same local ID is a different object in another tenant';
    ASSERT (SELECT count(*) FROM objects) = 1, 'own object only';
END
$$;
-- Writes into the other tenant are refused or touch nothing.
SELECT storage_test_expect(
    $q$INSERT INTO objects (tenant_id, workspace_id, object_id, encryption_mode)
       VALUES (tid(1), tid(20), tid(49), 'standard')$q$, '42501');
SELECT storage_test_expect(
    $q$INSERT INTO doc_acl (tenant_id, workspace_id, object_id, principal_type, principal_id,
                            allow_bits)
       VALUES (tid(1), tid(20), tid(41), 'actor', tid(12), 255)$q$, '42501');
UPDATE objects SET head_version = 99 WHERE tenant_id = tid(1);
UPDATE object_versions SET state = 'retired' WHERE tenant_id = tid(1);
-- A key of another tenant cannot seal this tenant's data.
SELECT storage_test_expect(
    $q$INSERT INTO write_reservations (tenant_id, workspace_id, object_id, version, purpose,
                                       dek_id, salt, chunk_count, total_len)
       VALUES (tid(2), tid(20), tid(41), 1, 1, tid(32), b32(50), 1, 10)$q$, '23503');
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(44), 'standard', 1, 1::smallint,
           1::smallint, tid(33), b32(50), b32(60), b32(70), 0, storage_test_gen())$q$,
    'MK404');

SELECT storage_test_scope(tid(1), tid(11));
DO $$
BEGIN
    ASSERT (SELECT head_version = 1 AND encryption_mode = 'standard'
              FROM objects WHERE object_id = tid(41)), 'untouched by the other tenant';
    ASSERT (SELECT bool_and(state = 'published') FROM object_versions), 'versions untouched';
END
$$;

-- 9. The indexing role maintains the Standard-only index and nothing else.
RESET ROLE;
SET LOCAL ROLE maktab_indexer;
INSERT INTO standard_search_index (tenant_id, workspace_id, object_id, version, terms)
VALUES (tid(1), tid(20), tid(41), 1, to_tsvector('simple', 'synthetic terms'));
SELECT storage_test_expect(
    $q$INSERT INTO standard_search_index (tenant_id, workspace_id, object_id, version, terms)
       VALUES (tid(1), tid(20), tid(42), 1, to_tsvector('simple', 'synthetic'))$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO standard_search_index (tenant_id, workspace_id, object_id, version,
                                          encryption_mode, terms)
       VALUES (tid(1), tid(20), tid(42), 1, 'vault', to_tsvector('simple', 'synthetic'))$q$,
    '23514');
SELECT storage_test_expect($q$SELECT count(*) FROM workspace_keys$q$, '42501');
SELECT storage_test_expect($q$SELECT count(*) FROM doc_acl$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE objects SET head_version = 5 WHERE object_id = tid(41)$q$, '42501');
SELECT storage_test_scope(tid(2), tid(12));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM standard_search_index) = 0, 'the index is tenant scoped';
END
$$;

-- 10. Workers read scoped rows and write nothing.
RESET ROLE;
SET LOCAL ROLE maktab_worker;
SELECT storage_test_scope(tid(1), tid(11));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM object_versions) = 3, 'worker reads scoped versions';
END
$$;
SELECT storage_test_expect(
    $q$INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode,
                                    version, purpose, schema_ver, blob_ref, sealed_digest)
       VALUES (tid(1), tid(20), tid(42), 'vault', 2, 1, 1, b32(84), b32(94))$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT storage_publish_version(tid(20), tid(42), 'vault', 2, 1::smallint, 1::smallint,
           NULL, NULL, b32(84), b32(94), 1, 1)$q$, '42501');
SELECT storage_test_expect($q$UPDATE doc_acl SET allow_bits = 255$q$, '42501');
SELECT storage_test_expect($q$SELECT count(*) FROM doc_acl$q$, '42501');

-- 11. The triggers hold even for the table owner, who bypasses grants and policies.
RESET ROLE;
SELECT storage_test_expect(
    $q$UPDATE objects SET encryption_mode = 'vault'
        WHERE tenant_id = tid(1) AND object_id = tid(41)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE objects SET head_version = 0
        WHERE tenant_id = tid(1) AND object_id = tid(41)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE storage_workspaces SET home_region = 'eu' WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE storage_workspaces SET acl_generation = 1 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE object_versions SET encryption_mode = 'vault'
        WHERE tenant_id = tid(1) AND object_id = tid(41)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE object_versions SET purpose = 10
        WHERE tenant_id = tid(1) AND object_id = tid(41) AND purpose = 6$q$, 'MK409');
SELECT storage_test_expect(
    $q$DELETE FROM object_identities WHERE tenant_id = tid(1) AND object_id = tid(43)$q$,
    'MK409');
SELECT storage_test_expect(
    $q$UPDATE object_identities SET encryption_mode = 'vault'
        WHERE tenant_id = tid(1) AND object_id = tid(41)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE write_reservations SET total_len = 0 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE workspace_keys SET dek_id = tid(38) WHERE dek_id = tid(31)$q$, 'MK409');

ROLLBACK;

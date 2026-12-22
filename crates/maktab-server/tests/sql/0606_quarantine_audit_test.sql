-- Assertions for 0606_quarantine_audit.sql, run by the `migrations-postgres` CI job
-- against a throwaway PostgreSQL right after that migration was applied (every earlier
-- migration of MIGRATIONS is in place). Everything runs in one transaction that is rolled
-- back. All rows are synthetic.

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

-- The runtime binding: a pinned search_path and the transaction-local scope, in the KSA
-- region.
CREATE FUNCTION storage_test_bind(p_tenant uuid, p_workspace uuid, p_actor uuid)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);
    PERFORM pg_catalog.set_config('maktab.tenant_id', coalesce(p_tenant::text, ''), true);
    PERFORM pg_catalog.set_config('maktab.workspace_id', coalesce(p_workspace::text, ''), true);
    PERFORM pg_catalog.set_config(
        'maktab.region', CASE WHEN p_tenant IS NULL THEN '' ELSE 'me-ksa' END, true);
    PERFORM pg_catalog.set_config('maktab.actor_id', coalesce(p_actor::text, ''), true);
END
$$;

-- Workspace 20 of a tenant.
CREATE FUNCTION storage_test_scope(p_tenant uuid, p_actor uuid)
RETURNS void
LANGUAGE sql
AS $$
    SELECT storage_test_bind(p_tenant, CASE WHEN p_tenant IS NULL THEN NULL ELSE tid(20) END,
                             p_actor);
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

-- An open Drive upload of actor 11 with 5000 reserved bytes, as Drive's quota service
-- leaves it.
CREATE FUNCTION test_drive_upload(p_item uuid, p_op integer)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    INSERT INTO uploads (tenant_id, workspace_id, op_id, actor_id, item_id, reserved, expires_at,
                         request_mac, state)
    VALUES (tid(1), tid(20), tid(p_op), tid(11), p_item, 5000, now() + interval '1 hour',
            b32(7), 'open');
    UPDATE workspaces SET reserved_bytes = reserved_bytes + 5000
     WHERE tenant_id = tid(1) AND workspace_id = tid(20);
END
$$;

-- Reserve upload `p_upload` for the Drive upload `1000 + p_upload` under the current
-- workspace epoch.
CREATE FUNCTION test_reserve(p_item uuid, p_upload integer, p_key integer, p_version bigint)
RETURNS uuid
LANGUAGE sql VOLATILE
AS $$
    SELECT quarantine_reserve(p_item, tid(p_upload), 'nosos', 1000, p_version, b32(p_key),
                              b32(2), (SELECT acl_epoch FROM workspaces), tid(91),
                              tid(1000 + p_upload));
$$;

-- Reserve, receive and stage upload `p_upload` (salt, address and digest from `p_seed`).
CREATE FUNCTION test_quarantine(p_item uuid, p_upload integer, p_version bigint, p_seed integer)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM test_drive_upload(p_item, 1000 + p_upload);
    PERFORM test_reserve(p_item, p_upload, p_upload, p_version);
    PERFORM quarantine_receive(tid(p_upload));
    PERFORM quarantine_stage(tid(p_upload), 1000, tid(31), b32(p_seed), b32(p_seed + 1),
                             b32(p_seed + 2));
END
$$;

-- The envelope of an original of item 41, reserved before it is sealed.
CREATE FUNCTION test_reservation(p_object integer, p_salt integer)
RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version, purpose,
                                    dek_id, salt, chunk_count, total_len)
    VALUES (tid(1), tid(20), tid(41), tid(p_object), 1, 1, tid(31), b32(p_salt), 1, 1000);
$$;

-- A version of item 41 with one blob in all four slots.
CREATE FUNCTION test_version(p_version integer, p_seq bigint, p_op integer, p_blob integer)
RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id,
                          frontier, kind, original, snapshot, manifest, projection)
    VALUES (tid(1), tid(20), tid(41), tid(p_version), p_seq, tid(11), tid(p_op), '\x00',
            'import', b32(p_blob), b32(p_blob), b32(p_blob), b32(p_blob));
$$;

-- A reserved envelope of item 41 for one blob slot (`p_code`, as in write_reservations).
CREATE FUNCTION test_slot_reservation(p_object integer, p_salt integer, p_code smallint)
RETURNS void
LANGUAGE sql
AS $$
    INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version,
                                    purpose, dek_id, salt, chunk_count, total_len)
    VALUES (tid(1), tid(20), tid(41), tid(p_object), 1, p_code, tid(31), b32(p_salt), 1,
            1000);
$$;

-- A ready Standard blob of item 41 with its own reservation: `p_purpose` names the slot.
CREATE FUNCTION test_blob(p_blob integer, p_object integer, p_salt integer, p_purpose text,
                          p_mac integer)
RETURNS void
LANGUAGE plpgsql
AS $$
DECLARE
    v_code smallint := CASE p_purpose WHEN 'projection' THEN 5 WHEN 'tile' THEN 7 END;
BEGIN
    PERFORM test_slot_reservation(p_object, p_salt, v_code);
    INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt,
                       purpose, object_version, storage_mac, size_bytes, state, item_id,
                       encryption_mode, purpose_code, schema_ver, sealed_digest)
    VALUES (tid(1), tid(20), b32(p_blob), tid(p_object), tid(31), 1, b32(p_salt), p_purpose,
            1, b32(p_mac), 1000, 'ready', tid(41), 'standard', v_code, 1, b32(p_mac + 100));
END
$$;

-- The scanner worker's steps. Only `maktab_scanner` may lease, judge and publish, so each
-- wrapper runs its call as that role, under the scope the caller bound, and returns to
-- the caller's role. A failing call rolls the role change back with it.
CREATE FUNCTION s_lease(p_upload uuid, p_profile integer, p_job uuid)
RETURNS integer
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
    v_result integer;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    v_result := quarantine_lease(p_upload, p_profile, p_job);
    EXECUTE format('SET LOCAL ROLE %I', v_role);
    RETURN v_result;
END
$$;

-- The derive task's steps, as the scanner. A tile `n` is sealed under its own reserved
-- envelope (object tid(n), salt b32(n)) and stored under the mac b32(p_mac).
CREATE FUNCTION s_lease_derive(p_upload uuid, p_lease uuid)
RETURNS void
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    PERFORM quarantine_lease_derive(p_upload, p_lease);
    EXECUTE format('SET LOCAL ROLE %I', v_role);
END
$$;

CREATE FUNCTION s_register_tile(p_upload uuid, p_lease uuid, p_tile integer, p_mac integer)
RETURNS void
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    PERFORM quarantine_register_tile(p_upload, p_lease, 1::smallint, b32(p_tile), tid(p_tile),
                                     tid(31), 1, b32(p_tile), b32(p_mac), 512,
                                     b32(p_mac + 100));
    EXECUTE format('SET LOCAL ROLE %I', v_role);
END
$$;

CREATE FUNCTION s_finish_derive(p_upload uuid, p_lease uuid)
RETURNS void
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    PERFORM quarantine_finish_derive(p_upload, p_lease);
    EXECUTE format('SET LOCAL ROLE %I', v_role);
END
$$;

CREATE FUNCTION s_complete(p_upload uuid, p_job uuid, p_verdict text, p_reason text)
RETURNS text
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
    v_result text;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    v_result := quarantine_complete(p_upload, p_job, p_verdict, p_reason);
    EXECUTE format('SET LOCAL ROLE %I', v_role);
    RETURN v_result;
END
$$;

CREATE FUNCTION s_reject(p_upload uuid, p_job uuid, p_reason text, p_verdict text)
RETURNS void
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    PERFORM quarantine_reject(p_upload, p_job, p_reason, p_verdict);
    EXECUTE format('SET LOCAL ROLE %I', v_role);
END
$$;

CREATE FUNCTION s_publish(p_upload uuid, p_job uuid, p_schema smallint, p_blob bytea,
                          p_object uuid, p_dek uuid, p_key_version integer, p_salt bytea,
                          p_mac bytea, p_digest bytea, p_epoch bigint)
RETURNS bigint
LANGUAGE plpgsql
AS $$
DECLARE
    v_role text := current_user;
    v_result bigint;
BEGIN
    SET LOCAL ROLE maktab_scanner;
    v_result := quarantine_publish(p_upload, p_job, p_schema, p_blob, p_object, p_dek,
                                   p_key_version, p_salt, p_mac, p_digest, p_epoch);
    EXECUTE format('SET LOCAL ROLE %I', v_role);
    RETURN v_result;
END
$$;

-- One row of the gateway's own trail (0301) for tenant 2, chained to `p_prev`.
CREATE FUNCTION t_gateway_event(p_seq integer, p_region text, p_code text, p_prev text)
RETURNS text
LANGUAGE plpgsql
AS $$
DECLARE
    v_payload text := format('%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s', p_seq, 1800000000000,
                             p_region, tid(2), tid(20), tid(45), tid(12), p_code, 3, 7, p_prev);
    v_hash text := encode(sha256(convert_to(v_payload, 'UTF8')), 'hex');
BEGIN
    INSERT INTO drive_audit_events (tenant_id, seq, occurred_at, region, workspace_id, doc_id,
                                    actor_id, event_code, generation, epoch, prev_hash,
                                    entry_hash)
    VALUES (tid(2), p_seq, 1800000000000, p_region, tid(20), tid(45), tid(12), p_code, 3, 7,
            p_prev, v_hash);
    RETURN v_hash;
END
$$;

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

-- Workspace 20 with its root folder 30 in both tenants. Tenant 1 also has workspace 21.
INSERT INTO organizations (tenant_id) VALUES (tid(1)), (tid(2));
INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes)
VALUES (tid(1), tid(20), 'me-ksa', 1000000),
       (tid(1), tid(21), 'me-ksa', 1000000),
       (tid(2), tid(20), 'me-ksa', 1000000);
INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id,
                         boundary, encryption_mode)
VALUES (tid(1), tid(20), tid(30), NULL, 'folder', 'root', tid(11), 'restricted', 'standard'),
       (tid(1), tid(21), tid(30), NULL, 'folder', 'root', tid(11), 'restricted', 'standard'),
       (tid(2), tid(20), tid(30), NULL, 'folder', 'root', tid(12), 'restricted', 'standard');
INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth)
VALUES (tid(1), tid(20), tid(30), tid(30), 0),
       (tid(1), tid(21), tid(30), tid(30), 0),
       (tid(2), tid(20), tid(30), tid(30), 0);
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;

-- 0. Shape of the schema.
SELECT t_assert(to_regclass('public.upload_outbox') IS NULL,
                'scan and derive work is queued on the Drive outbox, not a second one');
SELECT t_assert(NOT has_table_privilege('maktab_app', 'quarantine_uploads', 'SELECT')
    AND NOT has_function_privilege(
        'maktab_app', 'audit_append(uuid, uuid, text, uuid, text, integer, uuid)', 'EXECUTE'),
    'the identity role has no intake or audit grant');
-- Every function of this migration pins its search_path.
SELECT t_assert((
    SELECT count(*) = 0
      FROM pg_proc p
     WHERE p.pronamespace = 'public'::regnamespace
       AND (p.proname LIKE 'quarantine\_%' OR p.proname LIKE 'audit\_%'
            OR p.proname LIKE 'quota\_%'
            OR p.proname IN ('storage_tenant', 'storage_region', 'storage_region_bound',
                             'storage_now_ms', 'upload_transition_allowed',
                             'versions_quarantine_gate', 'uploads_commit_gate',
                             'drive_audit_fold', 'drive_audit_event_code',
                             'drive_blob_servable', 'drive_blob_authorizations_gate'))
       AND NOT coalesce(p.proconfig, '{}') @> ARRAY['search_path=pg_catalog, public, pg_temp']
), 'every function pins pg_catalog, public, pg_temp');
-- No SECURITY DEFINER function of this migration runs as a superuser: each is owned by
-- one of the two definer roles, which cannot log in and do not bypass row-level security.
SELECT t_assert((
    SELECT count(*) >= 16
           AND bool_and(r.rolname IN ('maktab_intake_definer', 'maktab_audit_definer')
                        AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcanlogin)
      FROM pg_proc p
      JOIN pg_roles r ON r.oid = p.proowner
     WHERE p.pronamespace = 'public'::regnamespace
       AND p.prosecdef
       AND (p.proname LIKE 'quarantine\_%' OR p.proname LIKE 'audit\_%'
            OR p.proname LIKE 'quota\_%' OR p.proname = 'drive_audit_fold')
), 'restricted functions are owned by the definer roles');
SELECT t_assert((
    SELECT count(*) = 5 AND bool_and(NOT rolcanlogin AND NOT rolbypassrls AND NOT rolsuper)
      FROM pg_roles
     WHERE rolname IN ('maktab_auditor', 'maktab_audit_signer', 'maktab_scanner',
                       'maktab_intake_definer', 'maktab_audit_definer')
), 'the roles of this migration cannot log in or bypass row-level security');
SELECT t_assert((
    SELECT count(*) = 2 AND bool_and(NOT rolinherit)
      FROM pg_roles
     WHERE rolname IN ('maktab_intake_definer', 'maktab_audit_definer')
), 'the definer roles inherit nothing');
-- Only the scanner worker leases, judges and publishes. The application keeps the
-- uploader's own reject during receiving, and nobody else runs any of the four.
SELECT t_assert((
    SELECT bool_and(has_function_privilege('maktab_scanner', f, 'EXECUTE'))
           AND NOT bool_or(has_function_privilege(r, f, 'EXECUTE'))
      FROM unnest(ARRAY['quarantine_lease(uuid, integer, uuid)',
                        'quarantine_complete(uuid, uuid, text, text)',
                        'quarantine_publish(uuid, uuid, smallint, bytea, uuid, uuid, integer, '
                        'bytea, bytea, bytea, bigint)']) AS f,
           unnest(ARRAY['maktab_drive_app', 'maktab_worker', 'maktab_auditor',
                        'maktab_audit_signer', 'maktab_drive_admin']) AS r
), 'only the scanner leases, records verdicts and publishes');
SELECT t_assert(
    has_function_privilege('maktab_scanner', 'quarantine_reject(uuid, uuid, text, text)',
                           'EXECUTE')
    AND has_function_privilege('maktab_drive_app', 'quarantine_reject(uuid, uuid, text, text)',
                               'EXECUTE'),
    'the scanner rejects, and the uploader still withdraws a receiving upload');
SELECT t_assert((
    SELECT bool_and(NOT has_table_privilege('maktab_scanner', t, 'SELECT')
                    AND NOT has_table_privilege('maktab_scanner', t, 'INSERT'))
      FROM unnest(ARRAY['quarantine_uploads', 'parse_jobs', 'blobs', 'versions',
                        'audit_entries']) AS t
), 'the scanner reaches the tables only through the restricted functions');
-- Auditors read the chain only through audit_read_entries, which records the read.
SELECT t_assert(
    NOT has_table_privilege('maktab_auditor', 'audit_entries', 'SELECT')
    AND has_function_privilege('maktab_auditor', 'audit_read_entries(bigint, integer, uuid)',
                               'EXECUTE')
    AND NOT has_function_privilege('maktab_drive_app',
                                   'audit_read_entries(bigint, integer, uuid)', 'EXECUTE'),
    'auditors read the chain only through the recording function');
-- The gateway's codes map to chain events by exact value.
SELECT t_assert(
    drive_audit_event_code('drive.blob_revoke') = 'revocation'
    AND drive_audit_event_code('share.passcode.lockout') = 'access_denied'
    AND drive_audit_event_code('share.grant.put') = 'acl_change'
    AND drive_audit_event_code('grant.put') IS NULL
    AND drive_audit_event_code('drive.blob_revoked') IS NULL
    AND drive_audit_event_code('xshare.link.revoke') IS NULL,
    'exact codes only');
-- Row-level security is enabled and forced on every table of this migration.
SELECT t_assert((
    SELECT count(*) = 9 AND bool_and(c.relrowsecurity AND c.relforcerowsecurity)
      FROM pg_class c
     WHERE c.relnamespace = 'public'::regnamespace
       AND c.relname IN ('quarantine_uploads', 'upload_keys', 'parse_jobs', 'rate_buckets',
                         'audit_head', 'audit_entries', 'audit_checkpoints',
                         'audit_signing_keys', 'audit_readers')
), 'row-level security is forced on the upload, bucket and audit tables');
-- No runtime role can write an upload row, and none can set a state or a verdict.
SELECT t_assert((
    SELECT bool_and(NOT has_table_privilege(r, t, 'INSERT')
                    AND NOT has_table_privilege(r, t, 'UPDATE')
                    AND NOT has_table_privilege(r, t, 'DELETE')
                    AND NOT has_any_column_privilege(r, t, 'UPDATE'))
      FROM unnest(ARRAY['maktab_drive_app', 'maktab_worker', 'maktab_drive_purge',
                        'maktab_drive_admin']) AS r,
           unnest(ARRAY['quarantine_uploads', 'upload_keys', 'parse_jobs', 'rate_buckets',
                        'audit_head', 'audit_entries', 'audit_checkpoints']) AS t
), 'runtime roles hold no write privilege on the upload, bucket and audit tables');

-- 1. The database encodes and hashes an audit record exactly like the independent
--    reference encoder (the same vector is asserted in maktab-crypto).
DO $$
DECLARE
    v_cbor bytea := audit_record_cbor(
        'me-ksa', '00000000-0000-0000-0000-000000000011', 1, decode(repeat('00', 32), 'hex'),
        1800000000000, '00000000-0000-0000-0000-000000000022', 'upload_published',
        '00000000-0000-0000-0000-000000000033', 'success', 1,
        '00000000-0000-0000-0000-000000000044');
BEGIN
    ASSERT encode(v_cbor, 'hex') =
        '8c6f6d616b7461622e61756469742e7631666d652d6b7361500000000000000000000000'
        || '00000000110158200000000000000000000000000000000000000000000000000000000000'
        || '0000001b000001a3185c500050000000000000000000000000000000227075706c6f6164'
        || '5f7075626c69736865645000000000000000000000000000000033677375636365737301'
        || '5000000000000000000000000000000044', 'record encoding';
    ASSERT encode(sha256(v_cbor), 'hex') =
        '7011c8d24e5c2f0a21558d7550a97dff21dc56bac028d545881729a7b552ffb4', 'record hash';
    -- Shortest-form heads at every width boundary.
    ASSERT encode(audit_cbor_head(0, 23), 'hex') = '17', 'direct';
    ASSERT encode(audit_cbor_head(0, 24), 'hex') = '1818', 'one byte';
    ASSERT encode(audit_cbor_head(0, 255), 'hex') = '18ff', 'one byte max';
    ASSERT encode(audit_cbor_head(0, 256), 'hex') = '190100', 'two bytes';
    ASSERT encode(audit_cbor_head(0, 65536), 'hex') = '1a00010000', 'four bytes';
    ASSERT encode(audit_cbor_head(0, 4294967296), 'hex') = '1b0000000100000000', 'eight';
END
$$;

-- Non-superuser owners lack SET on roles they created until explicitly granted;
-- grant temporary SET (rolled back at the end of this test transaction) so the
-- assertions below can exercise each service role.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_drive_app, maktab_drive_admin, maktab_drive_purge, '
            'maktab_worker, maktab_scanner, maktab_intake_definer, '
            'maktab_audit_signer, maktab_auditor '
            'TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
    END IF;
END
$$;

SET LOCAL ROLE maktab_drive_app;

-- 2. Without a bound scope nothing is visible and nothing can be reserved.
SELECT storage_test_scope(NULL, NULL);
SELECT t_assert((SELECT count(*) = 0 FROM quarantine_uploads), 'unscoped uploads');
SELECT storage_test_expect($q$SELECT test_reserve(tid(41), 81, 1, 1)$q$, 'MK401');

-- 3. Tenant 1: an active key generation, one Standard and one Vault file.
RESET ROLE;
SET LOCAL ROLE maktab_drive_admin;
SELECT storage_test_scope(tid(1), tid(11));
INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version,
                            wrapped_dek)
VALUES (tid(1), tid(20), tid(31), 1, 'kms://me-ksa/cranl-ksa/ws-a', 1, wrapped_key());
RESET ROLE;
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
SELECT t_assert(
    storage_create_object(tid(41), 'standard', tid(30), 'file', 'a.txt', 'key-1', b32(1)),
    'standard file');
SELECT t_assert(
    storage_create_object(tid(42), 'vault', tid(30), 'file', 'secret', 'key-2', b32(2)),
    'vault file');
-- A second Standard file, which holds no version: an original of item 41 is not its own.
SELECT t_assert(
    storage_create_object(tid(43), 'standard', tid(30), 'file', 'b.txt', 'key-3', b32(150)),
    'another standard file');
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;

-- 4. Reservation: tied to an open Drive upload, idempotent, version-checked, Standard
--    only, bounded per engine.
-- No Drive upload holds a reservation for this operation yet.
SELECT storage_test_expect($q$SELECT test_reserve(tid(41), 81, 1, 1)$q$, 'MK404');
SELECT test_drive_upload(tid(41), 1081);
SELECT test_drive_upload(tid(41), 1089);
SELECT test_drive_upload(tid(42), 1088);
DO $$
BEGIN
    ASSERT test_reserve(tid(41), 81, 1, 1) = tid(81), 'reserved';
    -- The same key and request return the original upload.
    ASSERT test_reserve(tid(41), 89, 1, 1) = tid(81), 'replayed';
    ASSERT (SELECT count(*) FROM quarantine_uploads) = 1, 'one upload';
    ASSERT (SELECT state = 'reserved' AND attempts = 0
                   AND expires_at > now() + interval '23 hours'
                   AND expires_at <= clock_timestamp() + interval '24 hours'
              FROM quarantine_uploads), 'starts reserved, for 24 hours of the database clock';
END
$$;
-- The same key with another request.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(41), tid(89), 'nosos', 1000, 1, b32(1), b32(3),
           (SELECT acl_epoch FROM workspaces), tid(91), tid(1089))$q$, 'MK409');
-- One intake per Drive upload.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(41), tid(89), 'nosos', 1000, 1, b32(8), b32(2),
           (SELECT acl_epoch FROM workspaces), tid(91), tid(1081))$q$, '23505');
-- A Vault item never enters the pipeline, even with an open Drive upload.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(42), tid(89), 'nosos', 1000, 1, b32(9), b32(2),
           (SELECT acl_epoch FROM workspaces), tid(91), tid(1088))$q$, 'MK404');
-- The Drive upload belongs to another item.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(41), tid(89), 'nosos', 1000, 1, b32(9), b32(2),
           (SELECT acl_epoch FROM workspaces), tid(91), tid(1088))$q$, 'MK404');
-- A stale authorization and a stale head.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(41), tid(89), 'nosos', 1000, 1, b32(9), b32(2),
           (SELECT acl_epoch + 1 FROM workspaces), tid(91), tid(1089))$q$, 'MK412');
SELECT storage_test_expect($q$SELECT test_reserve(tid(41), 89, 9, 2)$q$, 'MK412');
-- Over the 8 MiB Rosoom input cap, and an unknown engine.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(41), tid(89), 'rosoom', 8388609, 1, b32(9), b32(2),
           (SELECT acl_epoch FROM workspaces), tid(91), tid(1089))$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(41), tid(89), 'unknown', 10, 1, b32(9), b32(2),
           (SELECT acl_epoch FROM workspaces), tid(91), tid(1089))$q$, '23514');
-- The request role writes no upload row itself.
SELECT storage_test_expect(
    $q$INSERT INTO quarantine_uploads (tenant_id, workspace_id, item_id, version, upload_id,
                                       actor_id, engine, declared_bytes, acl_epoch, request_id,
                                       op_id, expires_at)
       VALUES (tid(1), tid(20), tid(41), 1, tid(89), tid(11), 'nosos', 10, 1, tid(91),
               tid(1089), now())$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'published' WHERE upload_id = tid(81)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET verdict = 'complete' WHERE upload_id = tid(81)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET attempts = 0 WHERE upload_id = tid(81)$q$, '42501');
SELECT storage_test_expect(
    $q$INSERT INTO parse_jobs (tenant_id, workspace_id, upload_id, profile_ver, attempt,
                               job_id, lease_until)
       VALUES (tid(1), tid(20), tid(81), 1, 1, tid(109), now())$q$, '42501');

-- 5. Receiving and staging.
SELECT storage_test_expect(
    $q$SELECT quarantine_stage(tid(81), 1000, tid(31), b32(3), b32(4), b32(5))$q$, 'MK409');
SELECT quarantine_receive(tid(81));
SELECT storage_test_expect($q$SELECT quarantine_receive(tid(81))$q$, 'MK409');
-- The received length must equal the declared length.
SELECT storage_test_expect(
    $q$SELECT quarantine_stage(tid(81), 999, tid(31), b32(3), b32(4), b32(5))$q$, 'MK422');
SELECT quarantine_stage(tid(81), 1000, tid(31), b32(3), b32(4), b32(5));
DO $$
BEGIN
    ASSERT (SELECT state = 'quarantined' AND actual_bytes = 1000 FROM quarantine_uploads
             WHERE upload_id = tid(81)), 'quarantined';
    -- One opaque pointer on the Drive outbox, deduplicated on the upload.
    ASSERT (SELECT count(*) = 1
                   AND bool_and(dedupe = uuid_send(tid(81)) AND payload_cipher = uuid_send(tid(81))
                                AND done_at IS NULL AND dead_at IS NULL)
              FROM outbox WHERE topic = 'upload.scan'), 'scan entry on the Drive outbox';
END
$$;
-- Only the uploader rejects a receiving upload, and only while it is being received.
SELECT storage_test_expect(
    $q$SELECT quarantine_reject(tid(81), NULL, 'store', NULL)$q$, 'MK409');

-- 6. Leases: one live lease per upload, two live jobs per tenant.
SELECT test_quarantine(tid(41), 82, 1, 13);
SELECT test_quarantine(tid(41), 83, 1, 16);
DO $$
BEGIN
    ASSERT s_lease(tid(81), 1, tid(101)) = 1, 'first lease';
    ASSERT (SELECT state = 'scanning' AND attempts = 1 FROM quarantine_uploads
             WHERE upload_id = tid(81)), 'scanning';
    ASSERT (SELECT lease_until > clock_timestamp() + interval '50 seconds'
                   AND lease_until <= clock_timestamp() + interval '60 seconds'
              FROM parse_jobs WHERE job_id = tid(101)), 'a 60 second lease on the database clock';
    ASSERT s_lease(tid(82), 1, tid(102)) = 1, 'second lease';
    ASSERT quarantine_active_jobs() = 2, 'two live jobs';
END
$$;
SELECT storage_test_expect($q$SELECT s_lease(tid(81), 1, tid(109))$q$, 'MK409');
SELECT storage_test_expect($q$SELECT s_lease(tid(83), 1, tid(103))$q$, 'MK429');
SELECT storage_test_expect($q$SELECT s_lease(tid(89), 1, tid(103))$q$, 'MK404');

-- 7. The verdict and the state are written together, by the job that holds the lease.
SELECT storage_test_expect(
    $q$SELECT s_complete(tid(81), tid(102), 'complete', 'none')$q$, 'MK409');
SELECT storage_test_expect(
    $q$SELECT s_complete(tid(81), tid(101), 'fine', 'none')$q$, 'MK409');
-- Even the owner of the table cannot turn an upload clean without a completed job.
RESET ROLE;
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete'
        WHERE upload_id = tid(81)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'published', verdict = 'complete',
              final_ref = b32(61)
        WHERE upload_id = tid(81)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET engine = 'rosoom' WHERE upload_id = tid(81)$q$, 'MK409');
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
DO $$
BEGIN
    ASSERT s_complete(tid(81), tid(101), 'complete', 'none') = 'clean', 'clean';
    ASSERT (SELECT verdict = 'complete' AND released_at IS NULL FROM parse_jobs
             WHERE job_id = tid(101)), 'the clean job keeps its lease for the publication';
    -- An infrastructure failure keeps the upload private and is retried twice.
    ASSERT s_complete(tid(82), tid(102), 'unavailable', 'scanner') = 'quarantined',
        'first failure';
    ASSERT (SELECT attempts = 1 AND due_at > now() FROM outbox
             WHERE topic = 'upload.scan' AND dedupe = uuid_send(tid(82))), 'scan is due again later';
    ASSERT s_lease(tid(82), 1, tid(104)) = 2, 'second attempt';
    ASSERT s_complete(tid(82), tid(104), 'incomplete', 'sandbox') = 'quarantined',
        'second failure';
    ASSERT s_lease(tid(82), 1, tid(105)) = 3, 'third attempt';
    ASSERT s_complete(tid(82), tid(105), 'unavailable', 'scanner') = 'rejected',
        'no attempt left';
    ASSERT (SELECT state = 'rejected' AND reason = 'retries' AND verdict = 'unavailable'
              FROM quarantine_uploads WHERE upload_id = tid(82)), 'rejected for retries';
    ASSERT (SELECT dead_at IS NOT NULL FROM outbox
             WHERE topic = 'upload.scan' AND dedupe = uuid_send(tid(82))), 'dead-lettered';
    -- Unsafe content is rejected at once.
    ASSERT s_lease(tid(83), 1, tid(103)) = 1, 'third upload leased';
    ASSERT s_complete(tid(83), tid(103), 'unsafe', 'unsafe') = 'rejected', 'unsafe';
    ASSERT (SELECT state = 'rejected' AND reason = 'unsafe' AND attempts = 1
              FROM quarantine_uploads WHERE upload_id = tid(83)), 'rejected without retry';
    ASSERT (SELECT count(*) = 0 FROM parse_jobs
             WHERE upload_id IN (tid(82), tid(83)) AND released_at IS NULL), 'slots released';
END
$$;
-- A released job cannot report again.
SELECT storage_test_expect(
    $q$SELECT s_complete(tid(83), tid(103), 'complete', 'none')$q$, 'MK409');

-- 8. Publication: the Standard blob, the quota move, the state, the derivative outbox
--    entry and the audit record in one step.
SELECT test_reservation(71, 51);
SELECT acl_epoch AS e0 FROM workspaces \gset
-- A job that does not hold the lease cannot publish.
SELECT storage_test_expect(
    format($q$SELECT s_publish(tid(81), tid(102), 1::smallint, b32(61), tid(71),
           tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0), 'MK409');
-- A stale authorization publishes nothing.
SELECT storage_test_expect(
    format($q$SELECT s_publish(tid(81), tid(101), 1::smallint, b32(61), tid(71),
           tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0 + 1), 'MK412');
-- An envelope that was not reserved for this item, object and salt is refused.
SELECT storage_test_expect(
    format($q$SELECT s_publish(tid(81), tid(101), 1::smallint, b32(61), tid(79),
           tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0), '23503');
SELECT t_assert((SELECT count(*) = 0 FROM blobs), 'still private');
SELECT t_assert((SELECT state = 'clean' FROM quarantine_uploads WHERE upload_id = tid(81)),
                'a refused publication changes nothing');
-- Drive cannot commit a version of the Standard item before the publication: not with a
-- blob the request role wrote itself ...
SELECT test_reservation(72, 52);
INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt,
                   purpose, object_version, storage_mac, size_bytes, state, item_id,
                   encryption_mode, purpose_code, schema_ver, sealed_digest)
VALUES (tid(1), tid(20), b32(62), tid(72), tid(31), 1, b32(52), 'original', 1, b32(72), 1000,
        'ready', tid(41), 'standard', 1, 1, b32(76));
SELECT storage_test_expect($q$SELECT test_version(201, 1, 1081, 62)$q$, 'MK409');
-- ... and its Drive upload cannot be marked committed without a version.
SELECT storage_test_expect(
    $q$UPDATE uploads SET state = 'committed' WHERE op_id = tid(1081)$q$, 'MK409');
SELECT t_assert(
    s_publish(tid(81), tid(101), 1::smallint, b32(61), tid(71), tid(31), 1, b32(51),
                       b32(71), b32(75), :e0) = 1, 'published');
DO $$
BEGIN
    ASSERT (SELECT state = 'published' AND final_ref = b32(61) FROM quarantine_uploads
             WHERE upload_id = tid(81)), 'upload published';
    ASSERT (SELECT count(*) = 1
                   AND bool_and(encryption_mode = 'standard' AND item_id = tid(41)
                                AND purpose = 'original' AND state = 'ready'
                                AND size_bytes = 1000 AND sealed_digest = b32(75))
              FROM blobs WHERE blob_id = b32(61)), 'the original is a Standard Drive blob';
    -- The stored bytes moved from the Drive reservation to used bytes.
    ASSERT (SELECT reserved = 4000 FROM uploads WHERE op_id = tid(1081)), 'reservation reduced';
    ASSERT (SELECT used_bytes = 1000 FROM workspaces), 'stored bytes are charged';
    ASSERT (SELECT reserved_bytes = (SELECT sum(reserved) FROM uploads WHERE state = 'open')
              FROM workspaces), 'reserved bytes still equal the open reservations';
    ASSERT (SELECT done_at IS NOT NULL FROM outbox
             WHERE topic = 'upload.scan' AND dedupe = uuid_send(tid(81))), 'scan settled';
    ASSERT (SELECT count(*) = 1 FROM outbox
             WHERE topic = 'upload.derive' AND dedupe = uuid_send(tid(81))
               AND payload_cipher = uuid_send(tid(81))), 'derivative entry on the Drive outbox';
    ASSERT (SELECT released_at IS NOT NULL FROM parse_jobs WHERE job_id = tid(101)),
        'job released';
END
$$;
SELECT storage_test_expect(
    format($q$SELECT s_publish(tid(81), tid(101), 1::smallint, b32(61), tid(71),
           tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0), 'MK409');
-- The gate: only the published original, and only at the version it was published for.
SELECT storage_test_expect($q$SELECT test_version(201, 1, 1081, 62)$q$, 'MK409');
SELECT storage_test_expect($q$SELECT test_version(201, 2, 1081, 61)$q$, 'MK409');
SELECT test_version(201, 1, 1081, 61);
UPDATE uploads SET state = 'committed' WHERE op_id = tid(1081);
-- A later version may keep an original that an earlier version of the item carries.
SELECT test_version(202, 2, 1089, 61);
-- A finished upload never changes.
SELECT storage_test_expect(
    $q$SELECT s_reject(tid(81), tid(101), 'changed', 'unsafe')$q$, 'MK409');
SELECT storage_test_expect($q$SELECT quarantine_expire(tid(81))$q$, 'MK409');

-- 9. A publication Drive never commits is taken back.
SELECT test_quarantine(tid(41), 84, 3, 19);
SELECT test_reservation(73, 53);
-- The application cannot do the scanner's steps itself.
SELECT storage_test_expect($q$SELECT quarantine_lease(tid(84), 1, tid(106))$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT quarantine_complete(tid(84), tid(106), 'complete', 'none')$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT quarantine_publish(tid(84), tid(106), 1::smallint, b32(63), tid(73), tid(31), 1,
                                 b32(53), b32(73), b32(77), 1)$q$, '42501');
DO $$
BEGIN
    ASSERT s_lease(tid(84), 1, tid(106)) = 1, 'leased';
    ASSERT s_complete(tid(84), tid(106), 'complete', 'none') = 'clean', 'clean';
    ASSERT s_publish(tid(84), tid(106), 1::smallint, b32(63), tid(73), tid(31), 1,
                              b32(53), b32(73), b32(77),
                              (SELECT acl_epoch FROM workspaces)) = 3, 'published as version 3';
    ASSERT quarantine_head(tid(1), tid(20), tid(41)) = 3, 'the publication holds the version';
    ASSERT (SELECT count(*) = 0 FROM quarantine_withdraw_orphans(10)),
        'nothing to withdraw while Drive may still commit';
END
$$;
-- A gateway row that names the published but uncommitted original, written past the
-- gate as a row from before it would be, must not survive the withdrawal.
RESET ROLE;
ALTER TABLE drive_blob_authorizations DISABLE TRIGGER drive_blob_authorizations_gate;
INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                       object_version, blob_id, storage_mac, total_bytes)
VALUES (tid(1), tid(20), tid(41), 'eu', 'v3', b32(63), b32(73), 1000);
ALTER TABLE drive_blob_authorizations ENABLE TRIGGER drive_blob_authorizations_gate;
INSERT INTO drive_access_grants (tenant_id, workspace_id, doc_id, subject_id, actor_id, role)
VALUES (tid(1), tid(20), tid(41), 'owner:withdraw', tid(11), 'owner');
-- The restricted functions' owner locks the access rows (in the gateway's lock order)
-- under the bound scope, and can write nothing to them.
SET LOCAL ROLE maktab_intake_definer;
SELECT t_assert((SELECT count(*) = 1 FROM (
                    SELECT 1 FROM drive_access_grants
                     WHERE tenant_id = tid(1) AND workspace_id = tid(20) AND doc_id = tid(41)
                       FOR UPDATE) l),
                'the definer locks the access rows of its scope');
SELECT storage_test_expect(
    $q$UPDATE drive_access_grants SET updated_at = now() WHERE doc_id = tid(41)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE drive_access_grants SET revoked = true WHERE doc_id = tid(41)$q$, '42501');
RESET ROLE;
SET LOCAL ROLE maktab_drive_app;
-- Drive reaped the upload without committing a version.
UPDATE uploads SET state = 'expired' WHERE op_id = tid(1084);
DO $$
BEGIN
    ASSERT (SELECT array_agg(o) = ARRAY[b32(63)] FROM quarantine_withdraw_orphans(10) AS o),
        'the orphaned original is handed to blob collection';
    ASSERT (SELECT state = 'withdrawn' FROM quarantine_uploads WHERE upload_id = tid(84)),
        'withdrawn';
    ASSERT (SELECT state = 'deleting' FROM blobs WHERE blob_id = b32(63)), 'blob marked';
    ASSERT (SELECT state = 'ready' FROM blobs WHERE blob_id = b32(61)), 'committed blob kept';
    ASSERT quarantine_head(tid(1), tid(20), tid(41)) = 2, 'the version is free again';
    ASSERT (SELECT count(*) = 0 FROM quarantine_withdraw_orphans(10)), 'only once';
END
$$;
RESET ROLE;
SELECT t_assert((SELECT count(*) = 0 FROM drive_access_grants WHERE doc_id = tid(41)),
                'the withdrawal, run as the request role, took the access rows with it');
SET LOCAL ROLE maktab_drive_app;
-- A withdrawn original admits no version.
SELECT storage_test_expect($q$SELECT test_version(203, 3, 1084, 63)$q$, 'MK409');
RESET ROLE;
SELECT t_assert((SELECT count(*) = 0 FROM drive_blob_authorizations WHERE doc_id = tid(41)),
                'the withdrawal took the gateway row of the withdrawn bytes away');
-- The gateway gate: a Standard item is served only from the original of a committed
-- version whose blob is ready. Whoever writes the row, the gateway's upload finalize
-- included, cannot point it at anything else.
INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                       object_version, blob_id, storage_mac, total_bytes)
VALUES (tid(1), tid(20), tid(41), 'eu', 'v1', b32(61), b32(71), 1000);
-- A ready blob that no version carries: written past quarantine.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations SET blob_id = b32(62) WHERE doc_id = tid(41)$q$,
    'MK409');
-- The withdrawn original.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations SET blob_id = b32(63) WHERE doc_id = tid(41)$q$,
    'MK409');
-- Bytes Drive never saw.
SELECT storage_test_expect(
    $q$INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                              object_version, blob_id, storage_mac,
                                              total_bytes)
       VALUES (tid(1), tid(20), tid(41), 'eu', 'v9', b32(99), b32(99), 1)
       ON CONFLICT (tenant_id, workspace_id, doc_id)
       DO UPDATE SET blob_id = EXCLUDED.blob_id$q$, 'MK409');
SELECT t_assert((SELECT blob_id = b32(61) FROM drive_blob_authorizations
                  WHERE doc_id = tid(41)), 'the committed original is still the one served');
-- The storage_mac is the R2 address: a committed blob id cannot carry other bytes' mac.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations SET storage_mac = b32(99) WHERE doc_id = tid(41)$q$,
    'MK409');
-- The viewer tile: absent, or a `tile` blob that the scanner registered as rendered from
-- the very original the row serves, still ready, under its own storage_mac. Fixtures:
--   b32(140) mac b32(141): a ready tile of item 41, registered from original b32(61);
--   b32(142) mac b32(143): a ready projection of item 41 that nobody scanned, carried
--                          by version 204 next to the published original b32(61);
--   b32(144) mac b32(145): a ready tile of item 41 whose registration names item 43;
--   b32(146) mac b32(147): a ready tile of item 41 registered from b32(62), which no
--                          version carries.
SELECT test_slot_reservation(140, 140, 7::smallint);
SELECT test_slot_reservation(148, 148, 7::smallint);
SELECT test_blob(142, 142, 142, 'projection', 143);
SELECT test_blob(144, 144, 144, 'tile', 145);
SELECT test_blob(146, 146, 146, 'tile', 147);
SELECT test_drive_upload(tid(41), 1090);
INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id,
                      frontier, kind, original, snapshot, manifest, projection)
VALUES (tid(1), tid(20), tid(41), tid(204), 3, tid(11), tid(1090), '\x00', 'import',
        b32(61), b32(61), b32(61), b32(142));
-- The request role never makes a tile: not as a blob of its own, not as a registration,
-- not through the scanner's functions.
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
SELECT test_slot_reservation(149, 149, 7::smallint);
SELECT storage_test_expect(
    $q$INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt,
                          purpose, object_version, storage_mac, size_bytes, state, item_id,
                          encryption_mode, purpose_code, schema_ver, sealed_digest)
       VALUES (tid(1), tid(20), b32(149), tid(149), tid(31), 1, b32(149), 'tile', 1, b32(150),
               512, 'ready', tid(41), 'standard', 7, 1, b32(250))$q$, '42501');
SELECT storage_test_expect($q$INSERT INTO drive_tile_derivatives (tenant_id, workspace_id,
                                         item_id, original, tile)
                              VALUES (tid(1), tid(20), tid(41), b32(61), b32(142))$q$,
                           '42501');
SELECT storage_test_expect($q$SELECT quarantine_lease_derive(tid(81), tid(301))$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT quarantine_register_tile(tid(81), tid(301), 1::smallint, b32(140), tid(140),
                                       tid(31), 1, b32(140), b32(141), 512, b32(241))$q$,
    '42501');
RESET ROLE;
-- The scanner registers only while it holds the live lease of the derive task of the
-- published upload whose original it rendered (upload 81 published b32(61)).
SELECT storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$, 'MK409');
SELECT s_lease_derive(tid(81), tid(301));
SELECT storage_test_expect($q$SELECT s_lease_derive(tid(81), tid(302))$q$, 'MK409');
SELECT storage_test_expect($q$SELECT s_register_tile(tid(81), tid(302), 140, 141)$q$, 'MK409');
-- Upload 84 was withdrawn: its derive task can be leased but renders nothing.
SELECT s_lease_derive(tid(84), tid(303));
SELECT storage_test_expect($q$SELECT s_register_tile(tid(84), tid(303), 140, 141)$q$, 'MK409');
DO $$
BEGIN
    -- A lapsed lease registers nothing.
    BEGIN
        UPDATE outbox SET lease_until = clock_timestamp() - interval '1 second'
         WHERE topic = 'upload.derive' AND dedupe = uuid_send(tid(81));
        PERFORM storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$,
                                    'MK409');
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    -- Nor does a task given up as dead ...
    BEGIN
        UPDATE outbox SET dead_at = clock_timestamp()
         WHERE topic = 'upload.derive' AND dedupe = uuid_send(tid(81));
        PERFORM storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$,
                                    'MK409');
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    -- ... nor one that is finished but still carries the lease ...
    BEGIN
        UPDATE outbox SET done_at = clock_timestamp()
         WHERE topic = 'upload.derive' AND dedupe = uuid_send(tid(81));
        PERFORM storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$,
                                    'MK409');
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    -- ... nor a lease of the upload's scan entry instead of its derive task ...
    BEGIN
        UPDATE outbox SET lease_id = tid(309)
         WHERE topic = 'upload.derive' AND dedupe = uuid_send(tid(81));
        UPDATE outbox SET lease_id = tid(301),
                          lease_until = clock_timestamp() + interval '1 minute',
                          done_at = NULL, dead_at = NULL
         WHERE topic = 'upload.scan' AND dedupe = uuid_send(tid(81));
        PERFORM storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$,
                                    'MK409');
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    -- ... nor an upload that is no longer published, though its original is still ready
    -- (another version may carry it) ...
    BEGIN
        ALTER TABLE quarantine_uploads DISABLE TRIGGER quarantine_uploads_guard;
        UPDATE quarantine_uploads SET state = 'withdrawn' WHERE upload_id = tid(81);
        PERFORM storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$,
                                    'MK409');
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    -- ... nor a lease of an original that is no longer ready.
    BEGIN
        UPDATE blobs SET state = 'deleting' WHERE blob_id = b32(61);
        PERFORM storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$,
                                    'MK409');
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
END
$$;
SELECT s_register_tile(tid(81), tid(301), 140, 141);
SELECT t_assert((SELECT purpose = 'tile' AND purpose_code = 7 AND state = 'ready'
                        AND encryption_mode = 'standard' AND item_id = tid(41)
                        AND storage_mac = b32(141)
                   FROM blobs WHERE blob_id = b32(140))
                AND (SELECT count(*) = 1 FROM drive_tile_derivatives
                      WHERE tile = b32(140) AND original = b32(61) AND item_id = tid(41)),
                'the tile blob and its registration are written together');
-- A tile is stored once.
SELECT storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 140, 141)$q$, '23505');
-- Only the lease holder finishes the task, and a finished task registers nothing more.
SELECT storage_test_expect($q$SELECT s_finish_derive(tid(81), tid(302))$q$, 'MK409');
SELECT s_finish_derive(tid(81), tid(301));
SELECT storage_test_expect($q$SELECT s_register_tile(tid(81), tid(301), 148, 149)$q$, 'MK409');
SELECT storage_test_expect($q$SELECT s_finish_derive(tid(81), tid(301))$q$, 'MK409');
-- The gate's own conditions, each with a registration the function would refuse.
INSERT INTO drive_tile_derivatives (tenant_id, workspace_id, item_id, original, tile)
VALUES (tid(1), tid(20), tid(43), b32(61), b32(144)),
       (tid(1), tid(20), tid(41), b32(62), b32(146));
UPDATE drive_blob_authorizations
   SET watermarked_tile_blob_id = b32(140), watermarked_tile_storage_mac = b32(141),
       watermarked_tile_bytes = 512
 WHERE doc_id = tid(41);
-- The P1 case: an unscanned projection of a committed version is not a tile.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations
          SET watermarked_tile_blob_id = b32(142), watermarked_tile_storage_mac = b32(143)
        WHERE doc_id = tid(41)$q$, 'MK409');
-- A tile registered for another item.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations
          SET watermarked_tile_blob_id = b32(144), watermarked_tile_storage_mac = b32(145)
        WHERE doc_id = tid(41)$q$, 'MK409');
-- A tile rendered from another original.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations
          SET watermarked_tile_blob_id = b32(146), watermarked_tile_storage_mac = b32(147)
        WHERE doc_id = tid(41)$q$, 'MK409');
-- Unregistered bytes under the address of the registered tile.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations SET watermarked_tile_blob_id = b32(62)
        WHERE doc_id = tid(41)$q$, 'MK409');
-- The registered tile under another object's address.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations SET watermarked_tile_storage_mac = b32(99)
        WHERE doc_id = tid(41)$q$, 'MK409');
-- An address with no tile blob behind it.
SELECT storage_test_expect(
    $q$UPDATE drive_blob_authorizations
          SET watermarked_tile_blob_id = NULL, watermarked_tile_storage_mac = b32(141)
        WHERE doc_id = tid(41)$q$, 'MK409');
-- Bytes Drive never saw, through an upsert.
SELECT storage_test_expect(
    $q$INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                              object_version, blob_id, storage_mac,
                                              total_bytes, watermarked_tile_blob_id,
                                              watermarked_tile_storage_mac,
                                              watermarked_tile_bytes)
       VALUES (tid(1), tid(20), tid(41), 'eu', 'v1', b32(61), b32(71), 1000, b32(99),
               b32(99), 512)
       ON CONFLICT (tenant_id, workspace_id, doc_id)
       DO UPDATE SET watermarked_tile_blob_id = EXCLUDED.watermarked_tile_blob_id,
                     watermarked_tile_storage_mac = EXCLUDED.watermarked_tile_storage_mac$q$,
    'MK409');
SELECT t_assert((SELECT watermarked_tile_blob_id = b32(140)
                        AND watermarked_tile_storage_mac = b32(141)
                   FROM drive_blob_authorizations WHERE doc_id = tid(41)),
                'the registered tile is still the one served');
-- A blob that is no longer ready is never served, as the document or as the tile. Each
-- case runs in a subtransaction that is rolled back.
DO $$
BEGIN
    BEGIN
        UPDATE blobs SET state = 'deleting' WHERE blob_id = b32(140);
        ASSERT NOT drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71),
                                       b32(140), b32(141)), 'a tile that left ready';
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    BEGIN
        UPDATE blobs SET state = 'deleting' WHERE blob_id = b32(61);
        ASSERT NOT drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71),
                                       NULL, NULL), 'an original that left ready';
        RAISE EXCEPTION 'undo' USING ERRCODE = 'MKT01';
    EXCEPTION WHEN SQLSTATE 'MKT01' THEN NULL;
    END;
    ASSERT drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71),
                               b32(140), b32(141)), 'both ready again';
END
$$;
-- A row written before the gate (or with it off) that names an unscanned tile is not
-- servable, and invalidation takes it away with its access rows.
INSERT INTO drive_access_grants (tenant_id, workspace_id, doc_id, subject_id, actor_id, role)
VALUES (tid(1), tid(20), tid(41), 'owner:test', tid(11), 'owner');
ALTER TABLE drive_blob_authorizations DISABLE TRIGGER drive_blob_authorizations_gate;
UPDATE drive_blob_authorizations
   SET watermarked_tile_blob_id = b32(142), watermarked_tile_storage_mac = b32(143)
 WHERE doc_id = tid(41);
ALTER TABLE drive_blob_authorizations ENABLE TRIGGER drive_blob_authorizations_gate;
SELECT t_assert(NOT (SELECT drive_blob_servable(tenant_id, workspace_id, doc_id, blob_id,
                                                storage_mac, watermarked_tile_blob_id,
                                                watermarked_tile_storage_mac)
                       FROM drive_blob_authorizations WHERE doc_id = tid(41)),
                'an unscanned tile makes the row unservable');
SELECT quarantine_invalidate_gateway(tid(1), tid(20), tid(41));
SELECT t_assert((SELECT count(*) = 0 FROM drive_blob_authorizations WHERE doc_id = tid(41))
                AND (SELECT count(*) = 0 FROM drive_access_grants WHERE doc_id = tid(41)),
                'invalidation removed the row that names an unscanned tile, and its grants');
INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                       object_version, blob_id, storage_mac, total_bytes)
VALUES (tid(1), tid(20), tid(41), 'eu', 'v1', b32(61), b32(71), 1000);
-- A Vault item's ciphertext never passes the scanner: the client sealed it.
INSERT INTO drive_blob_authorizations (tenant_id, workspace_id, doc_id, home_region,
                                       object_version, blob_id, storage_mac, total_bytes)
VALUES (tid(1), tid(20), tid(42), 'eu', 'v1', b32(98), b32(98), 10);
SELECT t_assert(drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71), NULL, NULL)
                AND drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71),
                                        b32(140), b32(141))
                AND NOT drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71),
                                            b32(142), b32(143))
                AND NOT drive_blob_servable(tid(1), tid(20), tid(41), b32(62), b32(72),
                                            NULL, NULL)
                AND NOT drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(72),
                                            NULL, NULL)
                AND NOT drive_blob_servable(tid(1), tid(20), tid(41), b32(61), b32(71),
                                            NULL, b32(71))
                AND drive_blob_servable(tid(1), tid(20), tid(42), b32(98), b32(98),
                                        NULL, NULL)
                -- Another Standard item that holds no version of this original.
                AND NOT drive_blob_servable(tid(1), tid(20), tid(43), b32(61), b32(71),
                                            NULL, NULL)
                AND NOT drive_blob_servable(tid(1), tid(20), tid(49), b32(61), b32(71),
                                            NULL, NULL),
                'servable: committed Standard originals with registered tiles, and Vault items');
DELETE FROM drive_blob_authorizations;
-- Version 204 existed only for the unscanned projection; the sections below expect the
-- item's head at version 2.
DELETE FROM versions WHERE version_id = tid(204);
DELETE FROM uploads WHERE op_id = tid(1090);
SET LOCAL ROLE maktab_drive_app;

-- 10. Expiry and stranded leases run on the database clock.
SELECT test_quarantine(tid(41), 85, 3, 22);
SELECT test_quarantine(tid(41), 86, 3, 25);
SELECT storage_test_expect($q$SELECT quarantine_expire(tid(85))$q$, 'MK409');
SELECT t_assert(s_lease(tid(86), 1, tid(110)) = 1, 'leased');
RESET ROLE;
UPDATE quarantine_uploads SET expires_at = clock_timestamp() - interval '1 second'
 WHERE upload_id = tid(85);
UPDATE parse_jobs SET lease_until = clock_timestamp() - interval '1 second'
 WHERE job_id = tid(110);
UPDATE workspaces SET legal_hold = true WHERE tenant_id = tid(1) AND workspace_id = tid(20);
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
-- Nothing expires under legal hold.
SELECT storage_test_expect($q$SELECT quarantine_expire(tid(85))$q$, 'MK409');
RESET ROLE;
UPDATE workspaces SET legal_hold = false WHERE tenant_id = tid(1) AND workspace_id = tid(20);
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
SELECT quarantine_expire(tid(85));
DO $$
BEGIN
    ASSERT (SELECT state = 'expired' FROM quarantine_uploads WHERE upload_id = tid(85)),
        'expired';
    -- A stranded lease expires on its own and the upload can be leased again.
    ASSERT s_lease(tid(86), 1, tid(111)) = 2, 'taken over after expiry';
    ASSERT (SELECT count(*) = 1 FROM parse_jobs
             WHERE upload_id = tid(86) AND released_at IS NULL), 'one live lease';
END
$$;
-- The stale job cannot change the upload any more.
SELECT storage_test_expect(
    $q$SELECT s_complete(tid(86), tid(110), 'complete', 'none')$q$, 'MK409');
SELECT storage_test_expect(
    $q$SELECT s_reject(tid(86), tid(110), 'changed', 'unsafe')$q$, 'MK409');
SELECT s_reject(tid(86), tid(111), 'digest', 'unsafe');
SELECT t_assert((SELECT state = 'rejected' AND reason = 'digest' AND verdict = 'unsafe'
                   FROM quarantine_uploads WHERE upload_id = tid(86)), 'rejected by its job');

-- 11. At most 32 unfinished uploads per tenant.
DO $$
DECLARE
    i integer := 0;
BEGIN
    WHILE (SELECT count(*) FROM quarantine_uploads
            WHERE state NOT IN ('published', 'rejected', 'expired', 'withdrawn')) < 32 LOOP
        i := i + 1;
        PERFORM test_drive_upload(tid(41), 1200 + i);
        PERFORM test_reserve(tid(41), 200 + i, 100 + i, 3);
    END LOOP;
    ASSERT i = 32, 'every earlier upload is finished';
END
$$;
SELECT test_drive_upload(tid(41), 1240);
SELECT storage_test_expect($q$SELECT test_reserve(tid(41), 240, 140, 3)$q$, 'MK429');

-- 12. Audit: the application appends through the function and nothing else. The region
--     is the bound one and the time is the database clock.
DO $$
DECLARE
    a record;
    b record;
    -- The request role cannot read the clock helper itself; compare with its own clock.
    v_before bigint := floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint;
BEGIN
    SELECT * INTO a FROM audit_append(tid(1), tid(11), 'access', tid(41), 'success', 1, tid(93));
    ASSERT a.o_is_new AND a.o_seq >= 2, 'appended after the upload events';
    ASSERT a.o_time_ms BETWEEN v_before
               AND ceil(extract(epoch FROM clock_timestamp()) * 1000)::bigint,
        'stamped by the database';
    -- A retry of the same logical event appends nothing and returns the original.
    SELECT * INTO b FROM audit_append(tid(1), tid(11), 'access', tid(41), 'failed', 1, tid(93));
    ASSERT NOT b.o_is_new AND b.o_seq = a.o_seq AND b.o_entry_hash = a.o_entry_hash
           AND b.o_time_ms = a.o_time_ms, 'deduplicated';
    SELECT * INTO b
      FROM audit_append(tid(1), tid(11), 'access_denied', tid(41), 'denied', 1, tid(93));
    ASSERT b.o_is_new AND b.o_seq = a.o_seq + 1 AND b.o_prev_hash = a.o_entry_hash,
        'a denial is its own event, linked to its predecessor';
    -- The pre-auth partition is separate from every tenant chain.
    SELECT * INTO b
      FROM audit_append('00000000-0000-0000-0000-000000000000',
                        '00000000-0000-0000-0000-000000000000', 'login_denied',
                        '00000000-0000-0000-0000-000000000000', 'denied', 1, tid(94));
    ASSERT b.o_seq = 1, 'pre-auth partition';
END
$$;
SELECT storage_test_expect(
    $q$SELECT audit_append(tid(2), tid(12), 'access', tid(41), 'success', 1, tid(95))$q$,
    'MK401');
SELECT storage_test_expect(
    $q$SELECT audit_append(tid(1), tid(11), 'access', tid(41), 'maybe', 1, tid(96))$q$,
    'MK409');
-- The chain of another region cannot be named: there is no region parameter, and an
-- unbound or unknown region appends nothing.
SELECT pg_catalog.set_config('maktab.region', 'mars', true);
SELECT storage_test_expect(
    $q$SELECT audit_append(tid(1), tid(11), 'access', tid(41), 'success', 1, tid(97))$q$,
    'MK401');
SELECT storage_test_scope(tid(1), tid(11));
SELECT storage_test_expect($q$SELECT count(*) FROM audit_entries$q$, '42501');
SELECT storage_test_expect($q$SELECT count(*) FROM audit_head$q$, '42501');
SELECT storage_test_expect(
    $q$INSERT INTO audit_head (region, tenant_id, seq, hash)
       VALUES ('me-ksa', tid(1), 0, b32(0))$q$, '42501');
SELECT storage_test_expect($q$DELETE FROM audit_entries$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT audit_append_as('eu', tid(1), tid(11), 'access', tid(41), 'success', 1,
                              tid(98))$q$, '42501');

-- 13. Rate buckets on the database clock: full at first, reserved share, atomic refusal,
--     bounded refill and bounded size.
DO $$
DECLARE
    v_wait bigint;
BEGIN
    -- Five failures a minute: the sixth has to wait for a token (12 seconds each).
    FOR i IN 1..5 LOOP
        ASSERT quota_charge('challenge_failure_subject', b32(1), 1, 5, 0) = 0, 'inside the limit';
    END LOOP;
    v_wait := quota_charge('challenge_failure_subject', b32(1), 1, 5, 0);
    ASSERT v_wait BETWEEN 1 AND 12000, 'throttled until one token refills';
    -- Returned tokens can be spent again, and a bucket never holds more than its capacity.
    PERFORM quota_refund('challenge_failure_subject', b32(1), 1, 5);
    ASSERT quota_charge('challenge_failure_subject', b32(1), 1, 5, 0) = 0, 'refunded token';
    PERFORM quota_refund('challenge_failure_subject', b32(4), 100, 5);
    ASSERT quota_charge('challenge_failure_subject', b32(4), 6, 5, 0) = 60000, 'never fits';
    -- The last 30 tokens of an API bucket are reserved for logout and revocation.
    ASSERT quota_charge('api_actor', b32(1), 270, 300, 30) = 0, 'ordinary calls';
    ASSERT quota_charge('api_actor', b32(1), 2, 300, 30) > 0, 'reserve protected';
    ASSERT quota_charge('api_actor', b32(1), 2, 300, 0) = 0, 'reserved share';
    -- Another subject has its own bucket.
    ASSERT quota_charge('api_actor', b32(2), 270, 300, 30) = 0, 'separate bucket';
    ASSERT quota_charge('upload_bytes_tenant', b32(3), 536870912, 536870912, 0) = 0,
        'a whole minute of upload bytes';
END
$$;
SELECT storage_test_expect($q$SELECT quota_charge('api_actor', b32(1), -1, 300, 30)$q$, 'MK409');
SELECT storage_test_expect(
    $q$SELECT quota_charge('api_actor', b32(1), 1, 9223372036854775807, 0)$q$, 'MK409');
SELECT storage_test_expect($q$SELECT count(*) FROM rate_buckets$q$, '42501');
RESET ROLE;
-- A bucket that sat idle for decades, and forty more that nobody used for a minute.
UPDATE rate_buckets SET updated_ms = 0, level = 0
 WHERE dimension = 'upload_bytes_tenant' AND subject = b32(3);
INSERT INTO rate_buckets (dimension, subject, level, updated_ms)
SELECT 'api_tenant', b32(100 + i), 0, 1000 FROM generate_series(1, 40) AS i;
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
DO $$
BEGIN
    -- The refill is capped at one minute, so the long gap cannot overflow and the bucket
    -- is simply full again.
    ASSERT quota_charge('upload_bytes_tenant', b32(3), 536870912, 536870912, 0) = 0,
        'full again after a long idle period';
    ASSERT quota_charge('upload_bytes_tenant', b32(3), 536870912, 536870912, 0) > 0,
        'and empty after it was spent';
    PERFORM quota_charge('api_actor', b32(2), 1, 300, 30);
    PERFORM quota_charge('api_actor', b32(2), 1, 300, 30);
END
$$;
RESET ROLE;
SELECT t_assert((SELECT count(*) = 0 FROM rate_buckets WHERE dimension = 'api_tenant'),
                'idle buckets are swept by later charges');
SELECT t_assert((SELECT count(*) = 1 FROM rate_buckets
                  WHERE dimension = 'api_actor' AND subject = b32(1)),
                'a bucket in use is kept');

-- 14. Another workspace of the same tenant and another tenant see none of it.
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_bind(tid(1), tid(21), tid(11));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM workspaces) = 1, 'workspace 21 is bound';
    ASSERT (SELECT count(*) FROM quarantine_uploads) = 0, 'uploads of another workspace';
    ASSERT (SELECT count(*) FROM parse_jobs) = 0, 'jobs of another workspace';
    ASSERT (SELECT count(*) FROM upload_keys) = 0, 'keys of another workspace';
    -- The limits are per tenant: its unfinished uploads count in every workspace.
    ASSERT quarantine_active_jobs() = 0, 'no live job in the tenant';
END
$$;
SELECT storage_test_expect($q$SELECT s_lease(tid(201), 1, tid(109))$q$, 'MK404');
SELECT storage_test_scope(tid(2), tid(12));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM quarantine_uploads) = 0, 'foreign uploads';
    ASSERT (SELECT count(*) FROM parse_jobs) = 0, 'foreign jobs';
    ASSERT (SELECT count(*) FROM upload_keys) = 0, 'foreign keys';
    ASSERT (SELECT count(*) FROM outbox) = 0, 'foreign outbox';
END
$$;
SELECT storage_test_expect($q$SELECT s_lease(tid(201), 1, tid(109))$q$, 'MK404');
-- The worker role reads the bound workspace and can change nothing.
RESET ROLE;
SET LOCAL ROLE maktab_worker;
SELECT storage_test_scope(tid(1), tid(11));
SELECT t_assert((SELECT count(*) > 0 FROM quarantine_uploads), 'the worker reads its workspace');
SELECT storage_test_expect(
    $q$SELECT quarantine_complete(tid(201), tid(109), 'complete', 'none')$q$, '42501');
RESET ROLE;

-- 15. The stored chain is contiguous, linked and hashed, and it cannot be rewritten.
DO $$
DECLARE
    v_count bigint := (SELECT count(*) FROM audit_entries WHERE tenant_id = tid(1));
BEGIN
    ASSERT (SELECT array_agg(seq ORDER BY seq) FROM audit_entries WHERE tenant_id = tid(1))
           = (SELECT array_agg(g) FROM generate_series(1, v_count) AS g), 'gap-free sequence';
    ASSERT (SELECT bool_and(entry_hash = sha256(event_cbor)
                            AND event_cbor = audit_record_cbor(region, tenant_id, seq, prev_hash,
                                                               time_ms, actor_id, event_code,
                                                               target_id, outcome, policy_ver,
                                                               op_id))
              FROM audit_entries), 'every record hashes to its stored hash and columns';
    ASSERT (SELECT bool_and(e.prev_hash = coalesce(p.entry_hash, decode(repeat('00', 32), 'hex')))
              FROM audit_entries e
              LEFT JOIN audit_entries p
                ON p.region = e.region AND p.tenant_id = e.tenant_id AND p.seq = e.seq - 1),
        'every record links to its predecessor';
    ASSERT (SELECT h.seq = v_count AND h.hash = e.entry_hash
              FROM audit_head h
              JOIN audit_entries e
                ON e.region = h.region AND e.tenant_id = h.tenant_id AND e.seq = h.seq
             WHERE h.tenant_id = tid(1)), 'head matches the last record';
    ASSERT (SELECT bool_and(a.time_ms <= b.time_ms)
              FROM audit_entries a
              JOIN audit_entries b
                ON b.region = a.region AND b.tenant_id = a.tenant_id AND b.seq = a.seq + 1),
        'records are stamped in the order they were appended';
    -- Every outcome of an upload was recorded, with the upload as its target.
    ASSERT (SELECT count(*) = 2 FROM audit_entries
             WHERE tenant_id = tid(1) AND event_code = 'upload_published' AND outcome = 'success'
               AND target_id IN (tid(81), tid(84))), 'publications';
    ASSERT (SELECT count(*) = 3 FROM audit_entries
             WHERE tenant_id = tid(1) AND event_code = 'upload_rejected'
               AND target_id IN (tid(82), tid(83), tid(86))), 'rejections';
    ASSERT (SELECT count(*) = 2 FROM audit_entries
             WHERE tenant_id = tid(1) AND event_code = 'upload_expired'
               AND target_id IN (tid(84), tid(85))), 'expiry and withdrawal';
END
$$;
SELECT storage_test_expect(
    $q$UPDATE audit_entries SET event_code = 'login' WHERE tenant_id = tid(1) AND seq = 2$q$,
    'MK409');
SELECT storage_test_expect(
    $q$DELETE FROM audit_entries WHERE tenant_id = tid(1) AND seq = 2$q$, 'MK409');
SELECT storage_test_expect($q$TRUNCATE audit_checkpoints$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_head SET seq = seq + 2 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_head SET seq = seq - 1 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect($q$DELETE FROM audit_head WHERE tenant_id = tid(1)$q$, 'MK409');

-- 16. Signing keys are facts: the only change is the end of validity, set once.
SELECT storage_now_ms() AS t0 \gset
INSERT INTO audit_signing_keys (region, kid, public_key, valid_from_ms, valid_until_ms)
VALUES ('me-ksa', 'local/first', b32(1), 0, :t0 - 60000),
       ('me-ksa', 'local/second', b32(2), :t0 - 60000, NULL),
       ('me-ksa', 'local/third', b32(3), :t0 - 60000, NULL);
SELECT storage_test_expect(
    $q$UPDATE audit_signing_keys SET public_key = b32(9) WHERE kid = 'local/second'$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_signing_keys SET valid_from_ms = 1 WHERE kid = 'local/second'$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_signing_keys SET valid_until_ms = NULL WHERE kid = 'local/first'$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_signing_keys SET valid_until_ms = 5 WHERE kid = 'local/first'$q$, 'MK409');
SELECT storage_test_expect(
    $q$DELETE FROM audit_signing_keys WHERE kid = 'local/third'$q$, 'MK409');
UPDATE audit_signing_keys SET valid_until_ms = :t0 - 1000 WHERE kid = 'local/third';
SELECT storage_test_expect(
    format($q$UPDATE audit_signing_keys SET valid_until_ms = %s WHERE kid = 'local/third'$q$,
           :t0), 'MK409');

-- 17. Checkpoints belong to the bound region, match the chain and name a key valid at
--     that time.
SET LOCAL ROLE maktab_audit_signer;
SELECT storage_test_scope(tid(1), NULL);
SELECT seq AS s1, encode(hash, 'hex') AS h1 FROM audit_head WHERE tenant_id = tid(1) \gset
SELECT storage_test_expect(
    format($q$SELECT audit_record_checkpoint(tid(1), %s, b32(9), %s, 'local/second',
           decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1')$q$, :s1, :t0), 'MK409');
SELECT storage_test_expect(
    format($q$SELECT audit_record_checkpoint(tid(1), %s, decode(%L, 'hex'), %s, 'local/second',
           decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1')$q$,
           :s1 + 50, :'h1', :t0), 'MK409');
-- The first key is no longer valid at this time: a stale signer is refused.
SELECT storage_test_expect(
    format($q$SELECT audit_record_checkpoint(tid(1), %s, decode(%L, 'hex'), %s, 'local/first',
           decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1')$q$,
           :s1, :'h1', :t0), 'MK409');
-- A checkpoint cannot be dated ahead of the database clock.
SELECT storage_test_expect(
    format($q$SELECT audit_record_checkpoint(tid(1), %s, decode(%L, 'hex'), %s, 'local/second',
           decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1')$q$,
           :s1, :'h1', :t0 + 3600000), 'MK409');
-- A foreign archive location is refused.
SELECT storage_test_expect(
    format($q$SELECT audit_record_checkpoint(tid(1), %s, decode(%L, 'hex'), %s, 'local/second',
           decode(repeat('ab', 64), 'hex'), 's3://elsewhere/audit')$q$,
           :s1, :'h1', :t0), '23514');
-- In another region there is no such chain.
SELECT pg_catalog.set_config('maktab.region', 'eu', true);
SELECT storage_test_expect(
    format($q$SELECT audit_record_checkpoint(tid(1), %s, decode(%L, 'hex'), %s, 'local/second',
           decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1')$q$,
           :s1, :'h1', :t0), 'MK409');
SELECT t_assert((SELECT count(*) = 0 FROM audit_entries), 'no chain of another region');
SELECT storage_test_scope(tid(1), NULL);
SELECT audit_record_checkpoint(tid(1), :s1, decode(:'h1', 'hex'), :t0, 'local/second',
                               decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1');
-- The signer reads every chain of its region and writes only through the function.
SELECT t_assert((SELECT count(DISTINCT tenant_id) = 2 FROM audit_head),
                'the signer sees the tenant chain and the pre-auth partition');
SELECT storage_test_expect(
    $q$INSERT INTO audit_checkpoints (region, tenant_id, seq, hash, at_ms, kid, signature,
                                      archive_ref)
       VALUES ('me-ksa', tid(1), 0, b32(0), 1, 'local/second', decode(repeat('ab', 64), 'hex'),
               'worm://me-ksa/x')$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT audit_append(tid(1), tid(11), 'access', tid(41), 'success', 1, tid(99))$q$,
    '42501');
RESET ROLE;
SELECT storage_test_expect(
    $q$UPDATE audit_checkpoints SET seq = 2 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$DELETE FROM audit_checkpoints WHERE tenant_id = tid(1)$q$, 'MK409');
-- Staleness is answered for the bound tenant only.
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(1), tid(11));
SELECT t_assert(NOT audit_is_stale(), 'a fresh checkpoint');
SELECT storage_test_scope(tid(2), tid(12));
SELECT t_assert(NOT audit_is_stale(), 'an empty chain has nothing to anchor');
RESET ROLE;
-- A chain whose newest checkpoint is older than two minutes is stale.
INSERT INTO audit_head (region, tenant_id, seq, hash)
VALUES ('me-ksa', tid(2), 0, decode(repeat('00', 32), 'hex'));
INSERT INTO audit_checkpoints (region, tenant_id, seq, hash, at_ms, kid, signature, archive_ref)
VALUES ('me-ksa', tid(2), 0, decode(repeat('00', 32), 'hex'), :t0 - 60000, 'local/second',
        decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t2/0');
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(2), tid(12));
SELECT t_assert(NOT audit_is_stale(), 'inside two minutes');
RESET ROLE;
INSERT INTO audit_head (region, tenant_id, seq, hash)
VALUES ('eu', tid(2), 0, decode(repeat('00', 32), 'hex'));
INSERT INTO audit_signing_keys (region, kid, public_key, valid_from_ms, valid_until_ms)
VALUES ('eu', 'local/eu', b32(4), 0, NULL);
INSERT INTO audit_checkpoints (region, tenant_id, seq, hash, at_ms, kid, signature, archive_ref)
VALUES ('eu', tid(2), 0, decode(repeat('00', 32), 'hex'), :t0 - 300000, 'local/eu',
        decode(repeat('ab', 64), 'hex'), 'worm://eu/audit/t2/0');
SET LOCAL ROLE maktab_drive_app;
SELECT storage_test_scope(tid(2), tid(12));
SELECT pg_catalog.set_config('maktab.region', 'eu', true);
SELECT t_assert(audit_is_stale(), 'stale checkpoint');
RESET ROLE;

-- 18. The R2 gateway's own trail and Drive sharing's records are folded into the same
--     chain, in every region, by exact code.
SELECT t_gateway_event(1, 'eu', 'drive.blob_revoke', repeat('0', 64)) AS g1 \gset
SELECT t_assert((
    SELECT count(*) = 1
           AND bool_and(seq = 1 AND event_code = 'revocation' AND outcome = 'success'
                        AND actor_id = tid(12) AND target_id = tid(45)
                        AND op_id = substring(:'g1' FROM 1 FOR 32)::uuid
                        AND entry_hash = sha256(event_cbor))
      FROM audit_entries WHERE region = 'eu' AND tenant_id = tid(2)),
    'the gateway event is one record of the regional chain');
SELECT t_assert((SELECT seq = 1 FROM audit_head WHERE region = 'eu' AND tenant_id = tid(2)),
                'and it moved the head');
SELECT t_gateway_event(2, 'eu', 'share.passcode.lockout', :'g1') AS g2 \gset
SELECT t_assert((SELECT event_code = 'access_denied' AND outcome = 'denied'
                   FROM audit_entries WHERE region = 'eu' AND tenant_id = tid(2) AND seq = 2),
                'a lockout is a denied access');
-- Sharing in the primary region joins that region's chain.
SELECT t_gateway_event(3, 'me-ksa', 'share.link.revoke', :'g2') AS g3 \gset
SELECT t_assert((SELECT count(*) = 1 AND bool_and(event_code = 'revocation')
                   FROM audit_entries WHERE region = 'me-ksa' AND tenant_id = tid(2)),
                'a sharing record in me-ksa is folded into the me-ksa chain');
-- A code with no exact mapping never reaches the chain, and neither does its row.
SELECT storage_test_expect(
    format($q$SELECT t_gateway_event(4, 'eu', 'grant_revoked', %L)$q$, :'g3'), 'MK409');
SELECT storage_test_expect(
    format($q$SELECT t_gateway_event(4, 'eu', 'share.grant.putx', %L)$q$, :'g3'), 'MK409');
SELECT t_assert((SELECT count(*) = 3 FROM drive_audit_events WHERE tenant_id = tid(2)),
                'the refused rows were not written');

-- 19. Only approved auditors of the tenant read its chain, and every read is recorded.
SET LOCAL ROLE maktab_auditor;
SELECT storage_test_scope(tid(1), tid(11));
SELECT storage_test_expect($q$SELECT count(*) FROM audit_entries$q$, '42501');
SELECT t_assert((SELECT count(*) = 0 FROM audit_checkpoints), 'no checkpoints either');
SELECT storage_test_expect(
    $q$SELECT count(*) FROM audit_read_entries(1, 100, tid(296))$q$, 'MK404');
SELECT storage_test_expect(
    $q$SELECT audit_append(tid(1), tid(11), 'access', tid(41), 'success', 1, tid(97))$q$,
    '42501');
RESET ROLE;
SELECT t_assert((SELECT count(*) = 0 FROM audit_entries
                  WHERE region = 'me-ksa' AND tenant_id = tid(1)
                    AND event_code = 'audit_read'),
                'a refused read records nothing');
SELECT seq AS head1 FROM audit_head WHERE region = 'me-ksa' AND tenant_id = tid(1) \gset
INSERT INTO audit_readers (tenant_id, actor_id) VALUES (tid(1), tid(11));
SET LOCAL ROLE maktab_auditor;
SELECT storage_test_scope(tid(1), tid(11));
SELECT storage_test_expect(
    $q$SELECT count(*) FROM audit_read_entries(1, 100, NULL)$q$, 'MK409');
DO $$
BEGIN
    ASSERT (SELECT count(*) > 1 AND bool_and(seq >= 1)
              FROM audit_read_entries(1, 1000, tid(296))), 'approved auditor reads the chain';
    ASSERT (SELECT count(*) = 2 FROM audit_read_entries(2, 2, tid(295))), 'paged by sequence';
    ASSERT (SELECT count(*) = 0 FROM audit_read_entries(1, -5, tid(294))), 'no negative page';
    ASSERT (SELECT count(*) FROM audit_checkpoints) = 1, 'and its checkpoints';
END
$$;
SELECT storage_test_scope(tid(2), tid(11));
SELECT storage_test_expect(
    $q$SELECT count(*) FROM audit_read_entries(1, 100, tid(293))$q$, 'MK404');
SELECT storage_test_expect($q$SELECT count(*) FROM quarantine_uploads$q$, '42501');
RESET ROLE;
SELECT t_assert((
    SELECT count(*) = 3
           AND bool_and(actor_id = tid(11) AND target_id = tid(1)
                        AND outcome = 'success' AND entry_hash = sha256(event_cbor))
           AND array_agg(op_id ORDER BY seq) = ARRAY[tid(296), tid(295), tid(294)]
      FROM audit_entries
     WHERE region = 'me-ksa' AND tenant_id = tid(1) AND event_code = 'audit_read'),
    'each approved read is a record of the chain it read');
SELECT t_assert((SELECT seq = :head1 + 3 FROM audit_head
                  WHERE region = 'me-ksa' AND tenant_id = tid(1)), 'the reads moved the head');
SELECT t_assert((SELECT count(*) = 0 FROM audit_entries
                  WHERE tenant_id = tid(2) AND event_code = 'audit_read'), 'not another tenant');

ROLLBACK;

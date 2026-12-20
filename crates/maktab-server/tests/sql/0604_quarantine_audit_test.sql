-- Assertions for 0604_quarantine_audit.sql, run by the `migrations-postgres` CI job
-- against a throwaway PostgreSQL after every migration was applied in MIGRATIONS order.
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

-- The runtime binding: a pinned search_path and the transaction-local scope. Every bound
-- scope here is workspace 20 in the KSA region.
CREATE FUNCTION storage_test_scope(p_tenant uuid, p_actor uuid)
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);
    PERFORM pg_catalog.set_config('maktab.tenant_id', coalesce(p_tenant::text, ''), true);
    PERFORM pg_catalog.set_config(
        'maktab.workspace_id',
        CASE WHEN p_tenant IS NULL THEN '' ELSE tid(20)::text END, true);
    PERFORM pg_catalog.set_config(
        'maktab.region', CASE WHEN p_tenant IS NULL THEN '' ELSE 'me-ksa' END, true);
    PERFORM pg_catalog.set_config('maktab.actor_id', coalesce(p_actor::text, ''), true);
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

CREATE FUNCTION test_reserve(p_item uuid, p_upload integer, p_key integer, p_version bigint)
RETURNS uuid
LANGUAGE sql VOLATILE
AS $$
    SELECT quarantine_reserve(tid(20), p_item, tid(p_upload), 'nosos', 1000, p_version,
                              b32(p_key), b32(2), tid(31), 1, tid(91), tid(1000 + p_upload),
                              now() + interval '1 day');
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

-- Workspace 20 with its root folder 30 in both tenants.
INSERT INTO organizations (tenant_id) VALUES (tid(1)), (tid(2));
INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes)
VALUES (tid(1), tid(20), 'me-ksa', 1000000),
       (tid(2), tid(20), 'me-ksa', 1000000);
INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id,
                         boundary, encryption_mode)
VALUES (tid(1), tid(20), tid(30), NULL, 'folder', 'root', tid(11), 'restricted', 'standard'),
       (tid(2), tid(20), tid(30), NULL, 'folder', 'root', tid(12), 'restricted', 'standard');
INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth)
VALUES (tid(1), tid(20), tid(30), tid(30), 0),
       (tid(2), tid(20), tid(30), tid(30), 0);
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;

-- Intake is not granted to the identity role, and every function pins its search_path.
SELECT t_assert(NOT has_table_privilege('maktab_app', 'quarantine_uploads', 'SELECT')
    AND NOT has_function_privilege(
        'maktab_app', 'audit_append(text, uuid, bigint, uuid, text, uuid, text, integer, uuid)',
        'EXECUTE'),
    'the identity role has no intake or audit grant');
SELECT t_assert((
    SELECT count(*) = 0
      FROM pg_proc p
     WHERE p.pronamespace = 'public'::regnamespace
       AND (p.proname LIKE 'quarantine\_%' OR p.proname LIKE 'audit\_%'
            OR p.proname IN ('quota_charge', 'storage_tenant', 'storage_region_bound',
                             'upload_transition_allowed'))
       AND NOT coalesce(p.proconfig, '{}') @> ARRAY['search_path=pg_catalog, public, pg_temp']
), 'every function pins pg_catalog, public, pg_temp');

-- Upload tables force row-level security; audit and bucket tables enable it.
DO $$
BEGIN
    ASSERT (
        SELECT count(*) = 4 AND bool_and(c.relrowsecurity AND c.relforcerowsecurity)
          FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace
           AND c.relname IN ('quarantine_uploads', 'upload_keys', 'parse_jobs', 'upload_outbox')
    ), 'row-level security must be enabled and forced on every upload table';
    ASSERT (
        SELECT count(*) = 6 AND bool_and(c.relrowsecurity)
          FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace
           AND c.relname IN ('audit_head', 'audit_entries', 'audit_checkpoints',
                             'audit_signing_keys', 'audit_readers', 'rate_buckets')
    ), 'row-level security must be enabled on audit and bucket tables';
END
$$;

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

SET LOCAL ROLE maktab_drive_app;

-- 2. Without a bound scope nothing is visible and nothing can be reserved.
SELECT storage_test_scope(NULL, NULL);
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM quarantine_uploads) = 0, 'unscoped quarantine_uploads';
    ASSERT (SELECT count(*) FROM upload_outbox) = 0, 'unscoped upload_outbox';
END
$$;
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
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;
SELECT acl_epoch AS e0 FROM workspaces \gset

-- 4. Reservation: idempotent, version-checked, Standard only, bounded per engine.
DO $$
BEGIN
    ASSERT test_reserve(tid(41), 81, 1, 1) = tid(81), 'reserved';
    -- The same key and request return the original upload.
    ASSERT test_reserve(tid(41), 89, 1, 1) = tid(81), 'replayed';
    ASSERT (SELECT count(*) FROM quarantine_uploads) = 1, 'one upload';
    ASSERT (SELECT state = 'reserved' AND attempts = 0 FROM quarantine_uploads), 'starts reserved';
END
$$;
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(20), tid(41), tid(89), 'nosos', 1000, 1, b32(1), b32(3),
           tid(31), 1, tid(91), tid(92), now() + interval '1 day')$q$, 'MK409');
-- A folder is not a file to upload into.
SELECT storage_test_expect($q$SELECT test_reserve(tid(30), 89, 9, 1)$q$, 'MK404');
-- A Vault item never enters the pipeline: not through the function ...
SELECT storage_test_expect($q$SELECT test_reserve(tid(42), 89, 9, 1)$q$, 'MK404');
-- ... and not by a direct row either.
SELECT storage_test_expect(
    $q$INSERT INTO quarantine_uploads (tenant_id, workspace_id, item_id, version, upload_id, actor_id,
                            engine, declared_bytes, dek_id, acl_epoch, request_id, op_id,
                            expires_at)
       VALUES (tid(1), tid(20), tid(42), 1, tid(89), tid(11), 'nosos', 10, tid(31), 1,
               tid(91), tid(92), now())$q$, '23503');
SELECT storage_test_expect(
    $q$INSERT INTO quarantine_uploads (tenant_id, workspace_id, item_id, encryption_mode, version,
                            upload_id, actor_id, engine, declared_bytes, dek_id,
                            acl_epoch, request_id, op_id, expires_at)
       VALUES (tid(1), tid(20), tid(42), 'vault', 1, tid(89), tid(11), 'nosos', 10, tid(31),
               1, tid(91), tid(92), now())$q$, '23514');
SELECT storage_test_expect($q$SELECT test_reserve(tid(41), 89, 9, 2)$q$, 'MK412');
-- Over the 8 MiB Rosoom input cap.
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(20), tid(41), tid(89), 'rosoom', 8388609, 1, b32(9),
           b32(2), tid(31), 1, tid(91), tid(92), now() + interval '1 day')$q$, '23514');
SELECT storage_test_expect(
    $q$SELECT quarantine_reserve(tid(20), tid(41), tid(89), 'unknown', 10, 1, b32(9), b32(2),
           tid(31), 1, tid(91), tid(92), now() + interval '1 day')$q$, '23514');
-- An upload cannot be inserted in a later state.
SELECT storage_test_expect(
    $q$INSERT INTO quarantine_uploads (tenant_id, workspace_id, item_id, version, upload_id, actor_id,
                            engine, declared_bytes, dek_id, acl_epoch, request_id, op_id,
                            expires_at, state)
       VALUES (tid(1), tid(20), tid(41), 1, tid(89), tid(11), 'nosos', 10, tid(31), 1,
               tid(91), tid(92), now(), 'receiving')$q$, 'MK409');

-- 5. State machine: only legal edges, identity is immutable, nothing skips quarantine.
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'published' WHERE upload_id = tid(81)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete'
        WHERE upload_id = tid(81)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET engine = 'rosoom' WHERE upload_id = tid(81)$q$, '42501');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET declared_bytes = 5 WHERE upload_id = tid(81)$q$, '42501');
SELECT storage_test_expect(
    $q$SELECT quarantine_stage(tid(81), 1000, b32(3), b32(4), b32(5))$q$, 'MK409');
UPDATE quarantine_uploads SET state = 'receiving' WHERE upload_id = tid(81);
-- The received length must equal the declared length.
SELECT storage_test_expect(
    $q$SELECT quarantine_stage(tid(81), 999, b32(3), b32(4), b32(5))$q$, 'MK422');
SELECT quarantine_stage(tid(81), 1000, b32(3), b32(4), b32(5));
DO $$
BEGIN
    ASSERT (SELECT state = 'quarantined' AND actual_bytes = 1000 FROM quarantine_uploads
             WHERE upload_id = tid(81)), 'quarantined';
    ASSERT (SELECT count(*) = 1 AND bool_and(kind = 'scan' AND payload_ref = tid(81))
              FROM upload_outbox), 'scan upload_outbox entry';
END
$$;
-- A quarantined upload cannot be marked clean without a scan.
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete'
        WHERE upload_id = tid(81)$q$, 'MK409');

-- 6. Leases: one live lease per upload, two live jobs per tenant.
DO $$
BEGIN
    ASSERT test_reserve(tid(41), 82, 6, 1) = tid(82), 'second upload';
    ASSERT test_reserve(tid(41), 83, 7, 1) = tid(83), 'third upload';
END
$$;
UPDATE quarantine_uploads SET state = 'receiving' WHERE upload_id IN (tid(82), tid(83));
SELECT quarantine_stage(tid(82), 1000, b32(13), b32(14), b32(15));
SELECT quarantine_stage(tid(83), 1000, b32(16), b32(17), b32(18));
DO $$
BEGIN
    ASSERT quarantine_lease(tid(81), 1, tid(101), now(), now() + interval '60 seconds') = 1,
        'first lease';
    ASSERT (SELECT state = 'scanning' AND attempts = 1 FROM quarantine_uploads
             WHERE upload_id = tid(81)), 'scanning';
    ASSERT quarantine_lease(tid(82), 1, tid(102), now(), now() + interval '60 seconds') = 1,
        'second lease';
END
$$;
SELECT storage_test_expect(
    $q$SELECT quarantine_lease(tid(81), 1, tid(109), now(), now() + interval '60 seconds')$q$,
    'MK409');
SELECT storage_test_expect(
    $q$SELECT quarantine_lease(tid(83), 1, tid(103), now(), now() + interval '60 seconds')$q$,
    'MK429');
SELECT storage_test_expect(
    $q$SELECT quarantine_lease(tid(89), 1, tid(103), now(), now() + interval '60 seconds')$q$,
    'MK404');
-- No job row can exist without its Standard upload.
SELECT storage_test_expect(
    $q$INSERT INTO parse_jobs (tenant_id, workspace_id, upload_id, profile_ver, attempt,
                               job_id, lease_until)
       VALUES (tid(1), tid(20), tid(89), 1, 1, tid(109), now())$q$, '23503');

-- 7. Publication: the Standard blob, the state, the derivative upload_outbox entry and
--    the audit record in one step.
UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete'
 WHERE upload_id IN (tid(81), tid(82));
INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version, purpose,
                                dek_id, salt, chunk_count, total_len)
VALUES (tid(1), tid(20), tid(41), tid(71), 1, 1, tid(31), b32(51), 1, 1000),
       (tid(1), tid(20), tid(41), tid(72), 1, 1, tid(31), b32(52), 1, 1000);
-- A job that does not hold the lease cannot publish.
SELECT storage_test_expect(
    format($q$SELECT quarantine_publish(tid(81), tid(102), 'me-ksa', 1800000000000, 1::smallint,
           b32(61), tid(71), tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0), 'MK409');
-- A stale authorization publishes nothing.
SELECT storage_test_expect(
    format($q$SELECT quarantine_publish(tid(81), tid(101), 'me-ksa', 1800000000000, 1::smallint,
           b32(61), tid(71), tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0 + 1), 'MK412');
-- An envelope that was not reserved for this item, object and salt is refused.
SELECT storage_test_expect(
    format($q$SELECT quarantine_publish(tid(81), tid(101), 'me-ksa', 1800000000000, 1::smallint,
           b32(61), tid(79), tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0), '23503');
SELECT t_assert((SELECT count(*) = 0 FROM blobs), 'still private');
SELECT t_assert((SELECT state = 'clean' FROM quarantine_uploads WHERE upload_id = tid(81)),
                'a refused publication changes nothing');
SELECT t_assert(
    quarantine_publish(tid(81), tid(101), 'me-ksa', 1800000000000, 1::smallint, b32(61),
                       tid(71), tid(31), 1, b32(51), b32(71), b32(75), :e0) = 1, 'published');
SELECT t_assert((SELECT state = 'published' AND final_ref = b32(61) FROM quarantine_uploads
                  WHERE upload_id = tid(81)), 'upload published');
SELECT t_assert((SELECT count(*) = 1
                        AND bool_and(encryption_mode = 'standard' AND item_id = tid(41)
                                     AND purpose = 'original' AND state = 'ready'
                                     AND size_bytes = 1000 AND sealed_digest = b32(75))
                   FROM blobs WHERE blob_id = b32(61)), 'the original is a Standard Drive blob');
SELECT t_assert((SELECT used_bytes = 1000 FROM workspaces), 'stored bytes are charged');
SELECT t_assert(
    (SELECT count(*) = 1 FROM upload_outbox WHERE kind = 'derive' AND payload_ref = tid(81)),
    'derivative upload_outbox entry');
-- Exactly one publication: the racing upload of the same version loses on the head.
SELECT storage_test_expect(
    format($q$SELECT quarantine_publish(tid(82), tid(102), 'me-ksa', 1800000000001, 1::smallint,
           b32(62), tid(72), tid(31), 1, b32(52), b32(72), b32(76), %s)$q$, :e0), 'MK412');
SELECT storage_test_expect(
    format($q$SELECT quarantine_publish(tid(81), tid(101), 'me-ksa', 1800000000000, 1::smallint,
           b32(61), tid(71), tid(31), 1, b32(51), b32(71), b32(75), %s)$q$, :e0), 'MK409');
SELECT t_assert((SELECT count(*) = 1 FROM blobs), 'one blob');
-- A finished upload never changes.
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET state = 'rejected' WHERE upload_id = tid(81)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE quarantine_uploads SET reason = 'changed' WHERE upload_id = tid(81)$q$, 'MK409');
UPDATE quarantine_uploads SET state = 'rejected', reason = 'stale_head' WHERE upload_id = tid(82);
UPDATE parse_jobs SET released_at = now() WHERE job_id = tid(102);
-- A stranded lease expires on its own and the upload can be leased again.
DO $$
BEGIN
    ASSERT quarantine_lease(tid(83), 1, tid(103), now(), now() + interval '60 seconds') = 1,
        'third upload leased';
    ASSERT quarantine_lease(tid(83), 1, tid(104), now() + interval '2 minutes',
                            now() + interval '3 minutes') = 2, 'taken over after expiry';
    ASSERT (SELECT count(*) = 1 FROM parse_jobs
             WHERE upload_id = tid(83) AND released_at IS NULL), 'one live lease';
END
$$;

-- 8. At most 32 unfinished quarantine_uploads per tenant.
DO $$
DECLARE
    i integer;
BEGIN
    -- Upload 83 is unfinished; 31 more fill the queue.
    FOR i IN 1..31 LOOP
        PERFORM test_reserve(tid(41), 200 + i, 100 + i, 2);
    END LOOP;
    ASSERT (SELECT count(*) FROM quarantine_uploads
             WHERE state NOT IN ('published', 'rejected', 'expired')) = 32, 'queue is full';
END
$$;
SELECT storage_test_expect($q$SELECT test_reserve(tid(41), 240, 140, 2)$q$, 'MK429');

-- 9. Audit: the application can append through the function and nothing else.
DO $$
BEGIN
    -- Sequence 1 is the publication above.
    ASSERT audit_append('me-ksa', tid(1), 1800000000100, tid(11), 'access', tid(41),
                        'success', 1, tid(93)) = 2, 'second record';
    -- A retry of the same logical event appends nothing.
    ASSERT audit_append('me-ksa', tid(1), 1800000000999, tid(11), 'access', tid(41),
                        'failed', 1, tid(93)) = 2, 'deduplicated';
    ASSERT audit_append('me-ksa', tid(1), 1800000000200, tid(11), 'access_denied', tid(41),
                        'denied', 1, tid(93)) = 3, 'a denial is its own event';
    -- The pre-auth partition is separate from every tenant chain.
    ASSERT audit_append('me-ksa', '00000000-0000-0000-0000-000000000000', 1800000000300,
                        '00000000-0000-0000-0000-000000000000', 'login_denied',
                        '00000000-0000-0000-0000-000000000000', 'denied', 1, tid(94)) = 1,
        'pre-auth partition';
END
$$;
SELECT storage_test_expect(
    $q$SELECT audit_append('me-ksa', tid(2), 1800000000100, tid(12), 'access', tid(41),
           'success', 1, tid(95))$q$, 'MK401');
SELECT storage_test_expect(
    $q$SELECT audit_append('me-ksa', tid(1), 1800000000100, tid(11), 'access', tid(41),
           'maybe', 1, tid(96))$q$, 'MK409');
SELECT storage_test_expect($q$SELECT count(*) FROM audit_entries$q$, '42501');
SELECT storage_test_expect($q$SELECT count(*) FROM audit_head$q$, '42501');
SELECT storage_test_expect(
    $q$INSERT INTO audit_head (region, tenant_id, seq, hash)
       VALUES ('me-ksa', tid(1), 0, b32(0))$q$, '42501');
SELECT storage_test_expect($q$DELETE FROM audit_entries$q$, '42501');

-- 10. Rate buckets: full at first, linear refill, reserved share, atomic refusal.
DO $$
DECLARE
    i integer;
BEGIN
    FOR i IN 1..270 LOOP
        ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 1000) = 0, 'ordinary call';
    END LOOP;
    -- The last 30 tokens are reserved; one token refills in 200 ms.
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 1000) = 200, 'throttled';
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 0, 1000) = 0, 'reserved share';
    -- The reserved share has to refill before an ordinary call fits again.
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 1200) = 200, 'reserve first';
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 1400) = 0, 'two tokens refilled';
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 1400) = 200, 'throttled again';
    -- A clock that runs backwards never refills.
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 0) = 200, 'no rewind';
    ASSERT quota_charge('api_actor', b32(1), 1, 300, 30, 61400) = 0, 'full after a minute';
    ASSERT quota_charge('api_actor', b32(1), 301, 300, 0, 61400) = 60000, 'never fits';
    -- Another subject has its own bucket.
    ASSERT quota_charge('api_actor', b32(2), 270, 300, 30, 1000) = 0, 'separate bucket';
END
$$;
SELECT storage_test_expect($q$SELECT count(*) FROM rate_buckets$q$, '42501');

-- 11. Another tenant sees none of it.
SELECT storage_test_scope(tid(2), tid(12));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM quarantine_uploads) = 0, 'foreign quarantine_uploads';
    ASSERT (SELECT count(*) FROM parse_jobs) = 0, 'foreign jobs';
    ASSERT (SELECT count(*) FROM upload_outbox) = 0, 'foreign upload_outbox';
    ASSERT (SELECT count(*) FROM upload_keys) = 0, 'foreign keys';
END
$$;
SELECT storage_test_expect(
    $q$SELECT quarantine_lease(tid(83), 1, tid(109), now(), now() + interval '60 seconds')$q$,
    'MK404');

RESET ROLE;

-- 12. The stored chain is contiguous, linked and hashed, and it cannot be rewritten.
DO $$
BEGIN
    ASSERT (SELECT array_agg(seq ORDER BY seq) FROM audit_entries WHERE tenant_id = tid(1))
           = ARRAY[1, 2, 3]::bigint[], 'gap-free sequence';
    ASSERT (SELECT bool_and(entry_hash = sha256(event_cbor)) FROM audit_entries),
        'every record hashes to its stored hash';
    ASSERT (SELECT bool_and(e.prev_hash = coalesce(p.entry_hash, decode(repeat('00', 32), 'hex')))
              FROM audit_entries e
              LEFT JOIN audit_entries p
                ON p.region = e.region AND p.tenant_id = e.tenant_id AND p.seq = e.seq - 1),
        'every record links to its predecessor';
    ASSERT (SELECT h.seq = 3 AND h.hash = e.entry_hash
              FROM audit_head h
              JOIN audit_entries e
                ON e.region = h.region AND e.tenant_id = h.tenant_id AND e.seq = h.seq
             WHERE h.tenant_id = tid(1)), 'head matches the last record';
    ASSERT (SELECT event_code = 'upload_published' AND target_id = tid(81)
              FROM audit_entries WHERE tenant_id = tid(1) AND seq = 1),
        'the publication was recorded with the pointer';
END
$$;
SELECT storage_test_expect(
    $q$UPDATE audit_entries SET event_code = 'login' WHERE tenant_id = tid(1) AND seq = 2$q$,
    'MK409');
SELECT storage_test_expect(
    $q$DELETE FROM audit_entries WHERE tenant_id = tid(1) AND seq = 2$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_head SET seq = seq + 2 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$UPDATE audit_head SET seq = seq - 1 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect($q$DELETE FROM audit_head WHERE tenant_id = tid(1)$q$, 'MK409');

-- 13. Checkpoints must match the chain and name a key valid at that time.
INSERT INTO audit_signing_keys (region, kid, public_key, valid_from_ms, valid_until_ms)
VALUES ('me-ksa', 'local/first', b32(1), 1800000000000, 1800000090000),
       ('me-ksa', 'local/second', b32(2), 1800000090000, NULL);
SELECT storage_test_expect(
    $q$SELECT audit_record_checkpoint('me-ksa', tid(1), 3, b32(9), 1800000060000,
           'local/first', decode(repeat('ab', 64), 'hex'), 'worm://me-ksa/audit/t1/1')$q$,
    'MK409');
SELECT storage_test_expect(
    $q$SELECT audit_record_checkpoint('me-ksa', tid(1), 9,
           (SELECT entry_hash FROM audit_entries WHERE tenant_id = tid(1) AND seq = 3),
           1800000060000, 'local/first', decode(repeat('ab', 64), 'hex'),
           'worm://me-ksa/audit/t1/1')$q$, 'MK409');
-- The first key is no longer valid at this time: a stale signer is refused.
SELECT storage_test_expect(
    $q$SELECT audit_record_checkpoint('me-ksa', tid(1), 3,
           (SELECT entry_hash FROM audit_entries WHERE tenant_id = tid(1) AND seq = 3),
           1800000100000, 'local/first', decode(repeat('ab', 64), 'hex'),
           'worm://me-ksa/audit/t1/1')$q$, 'MK409');
-- A foreign archive location is refused.
SELECT storage_test_expect(
    $q$SELECT audit_record_checkpoint('me-ksa', tid(1), 3,
           (SELECT entry_hash FROM audit_entries WHERE tenant_id = tid(1) AND seq = 3),
           1800000060000, 'local/first', decode(repeat('ab', 64), 'hex'),
           's3://elsewhere/audit')$q$, '23514');
SELECT audit_record_checkpoint('me-ksa', tid(1), 3,
           (SELECT entry_hash FROM audit_entries WHERE tenant_id = tid(1) AND seq = 3),
           1800000060000, 'local/first', decode(repeat('ab', 64), 'hex'),
           'worm://me-ksa/audit/t1/1');
SELECT storage_test_expect(
    $q$UPDATE audit_checkpoints SET seq = 2 WHERE tenant_id = tid(1)$q$, 'MK409');
SELECT storage_test_expect(
    $q$DELETE FROM audit_checkpoints WHERE tenant_id = tid(1)$q$, 'MK409');
DO $$
BEGIN
    -- Two minutes after the newest checkpoint the chain is stale.
    ASSERT NOT audit_is_stale('me-ksa', tid(1), 1800000180000), 'inside two minutes';
    ASSERT audit_is_stale('me-ksa', tid(1), 1800000180001), 'stale checkpoint';
    -- A chain without any checkpoint is measured from its first record.
    ASSERT NOT audit_is_stale('me-ksa', '00000000-0000-0000-0000-000000000000',
                              1800000120300), 'young chain';
    ASSERT audit_is_stale('me-ksa', '00000000-0000-0000-0000-000000000000', 1800000120301),
        'never anchored';
    -- A tenant with no records has nothing to anchor.
    ASSERT NOT audit_is_stale('me-ksa', tid(2), 1900000000000), 'empty chain';
END
$$;

-- 14. Only approved auditors of the tenant read its chain.
SET LOCAL ROLE maktab_auditor;
SELECT storage_test_scope(tid(1), tid(11));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM audit_entries) = 0, 'not an approved auditor';
    ASSERT (SELECT count(*) FROM audit_checkpoints) = 0, 'no checkpoints either';
END
$$;
SELECT storage_test_expect(
    $q$SELECT audit_append('me-ksa', tid(1), 1800000000100, tid(11), 'access', tid(41),
           'success', 1, tid(97))$q$, '42501');
RESET ROLE;
INSERT INTO audit_readers (tenant_id, actor_id) VALUES (tid(1), tid(11));
SET LOCAL ROLE maktab_auditor;
SELECT storage_test_scope(tid(1), tid(11));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM audit_entries) = 3, 'approved auditor reads the chain';
    ASSERT (SELECT count(*) FROM audit_checkpoints) = 1, 'and its checkpoints';
END
$$;
SELECT storage_test_scope(tid(2), tid(11));
DO $$
BEGIN
    ASSERT (SELECT count(*) FROM audit_entries) = 0, 'not another tenant';
END
$$;
SELECT storage_test_expect($q$SELECT count(*) FROM quarantine_uploads$q$, '42501');
RESET ROLE;

ROLLBACK;

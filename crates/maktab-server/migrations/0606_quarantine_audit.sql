-- 0606_quarantine_audit.sql - S04-05 upload quarantine, parse jobs, rate buckets and the
-- hash-chained audit log, on the Drive schema.
--
-- Applied independently in every regional database after 0601_drive.sql,
-- 0301_drive_blob_grants.sql and 0605_storage.sql. Nothing here is replicated across
-- regions.
--
-- * NOTE: like 0601_drive.sql this MUST run as the database owner with CREATEROLE (or a
--   superuser), never as a runtime login role. It verifies cluster service roles and
--   creates SECURITY DEFINER functions.
-- * Uploads run under the Drive request role (`maktab_drive_app`) with the Drive
--   transaction binding: `SET LOCAL ROLE`, a pinned `search_path`, and
--   `maktab.tenant_id`, `maktab.workspace_id`, `maktab.region` and `maktab.actor_id` set
--   through parameterized `pg_catalog.set_config(..., true)`. Nothing is granted to the
--   identity role.
-- * A quarantine upload belongs to one Drive upload: `quarantine_uploads.op_id`
--   references `uploads (tenant_id, workspace_id, op_id)` of 0601_drive.sql, one to one.
--   The Drive row holds the quota reservation, the quarantine row holds the intake state.
-- * quarantine_uploads, upload_keys and parse_jobs ENABLE and FORCE row-level security.
--   A runtime role reads only the rows of the bound workspace, in the bound region, and
--   writes none of them: no runtime role has INSERT, UPDATE or DELETE on these tables.
--   Every change goes through a restricted function, which checks the bound scope, the
--   uploader or the job that holds the live lease. The per-tenant limits (32 unfinished
--   uploads, two live jobs) are counted inside those functions, under an advisory lock
--   per tenant and limit.
-- * An upload references its item INCLUDING the Standard mode
--   (`drive_items.encryption_mode`), so a Vault item can never satisfy the reference and
--   never enters the pipeline.
-- * Drive is gated: a version of a Standard item is accepted only when its original is
--   the `final_ref` of a published upload of the same item and version (or the original
--   of an earlier version of the same item, for a restore or an edit that keeps it), and
--   a Drive upload becomes `committed` only together with its version. quarantine_publish
--   is the only way to the published state.
-- * Scan and derive work is queued on the Drive `outbox` (0601_drive.sql): one row per
--   upload and topic, deduplicated on the upload identifier, with an opaque pointer as
--   payload.
-- * The SECURITY DEFINER functions are owned by two roles that cannot log in, are not
--   superusers, do not bypass row-level security, own no table and have no members:
--   `maktab_intake_definer` (uploads and rate buckets) and `maktab_audit_definer` (the
--   audit chain). Each holds exactly the table rights its functions use.
-- * Time is the database clock (`clock_timestamp()`), never a value a caller passes.
-- * The audit tables are append-only and FORCE row-level security. audit_append is the
--   single write path: it locks the head, allocates the next gap-free sequence, computes
--   the deterministic CBOR and SHA-256 record hash in the database and deduplicates one
--   logical event. No runtime role has INSERT, UPDATE or DELETE on the audit tables, and
--   updates and deletes are refused by trigger even for the owner. Reads are limited to
--   approved auditors of the tenant and to the regional checkpoint signer. The R2
--   gateway's own trail (`drive_audit_events`, 0301) is folded into the same chain: every
--   row it appends is also appended here.
--
-- Restricted functions raise SQLSTATE MK401 (no scope), MK404 (not found), MK409
-- (conflict or immutable), MK412 (stale head or authorization), MK422 (length mismatch)
-- and MK429 (queue or job limit).

BEGIN;

-- Auditor, checkpoint-signer and scanner service roles, verified the same way
-- 0601_drive.sql verifies the Drive roles. Roles are cluster wide, so concurrent
-- migrations may race on creation.
--
-- `maktab_scanner` is the scanner worker. It alone records a verdict and publishes:
-- quarantine_lease, quarantine_complete, quarantine_reject (with a job) and
-- quarantine_publish. The request role, which receives the untrusted bytes, can no
-- longer issue its own clean verdict. Its login is NOINHERIT and a member of this one
-- service role, WITH INHERIT FALSE, SET TRUE.
DO $$
DECLARE
    r text;
    v_oid oid;
    v_super boolean;
    v_bypass boolean;
    v_login boolean;
    v_createrole boolean;
    v_createdb boolean;
    v_replication boolean;
BEGIN
    FOREACH r IN ARRAY ARRAY['maktab_auditor', 'maktab_audit_signer', 'maktab_scanner'] LOOP
        BEGIN
            EXECUTE format(
                'CREATE ROLE %I NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION',
                r
            );
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END;
        -- A role that already existed is brought to the same attributes.
        EXECUTE format('ALTER ROLE %I NOLOGIN NOBYPASSRLS', r);

        SELECT oid, rolsuper, rolbypassrls, rolcanlogin, rolcreaterole, rolcreatedb, rolreplication
          INTO v_oid, v_super, v_bypass, v_login, v_createrole, v_createdb, v_replication
          FROM pg_catalog.pg_roles
         WHERE rolname = r;

        IF v_oid IS NULL OR v_super OR v_bypass OR v_login
           OR v_createrole OR v_createdb OR v_replication THEN
            RAISE EXCEPTION 'service role % must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
             WHERE m.member = v_oid
        ) THEN
            RAISE EXCEPTION 'service role % must not belong to other roles', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
              JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
             WHERE m.roleid = v_oid
               AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                        AND mr.rolcreaterole)
               AND (mr.rolsuper OR mr.rolbypassrls OR mr.rolinherit OR m.inherit_option)
        ) THEN
            RAISE EXCEPTION 'service role % has unexpected privileged or inheriting member', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m1
              JOIN pg_catalog.pg_auth_members m2
                ON m2.member = m1.member AND m2.roleid <> m1.roleid
              JOIN pg_catalog.pg_roles mr ON mr.oid = m1.member
              JOIN pg_catalog.pg_roles g2 ON g2.oid = m2.roleid
             WHERE m1.roleid = v_oid
               AND g2.rolname IN ('maktab_drive_app', 'maktab_drive_purge', 'maktab_drive_admin',
                                  'maktab_worker', 'maktab_indexer', 'maktab_auditor',
                                  'maktab_audit_signer', 'maktab_scanner')
               AND NOT (m1.admin_option AND NOT m1.inherit_option AND NOT m1.set_option
                        AND mr.rolcreaterole)
        ) THEN
            RAISE EXCEPTION 'service role % shares a login member with another service role', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_database d
             WHERE d.datname = pg_catalog.current_database()
               AND (
                   d.datdba = v_oid
                   OR EXISTS (
                       SELECT 1
                         FROM pg_catalog.pg_shdepend sd
                        WHERE sd.refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass
                          AND sd.refobjid = v_oid
                          AND sd.deptype = 'o'
                          AND sd.dbid IN (0::pg_catalog.oid, d.oid)
                   )
               )
        ) THEN
            RAISE EXCEPTION 'service role % must not own the database or any object in it', r;
        END IF;
    END LOOP;
END
$$;

-- Owners of the SECURITY DEFINER functions of this file. Neither is a superuser, logs
-- in, bypasses row-level security or owns a table, and no login is ever a member, so
-- those functions run under the row-level policies written for them below.
DO $$
DECLARE
    r text;
    v_oid oid;
    v_ok boolean;
BEGIN
    FOREACH r IN ARRAY ARRAY['maktab_intake_definer', 'maktab_audit_definer'] LOOP
        BEGIN
            EXECUTE format(
                'CREATE ROLE %I NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION NOINHERIT',
                r
            );
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END;
        SELECT oid, NOT (rolsuper OR rolbypassrls OR rolcanlogin OR rolcreaterole OR rolcreatedb
                         OR rolreplication OR rolinherit)
          INTO v_oid, v_ok
          FROM pg_catalog.pg_roles
         WHERE rolname = r;
        IF v_oid IS NULL OR NOT v_ok THEN
            RAISE EXCEPTION '% must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION NOINHERIT', r;
        END IF;
        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
             WHERE m.member = v_oid
        ) OR EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
              JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
             WHERE m.roleid = v_oid
               AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                        AND mr.rolcreaterole)
        ) THEN
            RAISE EXCEPTION '% must have no members and belong to no role', r;
        END IF;
        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_class c
             WHERE c.relowner = v_oid
        ) THEN
            RAISE EXCEPTION '% must not own a table', r;
        END IF;
    END LOOP;
END
$$;

GRANT USAGE ON SCHEMA public
    TO maktab_auditor, maktab_audit_signer, maktab_scanner, maktab_intake_definer,
       maktab_audit_definer;

-- Transaction-local tenant. NULL when unbound.
CREATE FUNCTION storage_tenant()
RETURNS uuid
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid;
$$;

-- Transaction-local region. NULL when unbound or not a region of the platform.
CREATE FUNCTION storage_region()
RETURNS text
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT r
      FROM (SELECT pg_catalog.current_setting('maktab.region', true) AS r) s
     WHERE r IN ('me-ksa', 'eu', 'us', 'ae');
$$;

-- Whether the bound workspace exists in the bound region. The workspaces policy of
-- 0601_drive.sql answers it for the calling role.
CREATE FUNCTION storage_region_bound()
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (
        SELECT 1 FROM public.workspaces w WHERE public.drive_scope(w.tenant_id, w.workspace_id));
$$;

-- Milliseconds of the database clock since the Unix epoch.
CREATE FUNCTION storage_now_ms()
RETURNS bigint
LANGUAGE sql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT floor(extract(epoch FROM pg_catalog.clock_timestamp()) * 1000)::bigint;
$$;

-- Upload intake.

CREATE TABLE quarantine_uploads (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    item_id         uuid NOT NULL,
    -- Standard only: a Vault item cannot satisfy quarantine_uploads_item_fk.
    encryption_mode encryption_mode NOT NULL DEFAULT 'standard'
                    CHECK (encryption_mode = 'standard'),
    -- The Drive version sequence number this upload becomes.
    version         bigint NOT NULL CHECK (version >= 1),
    upload_id       uuid NOT NULL,
    actor_id        uuid NOT NULL,
    state           text NOT NULL DEFAULT 'reserved' CHECK (state IN (
                        'reserved', 'receiving', 'quarantined', 'scanning', 'clean',
                        'published', 'rejected', 'expired', 'withdrawn')),
    engine          text NOT NULL CHECK (engine IN (
                        'wathaeq', 'nosos', 'jadawel', 'shara2e7', 'rosoom')),
    declared_bytes  bigint NOT NULL,
    actual_bytes    bigint,
    -- Key generation, salt, private address and digest of the sealed staging envelope.
    dek_id          uuid,
    staging_salt    bytea CHECK (staging_salt IS NULL OR octet_length(staging_salt) = 32),
    staging_ref     bytea CHECK (staging_ref IS NULL OR octet_length(staging_ref) = 32),
    sealed_digest   bytea CHECK (sealed_digest IS NULL OR octet_length(sealed_digest) = 32),
    -- The blob the cleared original was published as.
    final_ref       bytea CHECK (final_ref IS NULL OR octet_length(final_ref) = 32),
    -- `workspaces.acl_epoch` the reservation was authorized under.
    acl_epoch       bigint NOT NULL CHECK (acl_epoch >= 1),
    request_id      uuid NOT NULL,
    -- The Drive upload this intake belongs to. Its version (`versions.op_id`) carries the
    -- same value.
    op_id           uuid NOT NULL,
    attempts        integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    verdict         text CHECK (verdict IN (
                        'complete', 'unsafe', 'limit_exceeded', 'incomplete', 'unavailable')),
    reason          text COLLATE "C" NOT NULL DEFAULT 'none'
                    CHECK (reason ~ '^[a-z_]{1,32}$'),
    expires_at      timestamptz NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, upload_id),
    CONSTRAINT quarantine_uploads_workspace_key UNIQUE (tenant_id, workspace_id, upload_id),
    -- One intake per Drive upload. Removing the Drive upload (an item purge) removes it.
    CONSTRAINT quarantine_uploads_op_key UNIQUE (tenant_id, workspace_id, op_id),
    CONSTRAINT quarantine_uploads_upload_fk FOREIGN KEY (tenant_id, workspace_id, op_id)
        REFERENCES uploads (tenant_id, workspace_id, op_id) ON DELETE CASCADE,
    -- Purging the item removes its upload records with it.
    CONSTRAINT quarantine_uploads_item_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES drive_items (tenant_id, workspace_id, item_id, encryption_mode)
        ON DELETE CASCADE,
    CONSTRAINT quarantine_uploads_key_fk FOREIGN KEY (tenant_id, workspace_id, dek_id)
        REFERENCES workspace_keys (tenant_id, workspace_id, dek_id) ON DELETE RESTRICT,
    -- Engine input caps: 64 MiB Wathaeq and Jadawel, 32 MiB Nosos and Shara2e7, 8 MiB
    -- Rosoom.
    CONSTRAINT quarantine_uploads_declared_bounds CHECK (
        declared_bytes >= 1 AND declared_bytes <= CASE engine
            WHEN 'wathaeq' THEN 67108864
            WHEN 'jadawel' THEN 67108864
            WHEN 'nosos' THEN 33554432
            WHEN 'shara2e7' THEN 33554432
            ELSE 8388608
        END),
    -- From quarantine on, the staged envelope is complete and exactly as declared.
    CONSTRAINT quarantine_uploads_staged_shape CHECK (
        state NOT IN ('quarantined', 'scanning', 'clean', 'published', 'withdrawn')
        OR (actual_bytes = declared_bytes AND dek_id IS NOT NULL AND staging_salt IS NOT NULL
            AND staging_ref IS NOT NULL AND sealed_digest IS NOT NULL)),
    CONSTRAINT quarantine_uploads_clean_shape CHECK (
        state NOT IN ('clean', 'published', 'withdrawn') OR verdict = 'complete'),
    CONSTRAINT quarantine_uploads_published_shape CHECK (
        state NOT IN ('published', 'withdrawn') OR final_ref IS NOT NULL)
);

CREATE INDEX quarantine_uploads_queue_idx ON quarantine_uploads (state, expires_at);

-- Exactly one publication per item and version.
CREATE UNIQUE INDEX quarantine_uploads_one_published
    ON quarantine_uploads (tenant_id, workspace_id, item_id, version)
    WHERE state = 'published';

CREATE INDEX quarantine_uploads_final_ref_idx
    ON quarantine_uploads (tenant_id, workspace_id, final_ref)
    WHERE state = 'published';

CREATE TABLE upload_keys (
    tenant_id      uuid NOT NULL,
    workspace_id   uuid NOT NULL,
    actor_id       uuid NOT NULL,
    key_digest     bytea NOT NULL CHECK (octet_length(key_digest) = 32),
    request_digest bytea NOT NULL CHECK (octet_length(request_digest) = 32),
    upload_id      uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, actor_id, key_digest),
    CONSTRAINT upload_keys_upload_fk FOREIGN KEY (tenant_id, workspace_id, upload_id)
        REFERENCES quarantine_uploads (tenant_id, workspace_id, upload_id) ON DELETE CASCADE
);

CREATE TABLE parse_jobs (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    upload_id    uuid NOT NULL,
    profile_ver  integer NOT NULL CHECK (profile_ver >= 1),
    attempt      integer NOT NULL CHECK (attempt >= 1),
    job_id       uuid NOT NULL,
    lease_until  timestamptz NOT NULL,
    verdict      text CHECK (verdict IN (
                     'complete', 'unsafe', 'limit_exceeded', 'incomplete', 'unavailable')),
    released_at  timestamptz,
    PRIMARY KEY (tenant_id, upload_id, profile_ver, attempt),
    CONSTRAINT parse_jobs_job_key UNIQUE (tenant_id, job_id),
    -- The Standard-only upload is the parent, so no job exists for a Vault item.
    CONSTRAINT parse_jobs_upload_fk FOREIGN KEY (tenant_id, workspace_id, upload_id)
        REFERENCES quarantine_uploads (tenant_id, workspace_id, upload_id) ON DELETE CASCADE
);

-- One live lease per upload.
CREATE UNIQUE INDEX parse_jobs_one_live
    ON parse_jobs (tenant_id, upload_id) WHERE released_at IS NULL;

-- Legal edges of the intake state machine.
CREATE FUNCTION upload_transition_allowed(p_from text, p_to text)
RETURNS boolean
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT CASE p_from
        WHEN 'reserved' THEN p_to IN ('receiving', 'expired')
        WHEN 'receiving' THEN p_to IN ('quarantined', 'rejected', 'expired')
        WHEN 'quarantined' THEN p_to IN ('scanning', 'rejected', 'expired')
        WHEN 'scanning' THEN p_to IN ('clean', 'rejected', 'quarantined', 'expired')
        WHEN 'clean' THEN p_to IN ('published', 'rejected', 'expired')
        -- A publication whose Drive version never committed is taken back.
        WHEN 'published' THEN p_to = 'withdrawn'
        ELSE false
    END;
$$;

CREATE FUNCTION quarantine_uploads_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.state <> 'reserved' OR NEW.attempts <> 0 OR NEW.verdict IS NOT NULL
           OR NEW.final_ref IS NOT NULL THEN
            RAISE EXCEPTION 'an upload starts reserved' USING ERRCODE = 'MK409';
        END IF;
        RETURN NEW;
    END IF;
    IF (NEW.tenant_id, NEW.workspace_id, NEW.item_id, NEW.encryption_mode, NEW.version,
        NEW.upload_id, NEW.actor_id, NEW.engine, NEW.declared_bytes, NEW.op_id,
        NEW.acl_epoch, NEW.request_id)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.item_id, OLD.encryption_mode, OLD.version,
        OLD.upload_id, OLD.actor_id, OLD.engine, OLD.declared_bytes, OLD.op_id,
        OLD.acl_epoch, OLD.request_id)
    THEN
        RAISE EXCEPTION 'upload identity is immutable' USING ERRCODE = 'MK409';
    END IF;
    IF OLD.state IN ('rejected', 'expired', 'withdrawn') THEN
        RAISE EXCEPTION 'a finished upload never changes' USING ERRCODE = 'MK409';
    END IF;
    IF OLD.state = 'published'
       AND (NEW.state <> 'withdrawn'
            OR (NEW.actual_bytes, NEW.dek_id, NEW.staging_salt, NEW.staging_ref,
                NEW.sealed_digest, NEW.final_ref, NEW.attempts, NEW.verdict, NEW.reason,
                NEW.expires_at)
               IS DISTINCT FROM
               (OLD.actual_bytes, OLD.dek_id, OLD.staging_salt, OLD.staging_ref,
                OLD.sealed_digest, OLD.final_ref, OLD.attempts, OLD.verdict, OLD.reason,
                OLD.expires_at)) THEN
        RAISE EXCEPTION 'a published upload can only be withdrawn' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.state <> OLD.state
       AND NOT public.upload_transition_allowed(OLD.state, NEW.state) THEN
        RAISE EXCEPTION 'upload state transition is not allowed' USING ERRCODE = 'MK409';
    END IF;
    -- A verdict of complete is a fact about a job: an upload turns clean only while the
    -- job that holds its lease recorded that verdict.
    IF NEW.state = 'clean' AND OLD.state <> 'clean' AND NOT EXISTS (
        SELECT 1
          FROM public.parse_jobs j
         WHERE j.tenant_id = NEW.tenant_id
           AND j.upload_id = NEW.upload_id
           AND j.verdict = 'complete'
           AND j.released_at IS NULL
    ) THEN
        RAISE EXCEPTION 'an upload turns clean only with a completed job'
            USING ERRCODE = 'MK409';
    END IF;
    IF NEW.attempts < OLD.attempts THEN
        RAISE EXCEPTION 'attempts never decrease' USING ERRCODE = 'MK409';
    END IF;
    -- The staged envelope and the final reference are written once.
    IF (OLD.staging_ref IS NOT NULL
        AND (NEW.dek_id, NEW.staging_salt, NEW.staging_ref, NEW.sealed_digest, NEW.actual_bytes)
            IS DISTINCT FROM
            (OLD.dek_id, OLD.staging_salt, OLD.staging_ref, OLD.sealed_digest, OLD.actual_bytes))
       OR (OLD.final_ref IS NOT NULL AND NEW.final_ref IS DISTINCT FROM OLD.final_ref) THEN
        RAISE EXCEPTION 'staged and final references never change' USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER quarantine_uploads_guard BEFORE INSERT OR UPDATE ON quarantine_uploads
    FOR EACH ROW EXECUTE FUNCTION quarantine_uploads_guard();

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['quarantine_uploads', 'upload_keys', 'parse_jobs'] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        -- Runtime roles: the bound workspace, in the bound region, read only.
        EXECUTE format(
            'CREATE POLICY %I ON %I FOR SELECT TO maktab_drive_app, maktab_worker '
            'USING (drive_scope(tenant_id, workspace_id) AND storage_region_bound())',
            t || '_scope', t);
        -- The restricted functions: the bound tenant, because the limits are per tenant.
        EXECUTE format(
            'CREATE POLICY %I ON %I TO maktab_intake_definer '
            'USING (tenant_id = storage_tenant()) WITH CHECK (tenant_id = storage_tenant())',
            t || '_definer', t);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', t);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE ON %I TO maktab_intake_definer', t);
    END LOOP;
END
$$;

-- Read only. No runtime role can set a state, a verdict, an attempt count or a pointer.
GRANT SELECT ON quarantine_uploads, upload_keys, parse_jobs TO maktab_drive_app;
GRANT SELECT ON quarantine_uploads, parse_jobs TO maktab_worker;

-- The bound tenant, workspace and actor of an intake call. The workspace must exist in
-- the bound region.
CREATE FUNCTION quarantine_scope(OUT o_tenant uuid, OUT o_workspace uuid, OUT o_actor uuid)
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO o_tenant, o_workspace
      FROM public.storage_require_scope() s;
    o_actor := public.storage_actor();
END
$$;

-- One advisory lock per tenant and limit, held to the end of the transaction, taken
-- before the rows of that limit are counted. Without it two transactions could each
-- count below the limit and both insert. `p_limit` is 'uploads' (32 unfinished uploads)
-- or 'jobs' (two live leases); the two never wait for each other.
CREATE FUNCTION quarantine_tenant_lock(p_tenant uuid, p_limit text)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM pg_catalog.pg_advisory_xact_lock(
        pg_catalog.hashtextextended('maktab.quarantine.' || p_limit || ':' || p_tenant::text, 0));
END
$$;

-- Unfinished uploads of a tenant, across its workspaces.
CREATE FUNCTION quarantine_unfinished(p_tenant uuid)
RETURNS bigint
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT count(*)
      FROM public.quarantine_uploads u
     WHERE u.tenant_id = p_tenant
       AND u.state NOT IN ('published', 'rejected', 'expired', 'withdrawn');
$$;

-- Live job leases of a tenant, across its workspaces.
CREATE FUNCTION quarantine_live_jobs(p_tenant uuid)
RETURNS bigint
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT count(*)
      FROM public.parse_jobs j
     WHERE j.tenant_id = p_tenant AND j.released_at IS NULL;
$$;

-- Live job leases of the bound tenant, for the service that reports them. It answers
-- for the bound tenant only.
CREATE FUNCTION quarantine_active_jobs()
RETURNS bigint
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT count(*)
      FROM parse_jobs j
     WHERE j.tenant_id = public.storage_tenant()
       AND j.released_at IS NULL
       AND j.lease_until > pg_catalog.clock_timestamp();
$$;

-- An opaque pointer on the Drive outbox, which carries the leases, attempts and
-- dead-letter handling. One row per upload and topic; the payload is the upload
-- identifier and nothing else.
CREATE FUNCTION quarantine_enqueue(p_tenant uuid, p_workspace uuid, p_topic text, p_upload uuid)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    INSERT INTO public.outbox (tenant_id, workspace_id, event_id, topic, dedupe, payload_cipher,
                               due_at)
    VALUES (p_tenant, p_workspace, pg_catalog.gen_random_uuid(), p_topic,
            pg_catalog.uuid_send(p_upload), pg_catalog.uuid_send(p_upload),
            pg_catalog.clock_timestamp())
    ON CONFLICT (tenant_id, workspace_id, topic, dedupe) DO NOTHING;
END
$$;

-- Settle the scan entry of an upload: done, dead (no attempts left) or due again later.
CREATE FUNCTION quarantine_settle(p_tenant uuid, p_workspace uuid, p_upload uuid, p_how text)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now timestamptz := pg_catalog.clock_timestamp();
BEGIN
    UPDATE public.outbox o
       SET done_at = CASE WHEN p_how = 'done' THEN v_now ELSE o.done_at END,
           dead_at = CASE WHEN p_how = 'dead' THEN v_now ELSE o.dead_at END,
           attempts = CASE WHEN p_how = 'retry' THEN o.attempts + 1 ELSE o.attempts END,
           due_at = CASE WHEN p_how = 'retry'
                         THEN v_now + (o.attempts + 1) * interval '5 seconds'
                         ELSE o.due_at END
     WHERE o.tenant_id = p_tenant
       AND o.workspace_id = p_workspace
       AND o.topic = 'upload.scan'
       AND o.dedupe = pg_catalog.uuid_send(p_upload)
       AND o.done_at IS NULL
       AND o.dead_at IS NULL;
END
$$;

-- Whether `p_job` holds the single lease of an upload and the lease has not run out.
CREATE FUNCTION quarantine_holds_lease(p_tenant uuid, p_upload uuid, p_job uuid,
                                       p_now timestamptz)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (
        SELECT 1
          FROM public.parse_jobs j
         WHERE j.tenant_id = p_tenant
           AND j.upload_id = p_upload
           AND j.job_id = p_job
           AND j.released_at IS NULL
           AND j.lease_until > p_now);
$$;

-- The intake head of a Standard file: the highest sequence number among its Drive
-- versions and its published uploads; 0 before the first one and NULL when there is no
-- such item in the bound workspace.
CREATE FUNCTION quarantine_head(p_tenant uuid, p_workspace uuid, p_item uuid)
RETURNS bigint
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_seq bigint;
    v_published bigint;
BEGIN
    PERFORM 1
       FROM public.drive_items i
      WHERE i.tenant_id = p_tenant
        AND i.workspace_id = p_workspace
        AND i.item_id = p_item
        AND i.encryption_mode = 'standard'
        AND i.kind <> 'folder';
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    SELECT max(v.seq) INTO v_seq
      FROM public.versions v
     WHERE v.tenant_id = p_tenant AND v.workspace_id = p_workspace AND v.item_id = p_item;
    SELECT max(u.version) INTO v_published
      FROM public.quarantine_uploads u
     WHERE u.tenant_id = p_tenant
       AND u.workspace_id = p_workspace
       AND u.item_id = p_item
       AND u.state = 'published';
    RETURN greatest(coalesce(v_seq, 0), coalesce(v_published, 0));
END
$$;

-- Reserve the intake of an open Drive upload of the bound actor. Returns the upload
-- identifier: the new one, or the original when the same key and request were already
-- applied. The upload expires 24 hours from now on the database clock.
CREATE FUNCTION quarantine_reserve(
    p_item uuid,
    p_upload uuid,
    p_engine text,
    p_declared bigint,
    p_version bigint,
    p_key_digest bytea,
    p_request_digest bytea,
    p_acl_epoch bigint,
    p_request_id uuid,
    p_op_id uuid
)
RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_actor uuid;
    v_existing uuid;
    v_digest bytea;
    v_head bigint;
    v_epoch bigint;
    v_now timestamptz;
BEGIN
    SELECT s.o_tenant, s.o_workspace, s.o_actor INTO v_tenant, v_workspace, v_actor
      FROM public.quarantine_scope() s;
    IF v_actor IS NULL THEN
        RAISE EXCEPTION 'no actor scope' USING ERRCODE = 'MK401';
    END IF;
    PERFORM public.quarantine_tenant_lock(v_tenant, 'uploads');
    v_now := pg_catalog.clock_timestamp();
    SELECT k.upload_id, k.request_digest INTO v_existing, v_digest
      FROM upload_keys k
     WHERE k.tenant_id = v_tenant AND k.workspace_id = v_workspace
       AND k.actor_id = v_actor AND k.key_digest = p_key_digest;
    IF FOUND THEN
        IF v_digest = p_request_digest THEN
            RETURN v_existing;
        END IF;
        RAISE EXCEPTION 'idempotency key reused with a different request'
            USING ERRCODE = 'MK409';
    END IF;
    -- The Drive upload of this operation: open, of this actor and item. Drive stamps and
    -- enforces the lifetime of its own lease; an upload it reaped is `expired`.
    PERFORM 1
       FROM uploads up
      WHERE up.tenant_id = v_tenant AND up.workspace_id = v_workspace AND up.op_id = p_op_id
        AND up.actor_id = v_actor AND up.item_id = p_item
        AND up.state = 'open';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'no open Drive upload for this operation' USING ERRCODE = 'MK404';
    END IF;
    SELECT w.acl_epoch INTO v_epoch
      FROM workspaces w
     WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace;
    IF v_epoch IS DISTINCT FROM p_acl_epoch THEN
        RAISE EXCEPTION 'authorization is stale' USING ERRCODE = 'MK412';
    END IF;
    -- The mode and the head come from the database.
    v_head := public.quarantine_head(v_tenant, v_workspace, p_item);
    IF v_head IS NULL THEN
        RAISE EXCEPTION 'standard item not found' USING ERRCODE = 'MK404';
    END IF;
    IF p_version <> v_head + 1 THEN
        RAISE EXCEPTION 'head version is stale' USING ERRCODE = 'MK412';
    END IF;
    IF public.quarantine_unfinished(v_tenant) >= 32 THEN
        RAISE EXCEPTION 'too many unfinished uploads' USING ERRCODE = 'MK429';
    END IF;
    INSERT INTO quarantine_uploads (tenant_id, workspace_id, item_id, version, upload_id,
                                    actor_id, engine, declared_bytes, acl_epoch, request_id,
                                    op_id, expires_at)
    VALUES (v_tenant, v_workspace, p_item, p_version, p_upload, v_actor, p_engine,
            p_declared, p_acl_epoch, p_request_id, p_op_id, v_now + interval '24 hours');
    INSERT INTO upload_keys (tenant_id, workspace_id, actor_id, key_digest, request_digest,
                             upload_id)
    VALUES (v_tenant, v_workspace, v_actor, p_key_digest, p_request_digest, p_upload);
    RETURN p_upload;
END
$$;

-- Reserved to receiving: the single content request of the uploader arrived.
CREATE FUNCTION quarantine_receive(p_upload uuid)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_actor uuid;
BEGIN
    SELECT s.o_tenant, s.o_workspace, s.o_actor INTO v_tenant, v_workspace, v_actor
      FROM public.quarantine_scope() s;
    UPDATE quarantine_uploads
       SET state = 'receiving'
     WHERE tenant_id = v_tenant
       AND workspace_id = v_workspace
       AND upload_id = p_upload
       AND actor_id = v_actor
       AND state = 'reserved'
       AND expires_at > pg_catalog.clock_timestamp();
    IF NOT FOUND THEN
        RAISE EXCEPTION 'upload is not waiting for content' USING ERRCODE = 'MK409';
    END IF;
END
$$;

-- Receiving to quarantined together with the scan outbox entry.
CREATE FUNCTION quarantine_stage(
    p_upload uuid,
    p_actual bigint,
    p_dek_id uuid,
    p_salt bytea,
    p_staging_ref bytea,
    p_sealed_digest bytea
)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_actor uuid;
    v_declared bigint;
BEGIN
    SELECT s.o_tenant, s.o_workspace, s.o_actor INTO v_tenant, v_workspace, v_actor
      FROM public.quarantine_scope() s;
    SELECT u.declared_bytes INTO v_declared
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant
       AND u.workspace_id = v_workspace
       AND u.upload_id = p_upload
       AND u.actor_id = v_actor
       AND u.state = 'receiving'
       FOR UPDATE;
    IF v_declared IS NULL THEN
        RAISE EXCEPTION 'upload is not being received' USING ERRCODE = 'MK409';
    END IF;
    IF p_actual IS DISTINCT FROM v_declared THEN
        RAISE EXCEPTION 'received length differs from the declared length'
            USING ERRCODE = 'MK422';
    END IF;
    UPDATE quarantine_uploads
       SET state = 'quarantined', actual_bytes = p_actual, dek_id = p_dek_id,
           staging_salt = p_salt, staging_ref = p_staging_ref, sealed_digest = p_sealed_digest
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    PERFORM public.quarantine_enqueue(v_tenant, v_workspace, 'upload.scan', p_upload);
END
$$;

-- Take the single live lease of an upload and one of the tenant's two job slots. The
-- lease runs for 60 seconds of the database clock. Returns the number of validation
-- attempts started so far, or 0 when no attempt was left: the upload is then rejected
-- and no lease is given.
CREATE FUNCTION quarantine_lease(
    p_upload uuid,
    p_profile_ver integer,
    p_job uuid
)
RETURNS integer
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_now timestamptz;
    v_state text;
    v_attempts integer;
    v_expires timestamptz;
    v_actor uuid;
    v_op uuid;
    v_job_no integer;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    PERFORM public.quarantine_tenant_lock(v_tenant, 'jobs');
    -- Read the clock after the lock, so queued callers see the time they run at.
    v_now := pg_catalog.clock_timestamp();
    SELECT u.state, u.attempts, u.expires_at, u.actor_id, u.op_id
      INTO v_state, v_attempts, v_expires, v_actor, v_op
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace AND u.upload_id = p_upload
       FOR UPDATE;
    IF v_state IS NULL THEN
        RAISE EXCEPTION 'upload not found' USING ERRCODE = 'MK404';
    END IF;
    IF v_state NOT IN ('quarantined', 'scanning', 'clean') OR v_expires <= v_now THEN
        RAISE EXCEPTION 'upload is not waiting for a job' USING ERRCODE = 'MK409';
    END IF;
    -- A stranded lease expires on its own; a live one is never taken over.
    UPDATE parse_jobs
       SET released_at = v_now
     WHERE tenant_id = v_tenant AND released_at IS NULL AND lease_until <= v_now;
    IF EXISTS (
        SELECT 1
          FROM parse_jobs j
         WHERE j.tenant_id = v_tenant AND j.upload_id = p_upload AND j.released_at IS NULL
    ) THEN
        RAISE EXCEPTION 'upload already has a live lease' USING ERRCODE = 'MK409';
    END IF;
    -- Taking over a clean upload only resumes its promotion: it is not a new attempt.
    IF v_state <> 'clean' THEN
        IF v_attempts >= 3 THEN
            UPDATE quarantine_uploads
               SET state = 'rejected', reason = 'retries',
                   verdict = coalesce(verdict, 'unavailable')
             WHERE tenant_id = v_tenant AND upload_id = p_upload;
            PERFORM public.quarantine_settle(v_tenant, v_workspace, p_upload, 'dead');
            PERFORM public.audit_append(v_tenant, v_actor, 'upload_rejected', p_upload,
                                        'failed', 1, v_op);
            RETURN 0;
        END IF;
        v_attempts := v_attempts + 1;
    END IF;
    IF public.quarantine_live_jobs(v_tenant) >= 2 THEN
        RAISE EXCEPTION 'tenant job slots are taken' USING ERRCODE = 'MK429';
    END IF;
    SELECT count(*) + 1 INTO v_job_no
      FROM parse_jobs j
     WHERE j.tenant_id = v_tenant AND j.upload_id = p_upload AND j.profile_ver = p_profile_ver;
    -- A clean upload was completed by an earlier job: the new job inherits that verdict,
    -- which is what lets it publish.
    INSERT INTO parse_jobs (tenant_id, workspace_id, upload_id, profile_ver, attempt, job_id,
                            lease_until, verdict)
    VALUES (v_tenant, v_workspace, p_upload, p_profile_ver, v_job_no, p_job,
            v_now + interval '60 seconds',
            CASE WHEN v_state = 'clean' THEN 'complete' END);
    UPDATE quarantine_uploads
       SET attempts = v_attempts,
           state = CASE WHEN v_state = 'clean' THEN 'clean' ELSE 'scanning' END
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    RETURN v_attempts;
END
$$;

-- The verdict of the job that holds the live lease, and the state it leads to, written
-- together. `complete` makes the upload clean and keeps the lease for the publication.
-- `unsafe` and `limit_exceeded` reject it. `incomplete` and `unavailable` are
-- infrastructure failures: the upload goes back to quarantined and stays private, or is
-- rejected when all three attempts are used. Returns the new state.
CREATE FUNCTION quarantine_complete(p_upload uuid, p_job uuid, p_verdict text, p_reason text)
RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_now timestamptz := pg_catalog.clock_timestamp();
    v_attempts integer;
    v_actor uuid;
    v_op uuid;
    v_item uuid;
    v_next text;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    -- The workspace row first, as publish, withdrawal and Drive do: a rejection may
    -- invalidate the gateway row, so it must not hold the upload row while a sharing
    -- change holds the workspace and waits for it.
    PERFORM 1
       FROM workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
        FOR UPDATE;
    IF p_verdict IS NULL OR p_verdict NOT IN (
        'complete', 'unsafe', 'limit_exceeded', 'incomplete', 'unavailable') THEN
        RAISE EXCEPTION 'unknown verdict' USING ERRCODE = 'MK409';
    END IF;
    SELECT u.attempts, u.actor_id, u.op_id, u.item_id INTO v_attempts, v_actor, v_op, v_item
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace
       AND u.upload_id = p_upload AND u.state = 'scanning'
       FOR UPDATE;
    IF NOT FOUND OR NOT public.quarantine_holds_lease(v_tenant, p_upload, p_job, v_now) THEN
        RAISE EXCEPTION 'the job does not hold a scanning upload' USING ERRCODE = 'MK409';
    END IF;
    v_next := CASE
        WHEN p_verdict = 'complete' THEN 'clean'
        WHEN p_verdict IN ('unsafe', 'limit_exceeded') THEN 'rejected'
        WHEN v_attempts >= 3 THEN 'rejected'
        ELSE 'quarantined'
    END;
    -- The job first, so the guard of the upload sees the completed job.
    UPDATE parse_jobs
       SET verdict = p_verdict,
           released_at = CASE WHEN v_next = 'clean' THEN NULL ELSE v_now END
     WHERE tenant_id = v_tenant AND job_id = p_job;
    UPDATE quarantine_uploads
       SET state = v_next,
           verdict = p_verdict,
           reason = CASE
               WHEN v_next <> 'rejected' THEN reason
               WHEN p_verdict IN ('incomplete', 'unavailable') THEN 'retries'
               ELSE coalesce(p_reason, 'unsafe')
           END
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    IF v_next = 'rejected' THEN
        PERFORM public.quarantine_settle(
            v_tenant, v_workspace, p_upload,
            CASE WHEN p_verdict IN ('incomplete', 'unavailable') THEN 'dead' ELSE 'done' END);
        -- Row locks first, the audit head last (see drive_audit_fold).
        PERFORM public.quarantine_invalidate_gateway(v_tenant, v_workspace, v_item);
        PERFORM public.audit_append(v_tenant, v_actor, 'upload_rejected', p_upload, 'failed',
                                    1, v_op);
    ELSIF v_next = 'quarantined' THEN
        PERFORM public.quarantine_settle(v_tenant, v_workspace, p_upload, 'retry');
    END IF;
    RETURN v_next;
END
$$;

-- Terminal rejection outside a verdict. With a job, the job must hold the live lease of
-- a scanning or clean upload (the staged bytes failed authentication, or the uploader
-- lost the right to publish). Without one, only the uploader may reject, and only while
-- the content is still being received.
CREATE FUNCTION quarantine_reject(p_upload uuid, p_job uuid, p_reason text, p_verdict text)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_actor uuid;
    v_now timestamptz := pg_catalog.clock_timestamp();
    v_state text;
    v_uploader uuid;
    v_op uuid;
    v_item uuid;
BEGIN
    SELECT s.o_tenant, s.o_workspace, s.o_actor INTO v_tenant, v_workspace, v_actor
      FROM public.quarantine_scope() s;
    -- The workspace row first (see quarantine_complete).
    PERFORM 1
       FROM workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
        FOR UPDATE;
    SELECT u.state, u.actor_id, u.op_id, u.item_id INTO v_state, v_uploader, v_op, v_item
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace AND u.upload_id = p_upload
       FOR UPDATE;
    IF v_state IS NULL THEN
        RAISE EXCEPTION 'upload not found' USING ERRCODE = 'MK404';
    END IF;
    IF p_job IS NULL THEN
        IF v_state <> 'receiving' OR v_uploader IS DISTINCT FROM v_actor
           OR p_verdict IS NOT NULL THEN
            RAISE EXCEPTION 'only a receiving upload is rejected by its uploader'
                USING ERRCODE = 'MK409';
        END IF;
    ELSIF v_state NOT IN ('scanning', 'clean')
          OR p_verdict IS NULL
          OR p_verdict NOT IN ('unsafe', 'limit_exceeded', 'incomplete', 'unavailable')
          OR NOT public.quarantine_holds_lease(v_tenant, p_upload, p_job, v_now) THEN
        RAISE EXCEPTION 'the job does not hold the upload' USING ERRCODE = 'MK409';
    END IF;
    -- A rejected upload never keeps a clean verdict.
    UPDATE quarantine_uploads
       SET state = 'rejected', reason = p_reason, verdict = coalesce(p_verdict, verdict)
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    UPDATE parse_jobs
       SET released_at = v_now, verdict = coalesce(p_verdict, verdict)
     WHERE tenant_id = v_tenant AND upload_id = p_upload AND released_at IS NULL;
    PERFORM public.quarantine_settle(v_tenant, v_workspace, p_upload, 'done');
    -- Row locks first, the audit head last (see drive_audit_fold).
    PERFORM public.quarantine_invalidate_gateway(v_tenant, v_workspace, v_item);
    PERFORM public.audit_append(v_tenant, v_uploader, 'upload_rejected', p_upload, 'failed', 1,
                                v_op);
END
$$;

-- Expire an unfinished upload whose staging lifetime passed on the database clock. It
-- is refused while a job holds a live lease or the workspace is under legal hold.
CREATE FUNCTION quarantine_expire(p_upload uuid)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_now timestamptz := pg_catalog.clock_timestamp();
    v_state text;
    v_expires timestamptz;
    v_uploader uuid;
    v_op uuid;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    SELECT u.state, u.expires_at, u.actor_id, u.op_id
      INTO v_state, v_expires, v_uploader, v_op
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace AND u.upload_id = p_upload
       FOR UPDATE;
    IF v_state IS NULL THEN
        RAISE EXCEPTION 'upload not found' USING ERRCODE = 'MK404';
    END IF;
    IF v_state IN ('published', 'rejected', 'expired', 'withdrawn') OR v_expires > v_now THEN
        RAISE EXCEPTION 'upload has not expired' USING ERRCODE = 'MK409';
    END IF;
    IF EXISTS (
        SELECT 1
          FROM parse_jobs j
         WHERE j.tenant_id = v_tenant AND j.upload_id = p_upload
           AND j.released_at IS NULL AND j.lease_until > v_now
    ) THEN
        RAISE EXCEPTION 'a job still holds the upload' USING ERRCODE = 'MK409';
    END IF;
    IF (SELECT w.legal_hold
          FROM workspaces w
         WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace) THEN
        RAISE EXCEPTION 'the workspace is under legal hold' USING ERRCODE = 'MK409';
    END IF;
    UPDATE parse_jobs
       SET released_at = v_now
     WHERE tenant_id = v_tenant AND upload_id = p_upload AND released_at IS NULL;
    UPDATE quarantine_uploads
       SET state = 'expired'
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    PERFORM public.quarantine_settle(v_tenant, v_workspace, p_upload, 'done');
    PERFORM public.audit_append(v_tenant, v_uploader, 'upload_expired', p_upload, 'failed', 1,
                                v_op);
END
$$;

-- Publish a clean upload in one transaction: the validated original as a ready Standard
-- blob of its item, its bytes moved from the Drive reservation to used bytes, the
-- published state with its final reference, the derivative outbox entry and the audit
-- record commit together or not at all. Only the job that holds the live lease can
-- publish, the envelope must have been reserved for exactly this item and sealed under
-- the active key generation, and MK412 is raised when the head of the item moved since
-- the reservation or the caller's authorization is stale. Bytes already stored under the
-- same blob are not stored or charged twice. Returns the version the upload was
-- reserved for; Drive commits that version with its derived parts, and can do so only
-- after this function ran.
CREATE FUNCTION quarantine_publish(
    p_upload uuid,
    p_job uuid,
    p_schema_ver smallint,
    p_blob_id bytea,
    p_object_id uuid,
    p_dek_id uuid,
    p_key_version integer,
    p_salt bytea,
    p_storage_mac bytea,
    p_sealed_digest bytea,
    p_acl_epoch bigint
)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_now timestamptz;
    v_upload public.quarantine_uploads%ROWTYPE;
    v_head bigint;
    v_epoch bigint;
    v_blob_state text;
    v_blob_mode public.encryption_mode;
    v_blob_purpose text;
    v_blob_size bigint;
    v_reserved bigint;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    -- The workspace row first, as Drive does: publications and commits of one workspace
    -- run one after the other.
    SELECT w.acl_epoch INTO v_epoch
      FROM workspaces w
     WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
       FOR UPDATE;
    v_now := pg_catalog.clock_timestamp();
    SELECT * INTO v_upload
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace
       AND u.upload_id = p_upload AND u.state = 'clean'
       FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'upload is not clean' USING ERRCODE = 'MK409';
    END IF;
    IF NOT public.quarantine_holds_lease(v_tenant, p_upload, p_job, v_now) THEN
        RAISE EXCEPTION 'the lease belongs to another job' USING ERRCODE = 'MK409';
    END IF;
    IF v_upload.expires_at <= v_now THEN
        RAISE EXCEPTION 'upload has expired' USING ERRCODE = 'MK409';
    END IF;
    IF v_epoch IS DISTINCT FROM p_acl_epoch THEN
        RAISE EXCEPTION 'authorization is stale' USING ERRCODE = 'MK412';
    END IF;
    v_head := public.quarantine_head(v_tenant, v_workspace, v_upload.item_id);
    IF v_head IS NULL THEN
        RAISE EXCEPTION 'standard item not found' USING ERRCODE = 'MK404';
    END IF;
    IF v_head <> v_upload.version - 1 THEN
        RAISE EXCEPTION 'head version is stale' USING ERRCODE = 'MK412';
    END IF;
    -- The Drive upload still holds the reservation the bytes are charged against.
    SELECT up.reserved INTO v_reserved
      FROM uploads up
     WHERE up.tenant_id = v_tenant AND up.workspace_id = v_workspace
       AND up.op_id = v_upload.op_id AND up.state = 'open'
       FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the Drive upload is no longer open' USING ERRCODE = 'MK409';
    END IF;
    SELECT b.state, b.encryption_mode, b.purpose, b.size_bytes
      INTO v_blob_state, v_blob_mode, v_blob_purpose, v_blob_size
      FROM blobs b
     WHERE b.tenant_id = v_tenant AND b.workspace_id = v_workspace AND b.blob_id = p_blob_id
       FOR UPDATE;
    IF FOUND THEN
        -- The same bytes are already stored in this workspace.
        IF v_blob_state <> 'ready' OR v_blob_mode <> 'standard' OR v_blob_purpose <> 'original'
           OR v_blob_size <> v_upload.actual_bytes THEN
            RAISE EXCEPTION 'the stored blob cannot serve this upload' USING ERRCODE = 'MK409';
        END IF;
    ELSE
        IF v_reserved < v_upload.actual_bytes THEN
            RAISE EXCEPTION 'the Drive reservation is smaller than the upload'
                USING ERRCODE = 'MK409';
        END IF;
        -- The mode is not a parameter: the row is Standard, and the identity and
        -- reservation keys accept it only for a Standard item and for the envelope that
        -- was reserved before it was sealed. Envelope version 1, as for every Drive blob.
        INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version,
                           salt, purpose, object_version, storage_mac, size_bytes, state,
                           item_id, encryption_mode, purpose_code, schema_ver, sealed_digest)
        VALUES (v_tenant, v_workspace, p_blob_id, p_object_id, p_dek_id, p_key_version, p_salt,
                'original', 1, p_storage_mac, v_upload.actual_bytes, 'ready',
                v_upload.item_id, 'standard', 1, p_schema_ver, p_sealed_digest);
        -- The stored bytes move from the reservation to used bytes. Drive releases what
        -- is left of the reservation when it commits the version.
        UPDATE uploads
           SET reserved = reserved - v_upload.actual_bytes
         WHERE tenant_id = v_tenant AND workspace_id = v_workspace AND op_id = v_upload.op_id;
        UPDATE workspaces
           SET used_bytes = used_bytes + v_upload.actual_bytes,
               reserved_bytes = reserved_bytes - v_upload.actual_bytes
         WHERE tenant_id = v_tenant AND workspace_id = v_workspace;
    END IF;
    UPDATE quarantine_uploads
       SET state = 'published', final_ref = p_blob_id
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    UPDATE parse_jobs
       SET released_at = v_now
     WHERE tenant_id = v_tenant AND job_id = p_job;
    PERFORM public.quarantine_settle(v_tenant, v_workspace, p_upload, 'done');
    PERFORM public.quarantine_enqueue(v_tenant, v_workspace, 'upload.derive', p_upload);
    PERFORM public.audit_append(v_tenant, v_upload.actor_id, 'upload_published', p_upload,
                                'success', 1, v_upload.op_id);
    RETURN v_upload.version;
END
$$;

-- Take back publications whose Drive version never committed: Drive reaped the upload
-- (`uploads.state = 'expired'`), and no version of the item carries the published
-- original at that sequence number. The upload becomes withdrawn, so the head of the item falls back
-- and the next upload can take the version. A blob that nothing else refers to is marked
-- for deletion; Drive's blob collection then removes the object and gives the bytes
-- back. Returns the blobs marked.
CREATE FUNCTION quarantine_withdraw_orphans(p_limit integer)
RETURNS SETOF bytea
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    r record;
    -- The withdrawn uploads, audited once every row lock is taken.
    v_actors uuid[] := '{}';
    v_uploads uuid[] := '{}';
    v_ops uuid[] := '{}';
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    PERFORM 1
       FROM workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
        FOR UPDATE;
    FOR r IN
        SELECT u.upload_id, u.item_id, u.final_ref, u.actor_id, u.op_id
          FROM quarantine_uploads u
          JOIN uploads up
            ON up.tenant_id = u.tenant_id AND up.workspace_id = u.workspace_id
           AND up.op_id = u.op_id
         WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace
           AND u.state = 'published'
           AND up.state = 'expired'
           AND NOT EXISTS (
               SELECT 1
                 FROM versions v
                WHERE v.tenant_id = u.tenant_id AND v.workspace_id = u.workspace_id
                  AND v.item_id = u.item_id AND v.seq = u.version
                  AND v.original = u.final_ref)
         ORDER BY u.created_at
         LIMIT greatest(least(coalesce(p_limit, 0), 1000), 0)
           FOR UPDATE OF u
    LOOP
        UPDATE quarantine_uploads
           SET state = 'withdrawn'
         WHERE tenant_id = v_tenant AND upload_id = r.upload_id;
        v_actors := v_actors || r.actor_id;
        v_uploads := v_uploads || r.upload_id;
        v_ops := v_ops || r.op_id;
        IF NOT EXISTS (
            SELECT 1
              FROM versions v
             WHERE v.tenant_id = v_tenant AND v.workspace_id = v_workspace
               AND r.final_ref IN (v.original, v.snapshot, v.manifest, v.projection)
        ) AND NOT EXISTS (
            SELECT 1
              FROM quarantine_uploads o
             WHERE o.tenant_id = v_tenant AND o.workspace_id = v_workspace
               AND o.state = 'published' AND o.final_ref = r.final_ref
        ) THEN
            UPDATE blobs
               SET state = 'deleting'
             WHERE tenant_id = v_tenant AND workspace_id = v_workspace
               AND blob_id = r.final_ref AND state = 'ready';
            IF FOUND THEN
                RETURN NEXT r.final_ref;
            END IF;
        END IF;
        -- No gateway grant may serve the withdrawn bytes.
        PERFORM public.quarantine_invalidate_gateway(v_tenant, v_workspace, r.item_id);
    END LOOP;
    -- The audit head is taken last, after every row lock (see drive_audit_fold).
    FOR i IN 1 .. coalesce(array_length(v_uploads, 1), 0) LOOP
        PERFORM public.audit_append(v_tenant, v_actors[i], 'upload_expired', v_uploads[i],
                                    'failed', 1, v_ops[i]);
    END LOOP;
    RETURN;
END
$$;

-- The Drive gate. A version of a Standard item can only point at an original that left
-- quarantine: the final reference of a published upload of the same item and sequence
-- number, or the original an earlier version of the same item already carries (a
-- restore, or an edit that keeps the original). A Vault version never enters the
-- pipeline: the server cannot read it. The gate runs as the role that inserts the version,
-- which therefore needs to read the upload records of the bound workspace: the request
-- role does, and a role that cannot is refused.
CREATE FUNCTION versions_quarantine_gate()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_mode public.encryption_mode;
BEGIN
    SELECT i.encryption_mode INTO v_mode
      FROM public.drive_items i
     WHERE i.tenant_id = NEW.tenant_id
       AND i.workspace_id = NEW.workspace_id
       AND i.item_id = NEW.item_id;
    IF NOT FOUND THEN
        -- An item the inserting role cannot see cannot be checked, so nothing is admitted.
        RAISE EXCEPTION 'a version needs the scope of its item' USING ERRCODE = 'MK401';
    END IF;
    IF v_mode = 'vault' THEN
        RETURN NEW;
    END IF;
    IF EXISTS (
        SELECT 1
          FROM public.quarantine_uploads u
         WHERE u.tenant_id = NEW.tenant_id
           AND u.workspace_id = NEW.workspace_id
           AND u.item_id = NEW.item_id
           AND u.version = NEW.seq
           AND u.state = 'published'
           AND u.final_ref = NEW.original
    ) OR EXISTS (
        SELECT 1
          FROM public.versions v
         WHERE v.tenant_id = NEW.tenant_id
           AND v.workspace_id = NEW.workspace_id
           AND v.item_id = NEW.item_id
           AND v.seq < NEW.seq
           AND v.original = NEW.original
    ) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'a Standard version needs an original that left quarantine'
        USING ERRCODE = 'MK409';
END
$$;

CREATE TRIGGER versions_quarantine_gate BEFORE INSERT ON versions
    FOR EACH ROW EXECUTE FUNCTION versions_quarantine_gate();

-- A Drive upload is committed only together with its version, which the gate above
-- admits only after quarantine.
CREATE FUNCTION uploads_commit_gate()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.state = 'committed' AND (TG_OP = 'INSERT' OR OLD.state <> 'committed') THEN
        IF NOT EXISTS (
            SELECT 1
              FROM public.versions v
             WHERE v.tenant_id = NEW.tenant_id
               AND v.workspace_id = NEW.workspace_id
               AND v.item_id = NEW.item_id
               AND v.op_id = NEW.op_id
        ) THEN
            RAISE EXCEPTION 'an upload is committed only with its version'
                USING ERRCODE = 'MK409';
        END IF;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER uploads_commit_gate BEFORE INSERT OR UPDATE ON uploads
    FOR EACH ROW EXECUTE FUNCTION uploads_commit_gate();

-- Watermarked viewer tiles are server-rendered derivatives of a committed original. A
-- version's projection, snapshot and manifest come from the client with the original
-- and are never scanned on their own, so none of them is ever served as a tile. A tile
-- is a `tile`-purpose blob that only the scanner/render worker creates, through
-- quarantine_register_tile, while it holds the derive task of the published upload whose
-- original it rendered: the blob and this row are written together. The request role
-- cannot insert a `tile` blob at all. Rows are never changed. They go with the item or
-- either blob.
CREATE TABLE drive_tile_derivatives (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id      uuid NOT NULL,
    original     bytea NOT NULL,
    tile         bytea NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, tile),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, workspace_id, original) REFERENCES blobs ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, workspace_id, tile) REFERENCES blobs ON DELETE CASCADE
);
ALTER TABLE drive_tile_derivatives ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_tile_derivatives FORCE ROW LEVEL SECURITY;
REVOKE ALL ON drive_tile_derivatives FROM PUBLIC;
-- The gateway's servability check reads it as the request role, in the bound workspace.
CREATE POLICY drive_tile_derivatives_scope ON drive_tile_derivatives FOR SELECT
    TO maktab_drive_app USING (drive_scope(tenant_id, workspace_id));
CREATE POLICY drive_tile_derivatives_definer ON drive_tile_derivatives
    TO maktab_intake_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));
GRANT SELECT ON drive_tile_derivatives TO maktab_drive_app;
GRANT SELECT, INSERT ON drive_tile_derivatives TO maktab_intake_definer;

-- The derive task of a published upload (`upload.derive` in the outbox, queued by
-- quarantine_publish) is the render work for its tiles. The scanner leases it for 15
-- minutes (again with the same lease id, to extend; another id only once it lapsed),
-- registers what it rendered while the lease is live, and finishes it.
CREATE FUNCTION quarantine_lease_derive(p_upload uuid, p_lease uuid)
RETURNS timestamptz
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_now timestamptz := pg_catalog.clock_timestamp();
    v_until timestamptz := pg_catalog.clock_timestamp() + interval '15 minutes';
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    IF p_lease IS NULL THEN
        RAISE EXCEPTION 'a lease needs an id' USING ERRCODE = 'MK409';
    END IF;
    UPDATE public.outbox o
       SET lease_id = p_lease, lease_until = v_until
     WHERE o.tenant_id = v_tenant AND o.workspace_id = v_workspace
       AND o.topic = 'upload.derive' AND o.dedupe = pg_catalog.uuid_send(p_upload)
       AND o.done_at IS NULL AND o.dead_at IS NULL
       AND (o.lease_id IS NULL OR o.lease_id = p_lease OR o.lease_until <= v_now);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the derive task is not open or is leased by another job'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN v_until;
END
$$;

-- The scanner/render worker stores a tile it rendered from a published original. It
-- must hold the live lease of that upload's derive task. The function writes the `tile`
-- blob itself (the envelope was reserved before it was sealed, as for every Drive blob)
-- and records it as rendered from the upload's original, which must still be ready. The
-- workspace row comes first, as in publish, and the stored bytes are charged.
CREATE FUNCTION quarantine_register_tile(
    p_upload uuid,
    p_lease uuid,
    p_schema_ver smallint,
    p_tile bytea,
    p_object_id uuid,
    p_dek_id uuid,
    p_key_version integer,
    p_salt bytea,
    p_storage_mac bytea,
    p_size bigint,
    p_sealed_digest bytea
)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_now timestamptz;
    v_item uuid;
    v_original bytea;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    PERFORM 1
       FROM public.workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
        FOR UPDATE;
    v_now := pg_catalog.clock_timestamp();
    SELECT u.item_id, u.final_ref INTO v_item, v_original
      FROM public.quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace
       AND u.upload_id = p_upload AND u.state = 'published';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'tiles are rendered only from a published upload'
            USING ERRCODE = 'MK409';
    END IF;
    PERFORM 1
       FROM public.outbox o
      WHERE o.tenant_id = v_tenant AND o.workspace_id = v_workspace
        AND o.topic = 'upload.derive' AND o.dedupe = pg_catalog.uuid_send(p_upload)
        AND o.done_at IS NULL AND o.dead_at IS NULL
        AND o.lease_id = p_lease AND o.lease_until > v_now
        FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the job does not hold the derive task' USING ERRCODE = 'MK409';
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM public.blobs b
         WHERE b.tenant_id = v_tenant AND b.workspace_id = v_workspace
           AND b.blob_id = v_original AND b.state = 'ready'
    ) THEN
        RAISE EXCEPTION 'the original is no longer ready' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO public.blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version,
                              salt, purpose, object_version, storage_mac, size_bytes, state,
                              item_id, encryption_mode, purpose_code, schema_ver,
                              sealed_digest)
    VALUES (v_tenant, v_workspace, p_tile, p_object_id, p_dek_id, p_key_version, p_salt,
            'tile', 1, p_storage_mac, p_size, 'ready', v_item, 'standard', 7, p_schema_ver,
            p_sealed_digest);
    INSERT INTO public.drive_tile_derivatives (tenant_id, workspace_id, item_id, original, tile)
    VALUES (v_tenant, v_workspace, v_item, v_original, p_tile);
    UPDATE public.workspaces
       SET used_bytes = used_bytes + p_size
     WHERE tenant_id = v_tenant AND workspace_id = v_workspace;
END
$$;

-- The derive task is done: its lease ends and no further tile is registered for it.
CREATE FUNCTION quarantine_finish_derive(p_upload uuid, p_lease uuid)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    UPDATE public.outbox o
       SET done_at = pg_catalog.clock_timestamp(), lease_until = NULL
     WHERE o.tenant_id = v_tenant AND o.workspace_id = v_workspace
       AND o.topic = 'upload.derive' AND o.dedupe = pg_catalog.uuid_send(p_upload)
       AND o.done_at IS NULL AND o.dead_at IS NULL
       AND o.lease_id = p_lease AND o.lease_until > pg_catalog.clock_timestamp();
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the job does not hold the derive task' USING ERRCODE = 'MK409';
    END IF;
END
$$;

-- The R2 gateway (0301) serves a document from its drive_blob_authorizations row: GET
-- grants and link visitors read blob_id/storage_mac (the ciphertext) and
-- watermarked_tile_blob_id/watermarked_tile_storage_mac (the viewer tile) there and
-- nowhere else, and fetch the object the storage_mac names. For a Standard item that row
-- may only name bytes that left quarantine:
--   * the document is the original of a committed version of the same item, and
--   * the tile is absent (both columns NULL) or a tile registered for this item as a
--     derivative of that same original (drive_tile_derivatives),
-- each blob still ready and each storage_mac that blob's own, so a known blob id cannot
-- carry the address of other bytes. A withdrawn publication never has a version, and a
-- blob handed to collection is no longer ready. A Vault item holds client ciphertext and
-- never enters the pipeline. Runs as the calling role, under its scope policies: an item
-- it cannot see is never servable.
CREATE FUNCTION drive_blob_servable(p_tenant uuid, p_workspace uuid, p_doc uuid,
                                    p_blob bytea, p_mac bytea,
                                    p_tile bytea, p_tile_mac bytea)
RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT coalesce((
        SELECT i.encryption_mode = 'vault'
               OR (EXISTS (
                       SELECT 1
                         FROM public.versions v
                         JOIN public.blobs b
                           ON b.tenant_id = v.tenant_id AND b.workspace_id = v.workspace_id
                          AND b.blob_id = v.original
                        WHERE v.tenant_id = p_tenant
                          AND v.workspace_id = p_workspace
                          AND v.item_id = p_doc
                          AND v.original = p_blob
                          AND b.storage_mac = p_mac
                          AND b.state = 'ready')
                   AND ((p_tile IS NULL AND p_tile_mac IS NULL)
                        OR EXISTS (
                            SELECT 1
                              FROM public.drive_tile_derivatives t
                              JOIN public.blobs b
                                ON b.tenant_id = t.tenant_id
                               AND b.workspace_id = t.workspace_id
                               AND b.blob_id = t.tile
                             WHERE t.tenant_id = p_tenant
                               AND t.workspace_id = p_workspace
                               AND t.item_id = p_doc
                               AND t.original = p_blob
                               AND t.tile = p_tile
                               AND b.storage_mac = p_tile_mac
                               AND b.state = 'ready')))
          FROM public.drive_items i
         WHERE i.tenant_id = p_tenant AND i.workspace_id = p_workspace AND i.item_id = p_doc),
        false);
$$;

-- Every write of a gateway row is checked, whoever writes it: the gateway's upload
-- finalize, a document upsert or a direct statement. The gateway's upload path itself is
-- refused for Standard items (`PgDriveStore::authorize_locked` and the grant issuer), so a
-- Standard document can only point at what a committed Drive version carries.
CREATE FUNCTION drive_blob_authorizations_gate()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NOT public.drive_blob_servable(NEW.tenant_id, NEW.workspace_id, NEW.doc_id,
                                      NEW.blob_id, NEW.storage_mac,
                                      NEW.watermarked_tile_blob_id,
                                      NEW.watermarked_tile_storage_mac) THEN
        RAISE EXCEPTION 'a Standard document and its tile are served only from committed blobs that left quarantine'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER drive_blob_authorizations_gate BEFORE INSERT OR UPDATE
    ON drive_blob_authorizations
    FOR EACH ROW EXECUTE FUNCTION drive_blob_authorizations_gate();

-- Withdrawal and rejection take an item's gateway row away when it no longer names
-- servable bytes. Deleting the row also removes its access rows (ON DELETE CASCADE), so
-- no grant, issued or new, can reach those bytes. Called by the restricted functions.
-- Lock order is the gateway's (`PgDriveStore::authorize_locked` and the finalize): the
-- access rows first, in key order, then the document row. Without that, the cascade
-- would lock the access rows after the document row and could deadlock with a grant
-- being authorized.
CREATE FUNCTION quarantine_invalidate_gateway(p_tenant uuid, p_workspace uuid, p_item uuid)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM public.drive_blob_authorizations d
         WHERE d.tenant_id = p_tenant
           AND d.workspace_id = p_workspace
           AND d.doc_id = p_item
           AND NOT public.drive_blob_servable(d.tenant_id, d.workspace_id, d.doc_id, d.blob_id,
                                              d.storage_mac, d.watermarked_tile_blob_id,
                                              d.watermarked_tile_storage_mac)
    ) THEN
        RETURN;
    END IF;
    PERFORM 1
       FROM public.drive_access_grants g
      WHERE g.tenant_id = p_tenant
        AND g.workspace_id = p_workspace
        AND g.doc_id = p_item
      ORDER BY g.subject_id
        FOR UPDATE;
    DELETE FROM public.drive_blob_authorizations d
     WHERE d.tenant_id = p_tenant
       AND d.workspace_id = p_workspace
       AND d.doc_id = p_item
       AND NOT public.drive_blob_servable(d.tenant_id, d.workspace_id, d.doc_id, d.blob_id,
                                          d.storage_mac, d.watermarked_tile_blob_id,
                                          d.watermarked_tile_storage_mac);
END
$$;

-- Rate buckets. Subjects are keyed digests; no raw address or identifier is stored.

CREATE TABLE rate_buckets (
    dimension  text COLLATE "C" NOT NULL CHECK (dimension ~ '^[a-z_]{1,40}$'),
    subject    bytea NOT NULL CHECK (octet_length(subject) = 32),
    -- Level in units of 1/60000 token.
    level      bigint NOT NULL CHECK (level >= 0),
    updated_ms bigint NOT NULL CHECK (updated_ms >= 0),
    PRIMARY KEY (dimension, subject)
);

CREATE INDEX rate_buckets_idle_idx ON rate_buckets (updated_ms);

-- Forced, with a single policy for the owner of quota_charge and quota_refund: no
-- runtime role holds any right on this table.
ALTER TABLE rate_buckets ENABLE ROW LEVEL SECURITY;
ALTER TABLE rate_buckets FORCE ROW LEVEL SECURITY;
REVOKE ALL ON rate_buckets FROM PUBLIC;
CREATE POLICY rate_buckets_definer ON rate_buckets TO maktab_intake_definer
    USING (true) WITH CHECK (true);
GRANT SELECT, INSERT, UPDATE, DELETE ON rate_buckets TO maktab_intake_definer;

-- Charge one bucket on the database clock. Returns 0 when paid, otherwise the
-- milliseconds until it could be paid, leaving the bucket unchanged. A caller charges
-- every dimension in one transaction and rolls back unless all of them return 0.
--
-- A bucket refills completely within 60 seconds, so the elapsed time is capped there:
-- the refill cannot overflow however long a bucket sat idle. For the same reason a
-- bucket idle for more than 60 seconds carries no information, and a few of them are
-- removed on every charge, which keeps the table bounded by the subjects seen in the
-- last minute.
CREATE FUNCTION quota_charge(
    p_dimension text,
    p_subject bytea,
    p_cost bigint,
    p_per_minute bigint,
    p_reserved bigint
)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now bigint := public.storage_now_ms();
    v_capacity bigint;
    v_need bigint;
    v_floor bigint;
    v_level bigint;
    v_updated bigint;
BEGIN
    IF p_cost IS NULL OR p_per_minute IS NULL OR p_reserved IS NULL
       OR p_cost < 0 OR p_cost > 1000000000
       OR p_per_minute < 1 OR p_per_minute > 1000000000
       OR p_reserved < 0 OR p_reserved > 1000000000 THEN
        RAISE EXCEPTION 'invalid charge' USING ERRCODE = 'MK409';
    END IF;
    v_capacity := p_per_minute * 60000;
    v_need := p_cost * 60000;
    v_floor := p_reserved * 60000;
    -- The sweep of another charge may remove an idle bucket between the insert and the
    -- lock; the bucket is then simply created again.
    LOOP
        INSERT INTO rate_buckets (dimension, subject, level, updated_ms)
        VALUES (p_dimension, p_subject, v_capacity, v_now)
        ON CONFLICT DO NOTHING;
        SELECT b.level, b.updated_ms INTO v_level, v_updated
          FROM rate_buckets b
         WHERE b.dimension = p_dimension AND b.subject = p_subject
           FOR UPDATE;
        EXIT WHEN FOUND;
    END LOOP;
    -- Authoritative time only moves forward.
    v_level := least(v_capacity,
                     v_level + least(greatest(v_now - v_updated, 0), 60000) * p_per_minute);
    v_updated := greatest(v_now, v_updated);
    DELETE FROM rate_buckets d
     WHERE (d.dimension, d.subject) IN (
               SELECT i.dimension, i.subject
                 FROM rate_buckets i
                WHERE i.updated_ms < v_now - 60000
                  AND (i.dimension, i.subject) <> (p_dimension, p_subject)
                ORDER BY i.updated_ms
                LIMIT 16
                  FOR UPDATE SKIP LOCKED);
    IF v_need + v_floor > v_capacity THEN
        RETURN 60000;
    END IF;
    IF v_level < v_need + v_floor THEN
        UPDATE rate_buckets
           SET level = v_level, updated_ms = v_updated
         WHERE dimension = p_dimension AND subject = p_subject;
        RETURN (v_need + v_floor - v_level + p_per_minute - 1) / p_per_minute;
    END IF;
    UPDATE rate_buckets
       SET level = v_level - v_need, updated_ms = v_updated
     WHERE dimension = p_dimension AND subject = p_subject;
    RETURN 0;
END
$$;

-- Give unused tokens back. A bucket never holds more than its capacity, and a bucket
-- that no longer exists is already full.
CREATE FUNCTION quota_refund(
    p_dimension text,
    p_subject bytea,
    p_cost bigint,
    p_per_minute bigint
)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_cost IS NULL OR p_per_minute IS NULL
       OR p_cost < 0 OR p_cost > 1000000000
       OR p_per_minute < 1 OR p_per_minute > 1000000000 THEN
        RAISE EXCEPTION 'invalid refund' USING ERRCODE = 'MK409';
    END IF;
    UPDATE rate_buckets
       SET level = least(p_per_minute * 60000, level + p_cost * 60000)
     WHERE dimension = p_dimension AND subject = p_subject;
END
$$;

-- Audit chain.

CREATE TABLE audit_head (
    region    text NOT NULL CHECK (region IN ('me-ksa', 'eu', 'us', 'ae')),
    tenant_id uuid NOT NULL,
    seq       bigint NOT NULL CHECK (seq >= 0),
    hash      bytea NOT NULL CHECK (octet_length(hash) = 32),
    PRIMARY KEY (region, tenant_id)
);

CREATE TABLE audit_entries (
    region     text NOT NULL,
    tenant_id  uuid NOT NULL,
    seq        bigint NOT NULL CHECK (seq >= 1),
    prev_hash  bytea NOT NULL CHECK (octet_length(prev_hash) = 32),
    -- Deterministic CBOR of the allowlisted record. No free text.
    event_cbor bytea NOT NULL,
    entry_hash bytea NOT NULL CHECK (octet_length(entry_hash) = 32),
    op_id      uuid NOT NULL,
    event_code text COLLATE "C" NOT NULL CHECK (event_code ~ '^[a-z_]{1,32}$'),
    target_id  uuid NOT NULL,
    time_ms    bigint NOT NULL CHECK (time_ms >= 0),
    -- The remaining fields of the record, as hashed in event_cbor.
    actor_id   uuid NOT NULL,
    outcome    text COLLATE "C" NOT NULL CHECK (outcome IN ('success', 'denied', 'failed')),
    policy_ver integer NOT NULL CHECK (policy_ver >= 0),
    PRIMARY KEY (region, tenant_id, seq),
    -- One logical event is recorded once.
    CONSTRAINT audit_entries_dedup_key UNIQUE (region, tenant_id, op_id, event_code, target_id),
    CONSTRAINT audit_entries_head_fk FOREIGN KEY (region, tenant_id)
        REFERENCES audit_head (region, tenant_id)
);

CREATE TABLE audit_signing_keys (
    region         text NOT NULL,
    kid            text COLLATE "C" NOT NULL CHECK (kid ~ '^[a-z0-9/_-]{1,64}$'),
    public_key     bytea NOT NULL CHECK (octet_length(public_key) = 32),
    valid_from_ms  bigint NOT NULL,
    valid_until_ms bigint,
    PRIMARY KEY (region, kid)
);

CREATE TABLE audit_checkpoints (
    region      text NOT NULL,
    tenant_id   uuid NOT NULL,
    seq         bigint NOT NULL CHECK (seq >= 0),
    hash        bytea NOT NULL CHECK (octet_length(hash) = 32),
    at_ms       bigint NOT NULL,
    kid         text COLLATE "C" NOT NULL,
    signature   bytea NOT NULL CHECK (octet_length(signature) = 64),
    -- Name of the write-once regional archive object. Never a foreign location.
    archive_ref text COLLATE "C" NOT NULL CHECK (archive_ref ~ '^worm://[a-z0-9/._-]{1,200}$'),
    PRIMARY KEY (region, tenant_id, at_ms, seq),
    CONSTRAINT audit_checkpoints_key_fk FOREIGN KEY (region, kid)
        REFERENCES audit_signing_keys (region, kid)
);

-- Approved auditors of a tenant.
CREATE TABLE audit_readers (
    tenant_id uuid NOT NULL,
    actor_id  uuid NOT NULL,
    PRIMARY KEY (tenant_id, actor_id),
    CONSTRAINT audit_readers_member_fk FOREIGN KEY (tenant_id, actor_id)
        REFERENCES org_members (tenant_id, actor_id) ON DELETE CASCADE
);

CREATE FUNCTION audit_reject_change()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION '% rows are append-only', TG_TABLE_NAME USING ERRCODE = 'MK409';
END
$$;

CREATE TRIGGER audit_entries_append_only BEFORE UPDATE OR DELETE ON audit_entries
    FOR EACH ROW EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_checkpoints_append_only BEFORE UPDATE OR DELETE ON audit_checkpoints
    FOR EACH ROW EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_head_no_delete BEFORE DELETE ON audit_head
    FOR EACH ROW EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_signing_keys_no_delete BEFORE DELETE ON audit_signing_keys
    FOR EACH ROW EXECUTE FUNCTION audit_reject_change();
-- TRUNCATE fires no row trigger, so it is refused per statement.
CREATE TRIGGER audit_entries_no_truncate BEFORE TRUNCATE ON audit_entries
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_checkpoints_no_truncate BEFORE TRUNCATE ON audit_checkpoints
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_head_no_truncate BEFORE TRUNCATE ON audit_head
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_signing_keys_no_truncate BEFORE TRUNCATE ON audit_signing_keys
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();

-- A checkpoint key is a fact old signatures are verified against. The only change it
-- allows is its retirement: `valid_until_ms` set once, from NULL.
CREATE FUNCTION audit_signing_keys_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.region, NEW.kid, NEW.public_key, NEW.valid_from_ms)
       IS DISTINCT FROM (OLD.region, OLD.kid, OLD.public_key, OLD.valid_from_ms)
       OR OLD.valid_until_ms IS NOT NULL
       OR NEW.valid_until_ms IS NULL THEN
        RAISE EXCEPTION 'a signing key only ever gets its end of validity, once'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER audit_signing_keys_guard BEFORE UPDATE ON audit_signing_keys
    FOR EACH ROW EXECUTE FUNCTION audit_signing_keys_guard();

-- The head only ever advances by exactly one record.
CREATE FUNCTION audit_head_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.region, NEW.tenant_id) IS DISTINCT FROM (OLD.region, OLD.tenant_id)
       OR NEW.seq <> OLD.seq + 1 THEN
        RAISE EXCEPTION 'the audit head advances one record at a time'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER audit_head_guard BEFORE UPDATE ON audit_head
    FOR EACH ROW EXECUTE FUNCTION audit_head_guard();

-- Shortest-form CBOR head of one item (RFC 8949 deterministic encoding).
CREATE FUNCTION audit_cbor_head(p_major integer, p_value bigint)
RETURNS bytea
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT CASE
        WHEN p_value < 24 THEN
            set_byte('\x00'::bytea, 0, (p_major << 5) | p_value::integer)
        WHEN p_value <= 255 THEN
            set_byte('\x00'::bytea, 0, (p_major << 5) | 24)
            || set_byte('\x00'::bytea, 0, p_value::integer)
        WHEN p_value <= 65535 THEN
            set_byte('\x00'::bytea, 0, (p_major << 5) | 25)
            || substring(int4send(p_value::integer) FROM 3 FOR 2)
        WHEN p_value <= 4294967295 THEN
            set_byte('\x00'::bytea, 0, (p_major << 5) | 26)
            || substring(int8send(p_value) FROM 5 FOR 4)
        ELSE
            set_byte('\x00'::bytea, 0, (p_major << 5) | 27) || int8send(p_value)
    END;
$$;

CREATE FUNCTION audit_cbor_text(p_value text)
RETURNS bytea
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT audit_cbor_head(3, octet_length(convert_to(p_value, 'UTF8'))::bigint)
           || convert_to(p_value, 'UTF8');
$$;

CREATE FUNCTION audit_cbor_bytes(p_value bytea)
RETURNS bytea
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT audit_cbor_head(2, octet_length(p_value)::bigint) || p_value;
$$;

-- CBOR(["maktab.audit.v1", region, tenant, seq, prev32, time_ms, actor_id, event_code,
--       target_id, outcome, policy_ver, op_id]).
CREATE FUNCTION audit_record_cbor(
    p_region text,
    p_tenant uuid,
    p_seq bigint,
    p_prev_hash bytea,
    p_time_ms bigint,
    p_actor uuid,
    p_event_code text,
    p_target uuid,
    p_outcome text,
    p_policy_ver integer,
    p_op_id uuid
)
RETURNS bytea
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT audit_cbor_head(4, 12)
           || audit_cbor_text('maktab.audit.v1')
           || audit_cbor_text(p_region)
           || audit_cbor_bytes(uuid_send(p_tenant))
           || audit_cbor_head(0, p_seq)
           || audit_cbor_bytes(p_prev_hash)
           || audit_cbor_head(0, p_time_ms)
           || audit_cbor_bytes(uuid_send(p_actor))
           || audit_cbor_text(p_event_code)
           || audit_cbor_bytes(uuid_send(p_target))
           || audit_cbor_text(p_outcome)
           || audit_cbor_head(0, p_policy_ver::bigint)
           || audit_cbor_bytes(uuid_send(p_op_id));
$$;

-- Append one record to the chain of a region and tenant. Internal: only the two
-- functions below call it, and they decide the region and the tenant. It locks the
-- head, so concurrent writers queue and produce one contiguous chain, and it stamps the
-- record with the database clock. `o_is_new` is false when the same logical event was
-- already recorded; the original record is then returned.
CREATE FUNCTION audit_append_as(
    p_region text,
    p_tenant uuid,
    p_actor uuid,
    p_event_code text,
    p_target uuid,
    p_outcome text,
    p_policy_ver integer,
    p_op_id uuid,
    OUT o_seq bigint,
    OUT o_prev_hash bytea,
    OUT o_time_ms bigint,
    OUT o_entry_hash bytea,
    OUT o_is_new boolean
)
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_seq bigint;
    v_prev bytea;
    v_cbor bytea;
BEGIN
    IF p_region IS NULL OR p_tenant IS NULL OR p_actor IS NULL OR p_event_code IS NULL
       OR p_target IS NULL OR p_op_id IS NULL OR p_policy_ver IS NULL OR p_policy_ver < 0
       OR p_outcome IS NULL OR p_outcome NOT IN ('success', 'denied', 'failed') THEN
        RAISE EXCEPTION 'invalid audit record' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO audit_head (region, tenant_id, seq, hash)
    VALUES (p_region, p_tenant, 0, decode(repeat('00', 32), 'hex'))
    ON CONFLICT DO NOTHING;
    SELECT h.seq, h.hash INTO v_seq, v_prev
      FROM audit_head h
     WHERE h.region = p_region AND h.tenant_id = p_tenant
       FOR UPDATE;
    SELECT e.seq, e.prev_hash, e.time_ms, e.entry_hash
      INTO o_seq, o_prev_hash, o_time_ms, o_entry_hash
      FROM audit_entries e
     WHERE e.region = p_region
       AND e.tenant_id = p_tenant
       AND e.op_id = p_op_id
       AND e.event_code = p_event_code
       AND e.target_id = p_target;
    IF FOUND THEN
        o_is_new := false;
        RETURN;
    END IF;
    o_seq := v_seq + 1;
    o_prev_hash := v_prev;
    -- Read after the head lock: records of one chain are stamped in the order they are
    -- appended.
    o_time_ms := public.storage_now_ms();
    v_cbor := public.audit_record_cbor(p_region, p_tenant, o_seq, v_prev, o_time_ms, p_actor,
                                       p_event_code, p_target, p_outcome, p_policy_ver,
                                       p_op_id);
    o_entry_hash := sha256(v_cbor);
    o_is_new := true;
    INSERT INTO audit_entries (region, tenant_id, seq, prev_hash, event_cbor, entry_hash,
                               op_id, event_code, target_id, time_ms, actor_id, outcome,
                               policy_ver)
    VALUES (p_region, p_tenant, o_seq, v_prev, v_cbor, o_entry_hash, p_op_id, p_event_code,
            p_target, o_time_ms, p_actor, p_outcome, p_policy_ver);
    UPDATE audit_head
       SET seq = o_seq, hash = o_entry_hash
     WHERE region = p_region AND tenant_id = p_tenant;
END
$$;

-- The single append path of the services. The region is the one the transaction is
-- bound to, never a parameter. A tenant chain is written only under that tenant's
-- scope; the nil tenant is the pre-auth partition.
CREATE FUNCTION audit_append(
    p_tenant uuid,
    p_actor uuid,
    p_event_code text,
    p_target uuid,
    p_outcome text,
    p_policy_ver integer,
    p_op_id uuid,
    OUT o_seq bigint,
    OUT o_prev_hash bytea,
    OUT o_time_ms bigint,
    OUT o_entry_hash bytea,
    OUT o_is_new boolean
)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_nil constant uuid := '00000000-0000-0000-0000-000000000000';
    v_region text := public.storage_region();
BEGIN
    IF v_region IS NULL THEN
        RAISE EXCEPTION 'no region scope' USING ERRCODE = 'MK401';
    END IF;
    IF p_tenant IS NULL
       OR (p_tenant <> v_nil AND p_tenant IS DISTINCT FROM public.storage_tenant()) THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT a.o_seq, a.o_prev_hash, a.o_time_ms, a.o_entry_hash, a.o_is_new
      INTO o_seq, o_prev_hash, o_time_ms, o_entry_hash, o_is_new
      FROM public.audit_append_as(v_region, p_tenant, p_actor, p_event_code, p_target,
                                  p_outcome, p_policy_ver, p_op_id) a;
END
$$;

-- The chain event of each code the gateway and Drive sharing write to
-- drive_audit_events: exact values, no pattern. A code missing here is refused, so a new
-- one cannot reach the chain under a guessed meaning.
CREATE FUNCTION drive_audit_event_code(p_code text)
RETURNS text
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT CASE p_code
        -- The R2 blob gateway (0301).
        WHEN 'drive.blob_grant' THEN 'access'
        WHEN 'drive.blob_authorize' THEN 'access'
        WHEN 'drive.blob_finalize' THEN 'access'
        WHEN 'drive.blob_commit' THEN 'access'
        WHEN 'drive.blob_reconcile' THEN 'access'
        WHEN 'drive.blob_revoke' THEN 'revocation'
        WHEN 'drive.epoch_reconcile' THEN 'revocation'
        -- Drive sharing (0602): `share.` and drive::acl::ShareAuditEvent::as_str.
        WHEN 'share.grant.put' THEN 'acl_change'
        WHEN 'share.grant.delete' THEN 'acl_change'
        WHEN 'share.boundary.set' THEN 'acl_change'
        WHEN 'share.transfer.offer' THEN 'acl_change'
        WHEN 'share.transfer.accept' THEN 'acl_change'
        WHEN 'share.transfer.cancel' THEN 'acl_change'
        WHEN 'share.link.create' THEN 'acl_change'
        WHEN 'share.link.patch' THEN 'acl_change'
        WHEN 'share.invite.accept' THEN 'acl_change'
        WHEN 'share.invite.cancel' THEN 'acl_change'
        WHEN 'share.link.revoke' THEN 'revocation'
        WHEN 'share.passcode.lockout' THEN 'access_denied'
        WHEN 'share.otp.lockout' THEN 'access_denied'
        WHEN 'share.link.ceiling' THEN 'access_denied'
    END;
$$;

-- The R2 gateway (0301_drive_blob_grants.sql) keeps its own trail with the generation
-- and epoch of every decision. Each of its rows is also appended here, so one chain per
-- region and tenant covers the whole product and one checkpoint signs it. The gateway
-- row names its region and tenant, and its own hash identifies the event.
--
-- Lock order: the writer of drive_audit_events holds the per-tenant drive advisory lock
-- (`PgDriveStore::append_audit_tx`) and then this trigger takes the audit head row lock
-- in audit_append_as. Nothing that holds an audit head lock ever writes
-- drive_audit_events, takes the drive advisory lock or locks another existing row:
-- audit_append_as writes only audit_head and audit_entries, no trigger on those tables
-- writes anywhere else, and every function of this migration that appends does so after
-- its last row lock.
CREATE FUNCTION drive_audit_fold()
RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_event text := public.drive_audit_event_code(NEW.event_code);
BEGIN
    IF v_event IS NULL THEN
        RAISE EXCEPTION 'unknown gateway audit code' USING ERRCODE = 'MK409';
    END IF;
    PERFORM public.audit_append_as(
        NEW.region,
        NEW.tenant_id,
        NEW.actor_id,
        v_event,
        NEW.doc_id,
        CASE WHEN v_event = 'access_denied' THEN 'denied' ELSE 'success' END,
        1,
        substring(NEW.entry_hash FROM 1 FOR 32)::uuid);
    RETURN NULL;
END
$$;

CREATE TRIGGER drive_audit_fold AFTER INSERT ON drive_audit_events
    FOR EACH ROW EXECUTE FUNCTION drive_audit_fold();

-- Record a signed checkpoint of the current or an earlier head of a chain of the bound
-- region. The signature itself is verified by the service and by the independent
-- verifier, not by the database. A checkpoint cannot be dated ahead of the database
-- clock.
CREATE FUNCTION audit_record_checkpoint(
    p_tenant uuid,
    p_seq bigint,
    p_hash bytea,
    p_at_ms bigint,
    p_kid text,
    p_signature bytea,
    p_archive_ref text
)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_region text := public.storage_region();
    v_hash bytea;
BEGIN
    IF v_region IS NULL THEN
        RAISE EXCEPTION 'no region scope' USING ERRCODE = 'MK401';
    END IF;
    IF p_at_ms IS NULL OR p_at_ms > public.storage_now_ms() + 5000 THEN
        RAISE EXCEPTION 'checkpoint time is ahead of the clock' USING ERRCODE = 'MK409';
    END IF;
    IF p_seq = 0 THEN
        v_hash := decode(repeat('00', 32), 'hex');
    ELSE
        SELECT e.entry_hash INTO v_hash
          FROM audit_entries e
         WHERE e.region = v_region AND e.tenant_id = p_tenant AND e.seq = p_seq;
    END IF;
    IF v_hash IS NULL OR v_hash <> p_hash THEN
        RAISE EXCEPTION 'checkpoint does not match the chain' USING ERRCODE = 'MK409';
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM audit_signing_keys k
         WHERE k.region = v_region
           AND k.kid = p_kid
           AND k.valid_from_ms <= p_at_ms
           AND (k.valid_until_ms IS NULL OR p_at_ms < k.valid_until_ms)
    ) THEN
        RAISE EXCEPTION 'signing key is not valid at the checkpoint time'
            USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO audit_checkpoints (region, tenant_id, seq, hash, at_ms, kid, signature,
                                   archive_ref)
    VALUES (v_region, p_tenant, p_seq, p_hash, p_at_ms, p_kid, p_signature, p_archive_ref);
END
$$;

-- Whether the newest checkpoint of the bound tenant's chain in the bound region is older
-- than two minutes on the database clock. A chain without a checkpoint is measured from
-- its first record. Sensitive writes freeze while true. It answers for the bound tenant
-- only, so no caller learns anything about another tenant's chain.
CREATE FUNCTION audit_is_stale()
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT coalesce(
        public.storage_now_ms() - coalesce(
            (SELECT max(c.at_ms)
               FROM audit_checkpoints c
              WHERE c.region = public.storage_region()
                AND c.tenant_id = public.storage_tenant()),
            (SELECT min(e.time_ms)
               FROM audit_entries e
              WHERE e.region = public.storage_region()
                AND e.tenant_id = public.storage_tenant())
        ) > 120000,
        false
    );
$$;

-- An approved auditor of the scoped tenant may read that tenant's chain. The service
-- additionally requires multi-factor authentication.
CREATE FUNCTION audit_reader_approved()
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (
        SELECT 1
          FROM audit_readers r
         WHERE r.tenant_id = public.storage_tenant() AND r.actor_id = public.storage_actor()
    );
$$;

-- The one way an auditor reads chain records. The read itself is appended to the same
-- chain first, as `audit_read` by the reading auditor with the caller's operation id,
-- in the same transaction: a read that is not recorded returns nothing. An auditor has
-- no direct SELECT on audit_entries. Records from `p_from_seq` on, at most `p_limit`
-- (1 to 1000), of the bound tenant in the bound region.
CREATE FUNCTION audit_read_entries(p_from_seq bigint, p_limit integer, p_op_id uuid)
RETURNS TABLE (
    seq bigint,
    prev_hash bytea,
    entry_hash bytea,
    event_cbor bytea,
    time_ms bigint,
    actor_id uuid,
    event_code text,
    target_id uuid,
    outcome text,
    policy_ver integer,
    op_id uuid
)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_region text := public.storage_region();
    v_tenant uuid := public.storage_tenant();
    v_actor uuid := public.storage_actor();
BEGIN
    IF v_region IS NULL OR v_tenant IS NULL OR v_actor IS NULL THEN
        RAISE EXCEPTION 'no audit reader scope' USING ERRCODE = 'MK401';
    END IF;
    IF NOT public.audit_reader_approved() THEN
        RAISE EXCEPTION 'not an approved auditor of this tenant' USING ERRCODE = 'MK404';
    END IF;
    IF p_op_id IS NULL THEN
        RAISE EXCEPTION 'a read needs its operation id' USING ERRCODE = 'MK409';
    END IF;
    PERFORM public.audit_append_as(v_region, v_tenant, v_actor, 'audit_read', v_tenant,
                                   'success', 1, p_op_id);
    RETURN QUERY
        SELECT e.seq, e.prev_hash, e.entry_hash, e.event_cbor, e.time_ms, e.actor_id,
               e.event_code, e.target_id, e.outcome, e.policy_ver, e.op_id
          FROM audit_entries e
         WHERE e.region = v_region
           AND e.tenant_id = v_tenant
           AND e.seq >= coalesce(p_from_seq, 1)
         ORDER BY e.seq
         LIMIT greatest(least(coalesce(p_limit, 0), 1000), 0);
END
$$;

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['audit_head', 'audit_entries', 'audit_checkpoints',
                             'audit_signing_keys', 'audit_readers'] LOOP
        -- Forced: even the owner of the tables is held to the policies. The audit
        -- functions run as maktab_audit_definer, which reads every chain because it
        -- appends to the one its caller is bound to and folds the gateway's rows in.
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', t);
        EXECUTE format(
            'CREATE POLICY %I ON %I TO maktab_audit_definer USING (true) WITH CHECK (true)',
            t || '_definer', t);
    END LOOP;
END
$$;

GRANT SELECT, INSERT, UPDATE ON audit_head TO maktab_audit_definer;
GRANT SELECT, INSERT ON audit_entries, audit_checkpoints TO maktab_audit_definer;
GRANT SELECT ON audit_signing_keys, audit_readers TO maktab_audit_definer;

-- Auditors: the bound tenant, in the bound region, once approved.
CREATE POLICY audit_head_reader ON audit_head FOR SELECT TO maktab_auditor
    USING (tenant_id = storage_tenant() AND region = storage_region()
           AND audit_reader_approved());
-- Auditors read records only through audit_read_entries, which records the read.
CREATE POLICY audit_checkpoints_reader ON audit_checkpoints FOR SELECT TO maktab_auditor
    USING (tenant_id = storage_tenant() AND region = storage_region()
           AND audit_reader_approved());
-- The checkpoint signer: every chain of the bound region, read only.
CREATE POLICY audit_head_signer ON audit_head FOR SELECT TO maktab_audit_signer
    USING (region = storage_region());
CREATE POLICY audit_entries_signer ON audit_entries FOR SELECT TO maktab_audit_signer
    USING (region = storage_region());
CREATE POLICY audit_checkpoints_signer ON audit_checkpoints FOR SELECT TO maktab_audit_signer
    USING (region = storage_region());
CREATE POLICY audit_signing_keys_reader ON audit_signing_keys FOR SELECT
    TO maktab_auditor, maktab_audit_signer USING (true);

GRANT SELECT ON audit_head, audit_checkpoints, audit_signing_keys
    TO maktab_auditor, maktab_audit_signer;
GRANT SELECT ON audit_entries TO maktab_audit_signer;

-- Grants.

REVOKE ALL ON FUNCTION
    storage_tenant(),
    storage_region(),
    storage_region_bound(),
    storage_now_ms(),
    upload_transition_allowed(text, text),
    quarantine_uploads_guard(),
    quarantine_scope(),
    quarantine_tenant_lock(uuid, text),
    quarantine_unfinished(uuid),
    quarantine_live_jobs(uuid),
    quarantine_active_jobs(),
    quarantine_enqueue(uuid, uuid, text, uuid),
    quarantine_settle(uuid, uuid, uuid, text),
    quarantine_holds_lease(uuid, uuid, uuid, timestamptz),
    quarantine_head(uuid, uuid, uuid),
    quarantine_reserve(uuid, uuid, text, bigint, bigint, bytea, bytea, bigint, uuid, uuid),
    quarantine_receive(uuid),
    quarantine_stage(uuid, bigint, uuid, bytea, bytea, bytea),
    quarantine_lease(uuid, integer, uuid),
    quarantine_complete(uuid, uuid, text, text),
    quarantine_reject(uuid, uuid, text, text),
    quarantine_expire(uuid),
    quarantine_publish(uuid, uuid, smallint, bytea, uuid, uuid, integer, bytea, bytea, bytea,
        bigint),
    quarantine_withdraw_orphans(integer),
    versions_quarantine_gate(),
    uploads_commit_gate(),
    drive_blob_servable(uuid, uuid, uuid, bytea, bytea, bytea, bytea),
    drive_blob_authorizations_gate(),
    quarantine_invalidate_gateway(uuid, uuid, uuid),
    quarantine_lease_derive(uuid, uuid),
    quarantine_register_tile(uuid, uuid, smallint, bytea, uuid, uuid, integer, bytea, bytea,
        bigint, bytea),
    quarantine_finish_derive(uuid, uuid),
    quota_charge(text, bytea, bigint, bigint, bigint),
    quota_refund(text, bytea, bigint, bigint),
    audit_reject_change(),
    audit_signing_keys_guard(),
    audit_head_guard(),
    audit_append_as(text, uuid, uuid, text, uuid, text, integer, uuid),
    audit_append(uuid, uuid, text, uuid, text, integer, uuid),
    drive_audit_event_code(text),
    drive_audit_fold(),
    audit_record_checkpoint(uuid, bigint, bytea, bigint, text, bytea, text),
    audit_is_stale(),
    audit_reader_approved(),
    audit_read_entries(bigint, integer, uuid)
FROM PUBLIC;

-- What the intake functions read and write on the Drive tables, still filtered by the
-- Drive scope policies, which apply to every role. Locking a row needs an UPDATE right
-- on one of its columns.
GRANT USAGE ON TYPE encryption_mode TO maktab_intake_definer;
GRANT SELECT ON workspaces, drive_items, versions, uploads, blobs, outbox
    TO maktab_intake_definer;
GRANT UPDATE (used_bytes, reserved_bytes) ON workspaces TO maktab_intake_definer;
GRANT UPDATE (reserved) ON uploads TO maktab_intake_definer;
GRANT INSERT ON blobs, outbox TO maktab_intake_definer;
GRANT UPDATE (state) ON blobs TO maktab_intake_definer;
GRANT UPDATE (attempts, due_at, done_at, dead_at, lease_id, lease_until) ON outbox
    TO maktab_intake_definer;
-- Only the scanner/render worker makes tiles (quarantine_register_tile): the request role
-- never inserts a `tile` blob, whatever else its policies allow.
CREATE POLICY blobs_no_request_tiles ON blobs AS RESTRICTIVE FOR INSERT TO maktab_drive_app
    WITH CHECK (purpose <> 'tile');
-- Withdrawal and rejection remove a gateway row that no longer names servable bytes.
GRANT SELECT, DELETE ON drive_blob_authorizations TO maktab_intake_definer;
CREATE POLICY drive_blob_auth_intake ON drive_blob_authorizations TO maktab_intake_definer
    USING (drive_scope(tenant_id, workspace_id));
-- ... after locking its access rows, in the gateway's lock order. The lock needs an
-- UPDATE right on one column and an UPDATE policy; that policy admits no new row, so
-- nothing can ever be written.
GRANT SELECT (tenant_id, workspace_id, doc_id, subject_id) ON drive_access_grants
    TO maktab_intake_definer;
GRANT UPDATE (updated_at) ON drive_access_grants TO maktab_intake_definer;
CREATE POLICY drive_access_grants_intake ON drive_access_grants FOR SELECT
    TO maktab_intake_definer USING (drive_scope(tenant_id, workspace_id));
CREATE POLICY drive_access_grants_intake_lock ON drive_access_grants FOR UPDATE
    TO maktab_intake_definer USING (drive_scope(tenant_id, workspace_id)) WITH CHECK (false);
GRANT EXECUTE ON FUNCTION
    drive_scope(uuid, uuid),
    drive_blob_servable(uuid, uuid, uuid, bytea, bytea, bytea, bytea),
    quarantine_invalidate_gateway(uuid, uuid, uuid),
    storage_actor(),
    storage_require_scope(),
    storage_tenant(),
    storage_now_ms(),
    upload_transition_allowed(text, text),
    quarantine_scope(),
    quarantine_tenant_lock(uuid, text),
    quarantine_unfinished(uuid),
    quarantine_live_jobs(uuid),
    quarantine_enqueue(uuid, uuid, text, uuid),
    quarantine_settle(uuid, uuid, uuid, text),
    quarantine_holds_lease(uuid, uuid, uuid, timestamptz),
    quarantine_head(uuid, uuid, uuid),
    audit_append(uuid, uuid, text, uuid, text, integer, uuid)
TO maktab_intake_definer;

GRANT EXECUTE ON FUNCTION
    storage_tenant(),
    storage_actor(),
    storage_region(),
    storage_now_ms(),
    audit_append_as(text, uuid, uuid, text, uuid, text, integer, uuid),
    drive_audit_event_code(text),
    audit_reader_approved()
TO maktab_audit_definer;

-- Row-level policies read the bound scope as the calling role.
GRANT EXECUTE ON FUNCTION storage_tenant(), storage_region()
    TO maktab_drive_app, maktab_worker, maktab_auditor, maktab_audit_signer;
GRANT EXECUTE ON FUNCTION storage_region_bound() TO maktab_drive_app, maktab_worker;
GRANT EXECUTE ON FUNCTION storage_actor() TO maktab_auditor;

-- The request role drives an upload through the restricted functions and nothing else.
-- It receives the untrusted bytes, so it never leases, judges or publishes them: those
-- belong to the scanner worker below. It may still reject its own upload while
-- receiving (quarantine_reject without a job).
GRANT EXECUTE ON FUNCTION
    quarantine_reserve(uuid, uuid, text, bigint, bigint, bytea, bytea, bigint, uuid, uuid),
    quarantine_receive(uuid),
    quarantine_stage(uuid, bigint, uuid, bytea, bytea, bytea),
    quarantine_reject(uuid, uuid, text, text),
    quarantine_expire(uuid),
    quarantine_withdraw_orphans(integer),
    quarantine_active_jobs(),
    quarantine_head(uuid, uuid, uuid),
    quota_charge(text, bytea, bigint, bigint, bigint),
    quota_refund(text, bytea, bigint, bigint),
    audit_append(uuid, uuid, text, uuid, text, integer, uuid),
    audit_is_stale(),
    drive_blob_servable(uuid, uuid, uuid, bytea, bytea, bytea, bytea)
TO maktab_drive_app;

-- The scanner worker takes the job lease, records the verdict, rejects, publishes and
-- registers the tiles it renders from published originals. Nothing else: every step is
-- a restricted function that checks the bound scope (and, for a job, the live lease),
-- so it reads and writes no table directly.
GRANT EXECUTE ON FUNCTION
    quarantine_lease(uuid, integer, uuid),
    quarantine_complete(uuid, uuid, text, text),
    quarantine_reject(uuid, uuid, text, text),
    quarantine_publish(uuid, uuid, smallint, bytea, uuid, uuid, integer, bytea, bytea, bytea,
        bigint),
    quarantine_lease_derive(uuid, uuid),
    quarantine_register_tile(uuid, uuid, smallint, bytea, uuid, uuid, integer, bytea, bytea,
        bigint, bytea),
    quarantine_finish_derive(uuid, uuid)
TO maktab_scanner;

-- The purge role expires stale uploads and takes back orphaned publications.
GRANT EXECUTE ON FUNCTION quarantine_expire(uuid), quarantine_withdraw_orphans(integer)
    TO maktab_drive_purge;

GRANT EXECUTE ON FUNCTION
    audit_record_checkpoint(uuid, bigint, bytea, bigint, text, bytea, text)
TO maktab_audit_signer;

GRANT EXECUTE ON FUNCTION audit_reader_approved(), audit_read_entries(bigint, integer, uuid)
    TO maktab_auditor;

-- The restricted functions run as their owner, under the policies written for it.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_intake_definer, maktab_audit_definer TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
        GRANT CREATE ON SCHEMA public TO maktab_intake_definer, maktab_audit_definer;
    END IF;
END
$$;

ALTER FUNCTION
    quarantine_reserve(uuid, uuid, text, bigint, bigint, bytea, bytea, bigint, uuid, uuid)
    OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_receive(uuid) OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_stage(uuid, bigint, uuid, bytea, bytea, bytea)
    OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_lease(uuid, integer, uuid) OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_complete(uuid, uuid, text, text) OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_reject(uuid, uuid, text, text) OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_expire(uuid) OWNER TO maktab_intake_definer;
ALTER FUNCTION
    quarantine_publish(uuid, uuid, smallint, bytea, uuid, uuid, integer, bytea, bytea, bytea,
        bigint)
    OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_withdraw_orphans(integer) OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_lease_derive(uuid, uuid) OWNER TO maktab_intake_definer;
ALTER FUNCTION
    quarantine_register_tile(uuid, uuid, smallint, bytea, uuid, uuid, integer, bytea, bytea,
        bigint, bytea)
    OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_finish_derive(uuid, uuid) OWNER TO maktab_intake_definer;
ALTER FUNCTION quarantine_active_jobs() OWNER TO maktab_intake_definer;
ALTER FUNCTION quota_charge(text, bytea, bigint, bigint, bigint) OWNER TO maktab_intake_definer;
ALTER FUNCTION quota_refund(text, bytea, bigint, bigint) OWNER TO maktab_intake_definer;

ALTER FUNCTION audit_append(uuid, uuid, text, uuid, text, integer, uuid)
    OWNER TO maktab_audit_definer;
ALTER FUNCTION drive_audit_fold() OWNER TO maktab_audit_definer;
ALTER FUNCTION audit_record_checkpoint(uuid, bigint, bytea, bigint, text, bytea, text)
    OWNER TO maktab_audit_definer;
ALTER FUNCTION audit_is_stale() OWNER TO maktab_audit_definer;
ALTER FUNCTION audit_reader_approved() OWNER TO maktab_audit_definer;
ALTER FUNCTION audit_read_entries(bigint, integer, uuid) OWNER TO maktab_audit_definer;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_intake_definer, maktab_audit_definer;
        EXECUTE format(
            'REVOKE maktab_intake_definer, maktab_audit_definer FROM %I GRANTED BY %I',
            current_user, current_user
        );
    END IF;
END
$$;

COMMIT;

-- 0604_quarantine_audit.sql - S04-05 upload quarantine, parse jobs, upload_outbox, rate buckets
-- and the hash-chained audit log, on the Drive schema.
--
-- Applied independently in every regional database after 0601_drive.sql and
-- 0603_storage.sql. Nothing here is replicated across regions.
--
-- * NOTE: like 0601_drive.sql this MUST run as a superuser, never as a runtime login
--   role. It verifies cluster service roles and creates SECURITY DEFINER functions.
-- * Uploads run under the Drive request role (`maktab_drive_app`) with the Drive
--   transaction binding: `SET LOCAL ROLE`, a pinned `search_path`, and
--   `maktab.tenant_id`, `maktab.workspace_id`, `maktab.region` and `maktab.actor_id` set
--   through parameterized `pg_catalog.set_config(..., true)`. Nothing is granted to the
--   identity role.
-- * quarantine_uploads, upload_keys, parse_jobs and upload_outbox ENABLE and FORCE
--   row-level security. Intake limits are per tenant, so these rows are scoped to the
--   bound tenant, and they are visible only while the bound workspace exists in the bound
--   region. An upload references its item INCLUDING the Standard mode
--   (`drive_items.encryption_mode`), so a Vault item can never satisfy the reference and
--   never enters the pipeline.
-- * Publishing a clean upload promotes its validated original into `blobs`, the same
--   table Drive reads. There is no second version table: the head of the item advances
--   when Drive commits the version together with its derived parts. Until then the
--   published upload counts as the head for intake, and at most one upload is ever
--   published for one item and version.
-- * Upload state moves only along the intake state machine, by compare-and-swap. A
--   terminal state never changes. There is one live lease per upload and profile, at
--   most two live leases and 32 unfinished quarantine_uploads per tenant.
-- * The declared length is stored before any byte is staged; a quarantined upload must
--   carry exactly that many bytes.
-- * upload_outbox rows hold opaque pointers only.
-- * The audit tables are append-only. audit_append is the single write path: it locks
--   the head, allocates the next gap-free sequence, computes the deterministic CBOR and
--   SHA-256 record hash in the database and deduplicates one logical event. No role has
--   INSERT, UPDATE or DELETE on the audit tables, and updates and deletes are refused by
--   trigger even for the owner. Reads are limited to approved auditors of the tenant.
--
-- Restricted functions raise SQLSTATE MK401 (no scope), MK404 (not found), MK409
-- (conflict or immutable), MK412 (stale head), MK422 (length mismatch) and MK429 (queue
-- or job limit).

BEGIN;

-- Auditor and checkpoint-signer service roles, verified the same way 0601_drive.sql
-- verifies the Drive roles. Roles are cluster wide, so concurrent migrations may race on
-- creation.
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
    FOREACH r IN ARRAY ARRAY['maktab_auditor', 'maktab_audit_signer'] LOOP
        BEGIN
            EXECUTE format(
                'CREATE ROLE %I NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION',
                r
            );
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END;

        SELECT oid, rolsuper, rolbypassrls, rolcanlogin, rolcreaterole, rolcreatedb, rolreplication
          INTO v_oid, v_super, v_bypass, v_login, v_createrole, v_createdb, v_replication
          FROM pg_catalog.pg_roles
         WHERE rolname = r;

        IF v_oid IS NULL OR v_super OR v_bypass OR v_login
           OR v_createrole OR v_createdb OR v_replication THEN
            RAISE EXCEPTION 'audit service role % must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
             WHERE m.member = v_oid
        ) THEN
            RAISE EXCEPTION 'audit service role % must not belong to other roles', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
              JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
             WHERE m.roleid = v_oid
               AND (mr.rolsuper OR mr.rolbypassrls OR mr.rolinherit OR m.inherit_option)
        ) THEN
            RAISE EXCEPTION 'audit service role % has unexpected privileged or inheriting member', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m1
              JOIN pg_catalog.pg_auth_members m2
                ON m2.member = m1.member AND m2.roleid <> m1.roleid
              JOIN pg_catalog.pg_roles g2 ON g2.oid = m2.roleid
             WHERE m1.roleid = v_oid
               AND g2.rolname IN ('maktab_drive_app', 'maktab_drive_purge', 'maktab_drive_admin',
                                  'maktab_worker', 'maktab_indexer', 'maktab_auditor',
                                  'maktab_audit_signer')
        ) THEN
            RAISE EXCEPTION 'audit service role % shares a login member with another service role', r;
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
            RAISE EXCEPTION 'audit service role % must not own the database or any object in it', r;
        END IF;
    END LOOP;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_auditor, maktab_audit_signer;

-- Transaction-local tenant. NULL when unbound.
CREATE FUNCTION storage_tenant()
RETURNS uuid
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid;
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

-- Upload intake.

CREATE TABLE quarantine_uploads (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    item_id         uuid NOT NULL,
    -- Standard only: a Vault item cannot satisfy quarantine_uploads_item_fk.
    encryption_mode encryption_mode NOT NULL DEFAULT 'standard'
                    CHECK (encryption_mode = 'standard'),
    version         bigint NOT NULL CHECK (version >= 1),
    upload_id       uuid NOT NULL,
    actor_id        uuid NOT NULL,
    state           text NOT NULL DEFAULT 'reserved' CHECK (state IN (
                        'reserved', 'receiving', 'quarantined', 'scanning', 'clean',
                        'published', 'rejected', 'expired')),
    engine          text NOT NULL CHECK (engine IN (
                        'wathaeq', 'nosos', 'jadawel', 'shara2e7', 'rosoom')),
    declared_bytes  bigint NOT NULL,
    actual_bytes    bigint,
    dek_id          uuid NOT NULL,
    staging_salt    bytea CHECK (staging_salt IS NULL OR octet_length(staging_salt) = 32),
    staging_ref     bytea CHECK (staging_ref IS NULL OR octet_length(staging_ref) = 32),
    sealed_digest   bytea CHECK (sealed_digest IS NULL OR octet_length(sealed_digest) = 32),
    final_ref       bytea CHECK (final_ref IS NULL OR octet_length(final_ref) = 32),
    -- `workspaces.acl_epoch` the reservation was authorized under.
    acl_epoch       bigint NOT NULL CHECK (acl_epoch >= 1),
    request_id      uuid NOT NULL,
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
    -- Purging the item removes its upload records with it.
    CONSTRAINT quarantine_uploads_item_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES drive_items (tenant_id, workspace_id, item_id, encryption_mode)
        ON DELETE CASCADE,
    CONSTRAINT quarantine_uploads_key_fk FOREIGN KEY (tenant_id, workspace_id, dek_id)
        REFERENCES workspace_keys (tenant_id, workspace_id, dek_id) ON DELETE RESTRICT,
    CONSTRAINT quarantine_uploads_member_fk FOREIGN KEY (tenant_id, actor_id)
        REFERENCES org_members (tenant_id, actor_id) ON DELETE RESTRICT,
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
        state NOT IN ('quarantined', 'scanning', 'clean', 'published')
        OR (actual_bytes = declared_bytes AND staging_salt IS NOT NULL
            AND staging_ref IS NOT NULL AND sealed_digest IS NOT NULL)),
    CONSTRAINT quarantine_uploads_clean_shape CHECK (
        state NOT IN ('clean', 'published') OR verdict = 'complete')
);

CREATE INDEX quarantine_uploads_queue_idx ON quarantine_uploads (state, expires_at);

-- Exactly one publication per item and version.
CREATE UNIQUE INDEX quarantine_uploads_one_published
    ON quarantine_uploads (tenant_id, workspace_id, item_id, version)
    WHERE state = 'published';

CREATE TABLE upload_keys (
    tenant_id      uuid NOT NULL,
    actor_id       uuid NOT NULL,
    key_digest     bytea NOT NULL CHECK (octet_length(key_digest) = 32),
    request_digest bytea NOT NULL CHECK (octet_length(request_digest) = 32),
    upload_id      uuid NOT NULL,
    PRIMARY KEY (tenant_id, actor_id, key_digest),
    CONSTRAINT upload_keys_upload_fk FOREIGN KEY (tenant_id, upload_id)
        REFERENCES quarantine_uploads (tenant_id, upload_id) ON DELETE CASCADE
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

-- One live lease per upload and profile.
CREATE UNIQUE INDEX parse_jobs_one_live
    ON parse_jobs (tenant_id, upload_id, profile_ver) WHERE released_at IS NULL;

CREATE TABLE upload_outbox (
    tenant_id   uuid NOT NULL,
    op_id       uuid NOT NULL,
    kind        text NOT NULL CHECK (kind IN ('scan', 'derive')),
    -- Opaque pointer (an upload identifier). Never a name, a path or content.
    payload_ref uuid NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, op_id, kind)
);

-- Legal edges of the intake state machine.
CREATE FUNCTION upload_transition_allowed(p_from text, p_to text)
RETURNS boolean
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT CASE p_from
        WHEN 'reserved' THEN p_to IN ('receiving', 'expired')
        WHEN 'receiving' THEN p_to IN ('quarantined', 'rejected', 'expired')
        WHEN 'quarantined' THEN p_to IN ('scanning', 'expired')
        WHEN 'scanning' THEN p_to IN ('clean', 'rejected', 'quarantined', 'expired')
        WHEN 'clean' THEN p_to IN ('published', 'rejected', 'expired')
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
        IF NEW.state <> 'reserved' OR NEW.attempts <> 0 THEN
            RAISE EXCEPTION 'an upload starts reserved' USING ERRCODE = 'MK409';
        END IF;
        RETURN NEW;
    END IF;
    IF (NEW.tenant_id, NEW.workspace_id, NEW.item_id, NEW.encryption_mode, NEW.version,
        NEW.upload_id, NEW.actor_id, NEW.engine, NEW.declared_bytes, NEW.dek_id, NEW.op_id)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.item_id, OLD.encryption_mode, OLD.version,
        OLD.upload_id, OLD.actor_id, OLD.engine, OLD.declared_bytes, OLD.dek_id, OLD.op_id)
    THEN
        RAISE EXCEPTION 'upload identity is immutable' USING ERRCODE = 'MK409';
    END IF;
    IF OLD.state IN ('published', 'rejected', 'expired') THEN
        RAISE EXCEPTION 'a finished upload never changes' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.state <> OLD.state
       AND NOT public.upload_transition_allowed(OLD.state, NEW.state) THEN
        RAISE EXCEPTION 'upload state transition is not allowed' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.attempts < OLD.attempts THEN
        RAISE EXCEPTION 'attempts never decrease' USING ERRCODE = 'MK409';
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
    FOREACH t IN ARRAY ARRAY['quarantine_uploads', 'upload_keys', 'parse_jobs', 'upload_outbox'] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format(
            'CREATE POLICY %I ON %I TO maktab_drive_app, maktab_worker '
            'USING (tenant_id = storage_tenant() AND storage_region_bound()) '
            'WITH CHECK (tenant_id = storage_tenant() AND storage_region_bound())',
            t || '_tenant', t);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', t);
    END LOOP;
END
$$;

GRANT SELECT, INSERT ON quarantine_uploads, upload_keys, parse_jobs, upload_outbox
    TO maktab_drive_app;
GRANT UPDATE (state, actual_bytes, staging_salt, staging_ref, sealed_digest, final_ref,
              attempts, verdict, reason) ON quarantine_uploads TO maktab_drive_app;
GRANT UPDATE (verdict, released_at) ON parse_jobs TO maktab_drive_app;
-- Workers read scoped rows only. Every state change goes through the request role
-- after the supervisor rechecked authorization.
GRANT SELECT ON quarantine_uploads, parse_jobs TO maktab_worker;

-- The intake head of a Standard file: the sequence number of its current Drive version or
-- the highest published upload version, whichever is later; 0 before the first one and
-- NULL when there is no such item. Locks the item row against a concurrent purge.
CREATE FUNCTION quarantine_head(p_tenant uuid, p_workspace uuid, p_item uuid)
RETURNS bigint
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_head_id uuid;
    v_seq bigint;
    v_published bigint;
BEGIN
    SELECT i.head_id INTO v_head_id
      FROM drive_items i
     WHERE i.tenant_id = p_tenant
       AND i.workspace_id = p_workspace
       AND i.item_id = p_item
       AND i.encryption_mode = 'standard'
       AND i.kind <> 'folder'
       FOR SHARE;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    SELECT v.seq INTO v_seq
      FROM versions v
     WHERE v.tenant_id = p_tenant
       AND v.workspace_id = p_workspace
       AND v.item_id = p_item
       AND v.version_id = v_head_id;
    SELECT max(u.version) INTO v_published
      FROM quarantine_uploads u
     WHERE u.tenant_id = p_tenant
       AND u.workspace_id = p_workspace
       AND u.item_id = p_item
       AND u.state = 'published';
    RETURN greatest(coalesce(v_seq, 0), coalesce(v_published, 0));
END
$$;

-- Reserve an upload. Returns the upload identifier: the new one, or the original when
-- the same key and request were already applied.
CREATE FUNCTION quarantine_reserve(
    p_workspace uuid,
    p_item uuid,
    p_upload uuid,
    p_engine text,
    p_declared bigint,
    p_version bigint,
    p_key_digest bytea,
    p_request_digest bytea,
    p_dek_id uuid,
    p_acl_epoch bigint,
    p_request_id uuid,
    p_op_id uuid,
    p_expires_at timestamptz
)
RETURNS uuid
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := public.storage_tenant();
    v_actor uuid := public.storage_actor();
    v_existing uuid;
    v_digest bytea;
    v_head bigint;
BEGIN
    IF v_tenant IS NULL OR v_actor IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT k.upload_id, k.request_digest INTO v_existing, v_digest
      FROM upload_keys k
     WHERE k.tenant_id = v_tenant AND k.actor_id = v_actor AND k.key_digest = p_key_digest;
    IF FOUND THEN
        IF v_digest = p_request_digest THEN
            RETURN v_existing;
        END IF;
        RAISE EXCEPTION 'idempotency key reused with a different request'
            USING ERRCODE = 'MK409';
    END IF;
    -- Lock the item: the mode and the head come from the database.
    v_head := public.quarantine_head(v_tenant, p_workspace, p_item);
    IF v_head IS NULL THEN
        RAISE EXCEPTION 'standard item not found' USING ERRCODE = 'MK404';
    END IF;
    IF p_version <> v_head + 1 THEN
        RAISE EXCEPTION 'head version is stale' USING ERRCODE = 'MK412';
    END IF;
    IF (SELECT count(*)
          FROM quarantine_uploads u
         WHERE u.tenant_id = v_tenant
           AND u.state NOT IN ('published', 'rejected', 'expired')) >= 32 THEN
        RAISE EXCEPTION 'too many unfinished quarantine_uploads' USING ERRCODE = 'MK429';
    END IF;
    INSERT INTO quarantine_uploads (tenant_id, workspace_id, item_id, version, upload_id, actor_id,
                         engine, declared_bytes, dek_id, acl_epoch, request_id, op_id,
                         expires_at)
    VALUES (v_tenant, p_workspace, p_item, p_version, p_upload, v_actor, p_engine,
            p_declared, p_dek_id, p_acl_epoch, p_request_id, p_op_id, p_expires_at);
    INSERT INTO upload_keys (tenant_id, actor_id, key_digest, request_digest, upload_id)
    VALUES (v_tenant, v_actor, p_key_digest, p_request_digest, p_upload);
    RETURN p_upload;
END
$$;

-- Receiving to quarantined together with the scan upload_outbox entry.
CREATE FUNCTION quarantine_stage(
    p_upload uuid,
    p_actual bigint,
    p_salt bytea,
    p_staging_ref bytea,
    p_sealed_digest bytea
)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := public.storage_tenant();
    v_declared bigint;
    v_op uuid;
BEGIN
    IF v_tenant IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT u.declared_bytes, u.op_id INTO v_declared, v_op
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.upload_id = p_upload AND u.state = 'receiving'
       FOR UPDATE;
    IF v_declared IS NULL THEN
        RAISE EXCEPTION 'upload is not being received' USING ERRCODE = 'MK409';
    END IF;
    IF p_actual <> v_declared THEN
        RAISE EXCEPTION 'received length differs from the declared length'
            USING ERRCODE = 'MK422';
    END IF;
    UPDATE quarantine_uploads
       SET state = 'quarantined', actual_bytes = p_actual, staging_salt = p_salt,
           staging_ref = p_staging_ref, sealed_digest = p_sealed_digest
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    INSERT INTO upload_outbox (tenant_id, op_id, kind, payload_ref)
    VALUES (v_tenant, v_op, 'scan', p_upload);
END
$$;

-- Take the single live lease of an upload and one of the tenant's two job slots.
-- Returns the number of validation attempts started so far.
CREATE FUNCTION quarantine_lease(
    p_upload uuid,
    p_profile_ver integer,
    p_job uuid,
    p_now timestamptz,
    p_lease_until timestamptz
)
RETURNS integer
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := public.storage_tenant();
    v_workspace uuid;
    v_state text;
    v_attempts integer;
    v_job_no integer;
BEGIN
    IF v_tenant IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT u.workspace_id, u.state, u.attempts INTO v_workspace, v_state, v_attempts
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.upload_id = p_upload
       FOR UPDATE;
    IF v_state IS NULL THEN
        RAISE EXCEPTION 'upload not found' USING ERRCODE = 'MK404';
    END IF;
    IF v_state NOT IN ('quarantined', 'scanning', 'clean') THEN
        RAISE EXCEPTION 'upload is not waiting for a job' USING ERRCODE = 'MK409';
    END IF;
    -- A stranded lease expires on its own; a live one is never taken over.
    UPDATE parse_jobs
       SET released_at = p_now
     WHERE tenant_id = v_tenant AND released_at IS NULL AND lease_until <= p_now;
    IF EXISTS (
        SELECT 1
          FROM parse_jobs j
         WHERE j.tenant_id = v_tenant AND j.upload_id = p_upload AND j.released_at IS NULL
    ) THEN
        RAISE EXCEPTION 'upload already has a live lease' USING ERRCODE = 'MK409';
    END IF;
    IF (SELECT count(*)
          FROM parse_jobs j
         WHERE j.tenant_id = v_tenant AND j.released_at IS NULL) >= 2 THEN
        RAISE EXCEPTION 'tenant job slots are taken' USING ERRCODE = 'MK429';
    END IF;
    -- Taking over a clean upload only resumes its promotion: it is not a new attempt.
    IF v_state <> 'clean' THEN
        IF v_attempts >= 3 THEN
            RAISE EXCEPTION 'no attempts left' USING ERRCODE = 'MK409';
        END IF;
        v_attempts := v_attempts + 1;
    END IF;
    SELECT count(*) + 1 INTO v_job_no
      FROM parse_jobs j
     WHERE j.tenant_id = v_tenant AND j.upload_id = p_upload AND j.profile_ver = p_profile_ver;
    INSERT INTO parse_jobs (tenant_id, workspace_id, upload_id, profile_ver, attempt, job_id,
                            lease_until)
    VALUES (v_tenant, v_workspace, p_upload, p_profile_ver, v_job_no, p_job, p_lease_until);
    UPDATE quarantine_uploads
       SET attempts = v_attempts,
           state = CASE WHEN v_state = 'clean' THEN 'clean' ELSE 'scanning' END
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    RETURN v_attempts;
END
$$;

-- Publish a clean upload in one transaction: the validated original becomes a ready
-- Standard blob of its item, and the published state, the derivative upload_outbox entry
-- and the audit record commit with it or not at all. The envelope must have been
-- reserved in write_reservations for exactly this item, object and salt, and its key
-- generation must be active. Raises MK412 when the head of the item moved since the
-- reservation or the authorization is stale. Returns the version the upload was reserved
-- for; Drive commits that version together with its derived parts.
CREATE FUNCTION quarantine_publish(
    p_upload uuid,
    p_job uuid,
    p_region text,
    p_time_ms bigint,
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
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := public.storage_tenant();
    v_upload public.quarantine_uploads%ROWTYPE;
    v_head bigint;
    v_epoch bigint;
BEGIN
    IF v_tenant IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT * INTO v_upload
      FROM quarantine_uploads u
     WHERE u.tenant_id = v_tenant AND u.upload_id = p_upload AND u.state = 'clean'
       FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'upload is not clean' USING ERRCODE = 'MK409';
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM parse_jobs j
         WHERE j.tenant_id = v_tenant
           AND j.upload_id = p_upload
           AND j.job_id = p_job
           AND j.released_at IS NULL
    ) THEN
        RAISE EXCEPTION 'the lease belongs to another job' USING ERRCODE = 'MK409';
    END IF;
    SELECT w.acl_epoch INTO v_epoch
      FROM workspaces w
     WHERE w.tenant_id = v_tenant AND w.workspace_id = v_upload.workspace_id
       FOR UPDATE;
    IF v_epoch IS NULL THEN
        RAISE EXCEPTION 'workspace not found' USING ERRCODE = 'MK404';
    END IF;
    IF v_epoch <> p_acl_epoch THEN
        RAISE EXCEPTION 'authorization is stale' USING ERRCODE = 'MK412';
    END IF;
    -- The workspace row lock above serializes publications, so this check and the
    -- quarantine_uploads_one_published index agree.
    v_head := public.quarantine_head(v_tenant, v_upload.workspace_id, v_upload.item_id);
    IF v_head IS NULL THEN
        RAISE EXCEPTION 'standard item not found' USING ERRCODE = 'MK404';
    END IF;
    IF v_head <> v_upload.version - 1 THEN
        RAISE EXCEPTION 'head version is stale' USING ERRCODE = 'MK412';
    END IF;
    -- The mode is not a parameter: the row is Standard, and blobs_identity_fk accepts it
    -- only for a Standard item. Envelope version 1, as for every Drive blob.
    INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt,
                       purpose, object_version, storage_mac, size_bytes, state, item_id,
                       encryption_mode, purpose_code, schema_ver, sealed_digest)
    VALUES (v_tenant, v_upload.workspace_id, p_blob_id, p_object_id, p_dek_id, p_key_version,
            p_salt, 'original', 1, p_storage_mac, v_upload.actual_bytes, 'ready',
            v_upload.item_id, 'standard', 1, p_schema_ver, p_sealed_digest);
    -- Stored bytes count against the workspace quota, as in every Drive commit.
    UPDATE workspaces
       SET used_bytes = used_bytes + v_upload.actual_bytes
     WHERE tenant_id = v_tenant AND workspace_id = v_upload.workspace_id;
    UPDATE quarantine_uploads
       SET state = 'published', final_ref = p_blob_id
     WHERE tenant_id = v_tenant AND upload_id = p_upload;
    UPDATE parse_jobs
       SET released_at = now(), verdict = 'complete'
     WHERE tenant_id = v_tenant AND job_id = p_job;
    INSERT INTO upload_outbox (tenant_id, op_id, kind, payload_ref)
    VALUES (v_tenant, v_upload.op_id, 'derive', p_upload);
    PERFORM public.audit_append(p_region, v_tenant, p_time_ms, v_upload.actor_id,
                                'upload_published', p_upload, 'success', 1, v_upload.op_id);
    RETURN v_upload.version;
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

-- Enabled with no policy and no grant: only quota_charge, running as the owner, reaches
-- this table.
ALTER TABLE rate_buckets ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON rate_buckets FROM PUBLIC;

-- Charge one bucket. Returns 0 when paid, otherwise the milliseconds until it could be
-- paid, leaving the bucket unchanged. A caller charges every dimension in one
-- transaction and rolls back unless all of them return 0.
CREATE FUNCTION quota_charge(
    p_dimension text,
    p_subject bytea,
    p_cost bigint,
    p_per_minute bigint,
    p_reserved bigint,
    p_now_ms bigint
)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_capacity bigint := p_per_minute * 60000;
    v_need bigint := p_cost * 60000;
    v_floor bigint := p_reserved * 60000;
    v_level bigint;
    v_updated bigint;
BEGIN
    IF p_cost < 0 OR p_per_minute < 1 OR p_reserved < 0 OR p_now_ms < 0 THEN
        RAISE EXCEPTION 'invalid charge' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO rate_buckets (dimension, subject, level, updated_ms)
    VALUES (p_dimension, p_subject, v_capacity, p_now_ms)
    ON CONFLICT DO NOTHING;
    SELECT b.level, b.updated_ms INTO v_level, v_updated
      FROM rate_buckets b
     WHERE b.dimension = p_dimension AND b.subject = p_subject
       FOR UPDATE;
    -- Authoritative time only moves forward.
    v_level := least(v_capacity, v_level + greatest(p_now_ms - v_updated, 0) * p_per_minute);
    v_updated := greatest(p_now_ms, v_updated);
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
-- TRUNCATE fires no row trigger, so it is refused per statement.
CREATE TRIGGER audit_entries_no_truncate BEFORE TRUNCATE ON audit_entries
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_checkpoints_no_truncate BEFORE TRUNCATE ON audit_checkpoints
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();
CREATE TRIGGER audit_head_no_truncate BEFORE TRUNCATE ON audit_head
    FOR EACH STATEMENT EXECUTE FUNCTION audit_reject_change();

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

-- The single append path. Runs as the table owner; callers have no table privilege. A
-- tenant chain is written only under that tenant's scope; the nil tenant is the
-- pre-auth partition. Returns the sequence number: the new one, or the original when
-- the same logical event was already recorded.
CREATE FUNCTION audit_append(
    p_region text,
    p_tenant uuid,
    p_time_ms bigint,
    p_actor uuid,
    p_event_code text,
    p_target uuid,
    p_outcome text,
    p_policy_ver integer,
    p_op_id uuid
)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_nil constant uuid := '00000000-0000-0000-0000-000000000000';
    v_seq bigint;
    v_existing bigint;
    v_prev bytea;
    v_cbor bytea;
    v_hash bytea;
BEGIN
    IF p_tenant <> v_nil AND p_tenant IS DISTINCT FROM storage_tenant() THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    IF p_outcome NOT IN ('success', 'denied', 'failed') OR p_time_ms < 0 THEN
        RAISE EXCEPTION 'invalid audit record' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO audit_head (region, tenant_id, seq, hash)
    VALUES (p_region, p_tenant, 0, decode(repeat('00', 32), 'hex'))
    ON CONFLICT DO NOTHING;
    -- Lock the head: concurrent writers queue here and produce one contiguous chain.
    SELECT h.seq, h.hash INTO v_seq, v_prev
      FROM audit_head h
     WHERE h.region = p_region AND h.tenant_id = p_tenant
       FOR UPDATE;
    SELECT e.seq INTO v_existing
      FROM audit_entries e
     WHERE e.region = p_region
       AND e.tenant_id = p_tenant
       AND e.op_id = p_op_id
       AND e.event_code = p_event_code
       AND e.target_id = p_target;
    IF FOUND THEN
        RETURN v_existing;
    END IF;
    v_seq := v_seq + 1;
    v_cbor := audit_record_cbor(p_region, p_tenant, v_seq, v_prev, p_time_ms, p_actor,
                                p_event_code, p_target, p_outcome, p_policy_ver, p_op_id);
    v_hash := sha256(v_cbor);
    INSERT INTO audit_entries (region, tenant_id, seq, prev_hash, event_cbor, entry_hash,
                               op_id, event_code, target_id, time_ms)
    VALUES (p_region, p_tenant, v_seq, v_prev, v_cbor, v_hash, p_op_id, p_event_code,
            p_target, p_time_ms);
    UPDATE audit_head
       SET seq = v_seq, hash = v_hash
     WHERE region = p_region AND tenant_id = p_tenant;
    RETURN v_seq;
END
$$;

-- Record a signed checkpoint of the current or an earlier head. The signature itself is
-- verified by the service and by the independent verifier, not by the database.
CREATE FUNCTION audit_record_checkpoint(
    p_region text,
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
    v_hash bytea;
BEGIN
    IF p_seq = 0 THEN
        v_hash := decode(repeat('00', 32), 'hex');
    ELSE
        SELECT e.entry_hash INTO v_hash
          FROM audit_entries e
         WHERE e.region = p_region AND e.tenant_id = p_tenant AND e.seq = p_seq;
    END IF;
    IF v_hash IS NULL OR v_hash <> p_hash THEN
        RAISE EXCEPTION 'checkpoint does not match the chain' USING ERRCODE = 'MK409';
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM audit_signing_keys k
         WHERE k.region = p_region
           AND k.kid = p_kid
           AND k.valid_from_ms <= p_at_ms
           AND (k.valid_until_ms IS NULL OR p_at_ms < k.valid_until_ms)
    ) THEN
        RAISE EXCEPTION 'signing key is not valid at the checkpoint time'
            USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO audit_checkpoints (region, tenant_id, seq, hash, at_ms, kid, signature,
                                   archive_ref)
    VALUES (p_region, p_tenant, p_seq, p_hash, p_at_ms, p_kid, p_signature, p_archive_ref);
END
$$;

-- Whether the newest checkpoint of a chain is older than two minutes. A chain without a
-- checkpoint is measured from its first record. Sensitive writes freeze while true.
CREATE FUNCTION audit_is_stale(p_region text, p_tenant uuid, p_now_ms bigint)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT coalesce(
        p_now_ms - coalesce(
            (SELECT max(c.at_ms)
               FROM audit_checkpoints c
              WHERE c.region = p_region AND c.tenant_id = p_tenant),
            (SELECT min(e.time_ms)
               FROM audit_entries e
              WHERE e.region = p_region AND e.tenant_id = p_tenant)
        ) > 120000,
        false
    );
$$;

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['audit_head', 'audit_entries', 'audit_checkpoints',
                             'audit_signing_keys', 'audit_readers'] LOOP
        -- Enabled, not forced: audit_append runs as the owner, and no other role holds
        -- any write privilege here.
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', t);
    END LOOP;
END
$$;

-- An approved auditor of the scoped tenant may read that tenant's chain. The service
-- additionally requires multi-factor authentication and records every read.
CREATE FUNCTION audit_reader_approved()
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (
        SELECT 1
          FROM audit_readers r
         WHERE r.tenant_id = storage_tenant() AND r.actor_id = storage_actor()
    );
$$;

CREATE POLICY audit_head_reader ON audit_head FOR SELECT TO maktab_auditor
    USING (tenant_id = storage_tenant() AND audit_reader_approved());
CREATE POLICY audit_entries_reader ON audit_entries FOR SELECT TO maktab_auditor
    USING (tenant_id = storage_tenant() AND audit_reader_approved());
CREATE POLICY audit_checkpoints_reader ON audit_checkpoints FOR SELECT TO maktab_auditor
    USING (tenant_id = storage_tenant() AND audit_reader_approved());
CREATE POLICY audit_signing_keys_reader ON audit_signing_keys FOR SELECT
    TO maktab_auditor, maktab_audit_signer USING (true);

GRANT SELECT ON audit_head, audit_entries, audit_checkpoints, audit_signing_keys
    TO maktab_auditor;
GRANT SELECT ON audit_signing_keys TO maktab_audit_signer;

REVOKE ALL ON FUNCTION
    quarantine_reserve(uuid, uuid, uuid, text, bigint, bigint, bytea, bytea, uuid, bigint,
        uuid, uuid, timestamptz),
    quarantine_stage(uuid, bigint, bytea, bytea, bytea),
    quarantine_lease(uuid, integer, uuid, timestamptz, timestamptz),
    quarantine_publish(uuid, uuid, text, bigint, smallint, bytea, uuid, uuid, integer, bytea, bytea,
        bytea, bigint),
    quota_charge(text, bytea, bigint, bigint, bigint, bigint),
    audit_append(text, uuid, bigint, uuid, text, uuid, text, integer, uuid),
    audit_record_checkpoint(text, uuid, bigint, bytea, bigint, text, bytea, text),
    audit_is_stale(text, uuid, bigint),
    audit_reader_approved(),
    storage_tenant(),
    storage_region_bound(),
    quarantine_head(uuid, uuid, uuid),
    upload_transition_allowed(text, text),
    quarantine_uploads_guard(),
    audit_reject_change(),
    audit_head_guard()
FROM PUBLIC;

-- Row-level policies and the restricted functions read the bound scope as the caller.
GRANT EXECUTE ON FUNCTION storage_tenant()
    TO maktab_drive_app, maktab_worker, maktab_auditor, maktab_audit_signer;
GRANT EXECUTE ON FUNCTION storage_region_bound() TO maktab_drive_app, maktab_worker;
GRANT EXECUTE ON FUNCTION storage_actor(), upload_transition_allowed(text, text),
    quarantine_head(uuid, uuid, uuid)
    TO maktab_drive_app;

GRANT EXECUTE ON FUNCTION
    quarantine_reserve(uuid, uuid, uuid, text, bigint, bigint, bytea, bytea, uuid, bigint,
        uuid, uuid, timestamptz),
    quarantine_stage(uuid, bigint, bytea, bytea, bytea),
    quarantine_lease(uuid, integer, uuid, timestamptz, timestamptz),
    quarantine_publish(uuid, uuid, text, bigint, smallint, bytea, uuid, uuid, integer, bytea, bytea,
        bytea, bigint),
    quota_charge(text, bytea, bigint, bigint, bigint, bigint),
    audit_append(text, uuid, bigint, uuid, text, uuid, text, integer, uuid),
    audit_is_stale(text, uuid, bigint)
TO maktab_drive_app;

GRANT EXECUTE ON FUNCTION
    audit_record_checkpoint(text, uuid, bigint, bytea, bigint, text, bytea, text)
TO maktab_audit_signer;

GRANT EXECUTE ON FUNCTION audit_reader_approved() TO maktab_auditor;

COMMIT;

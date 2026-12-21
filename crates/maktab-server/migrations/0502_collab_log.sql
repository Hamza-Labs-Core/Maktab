-- 0502_collab_log.sql - S05-02 collaboration rooms, WAL changes, idempotency receipts,
-- verified checkpoints, outbox, peer high-water marks, restore-fence gating, and
-- genesis published-original enforcement.
--
-- Applied independently in every regional database after 0611_search_templates.sql.
-- Nothing here is replicated across regions.
--
-- * MUST run as a superuser (never as a runtime login role).
-- * Every table carries composite `D = (tenant_id, workspace_id, doc_id)` keys and
--   ENABLE + FORCE ROW LEVEL SECURITY bound to `maktab.tenant_id`, `maktab.workspace_id`,
--   and `maktab.region` through parameterized `pg_catalog.set_config(..., true)`.
-- * Runtime logins for collaboration are NOINHERIT, hold no direct grants, own nothing,
--   and belong to the single service role `maktab_collab` (`WITH INHERIT FALSE, SET TRUE`).
-- * `maktab_collab_definer` owns SECURITY DEFINER helpers; it is NOLOGIN, NOSUPERUSER,
--   NOBYPASSRLS, NOINHERIT, owns no table, and has no members. Every SECURITY DEFINER
--   function pins `SET search_path = pg_catalog, public, pg_temp`.
-- * Genesis gate: before inserting `collab_sources`, the same transaction verifies that
--   the source links to a Standard upload that passed quarantine (`state = 'published'`,
--   `verdict = 'complete'`) and was published as a Drive version in the same workspace.
-- * Restore fence: room creation, lease acquisition, lease renewal, and WAL commits check
--   `workspaces.reconcile_pending = false`, `NOT auth_restore_pending()`, and
--   `drive_items.encryption_mode = 'standard'`, and track `workspaces.acl_epoch` plus
--   `workspaces.restore_generation`.

BEGIN;

-- Verify `maktab_collab` service role posture (created in 0501_collab_genesis.sql).
DO $$
DECLARE
    v_oid oid;
    v_super boolean;
    v_bypass boolean;
    v_login boolean;
    v_createrole boolean;
    v_createdb boolean;
    v_replication boolean;
BEGIN
    SELECT oid, rolsuper, rolbypassrls, rolcanlogin, rolcreaterole, rolcreatedb, rolreplication
      INTO v_oid, v_super, v_bypass, v_login, v_createrole, v_createdb, v_replication
      FROM pg_catalog.pg_roles
     WHERE rolname = 'maktab_collab';

    IF v_oid IS NULL OR v_super OR v_bypass OR v_login
       OR v_createrole OR v_createdb OR v_replication THEN
        RAISE EXCEPTION 'maktab_collab must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION';
    END IF;

    IF EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members m WHERE m.member = v_oid) THEN
        RAISE EXCEPTION 'maktab_collab must not belong to other roles';
    END IF;
END
$$;

-- Dedicated unprivileged owner for S05-02 SECURITY DEFINER functions.
DO $$
DECLARE
    v_oid oid;
    v_ok boolean;
BEGIN
    BEGIN
        CREATE ROLE maktab_collab_definer
            NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION NOINHERIT;
    EXCEPTION WHEN duplicate_object OR unique_violation THEN
        NULL;
    END;

    SELECT oid, NOT (rolsuper OR rolbypassrls OR rolcanlogin OR rolcreaterole OR rolcreatedb
                     OR rolreplication OR rolinherit)
      INTO v_oid, v_ok
      FROM pg_catalog.pg_roles
     WHERE rolname = 'maktab_collab_definer';

    IF v_oid IS NULL OR NOT v_ok THEN
        RAISE EXCEPTION 'maktab_collab_definer must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION NOINHERIT';
    END IF;

    IF EXISTS (
        SELECT 1 FROM pg_catalog.pg_auth_members m
         WHERE m.member = v_oid OR m.roleid = v_oid
    ) THEN
        RAISE EXCEPTION 'maktab_collab_definer must have no members and belong to no role';
    END IF;

    IF EXISTS (SELECT 1 FROM pg_catalog.pg_class c WHERE c.relowner = v_oid) THEN
        RAISE EXCEPTION 'maktab_collab_definer must not own a table';
    END IF;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_collab, maktab_collab_definer;
GRANT EXECUTE ON FUNCTION drive_scope(uuid, uuid) TO maktab_collab, maktab_collab_definer;
GRANT EXECUTE ON FUNCTION auth_restore_pending() TO maktab_collab_definer;
GRANT SELECT ON workspaces, drive_items, versions, quarantine_uploads TO maktab_collab_definer;

CREATE POLICY quarantine_uploads_collab_read ON quarantine_uploads
    FOR SELECT TO maktab_collab_definer
    USING (
        drive_scope(tenant_id, workspace_id)
        AND EXISTS (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id))
    );

-- ---------------------------------------------------------------------------
-- 1. Genesis published-original gate on `collab_sources`
-- ---------------------------------------------------------------------------

ALTER TABLE collab_sources
    ADD COLUMN source_item_id     uuid,
    ADD COLUMN source_version_seq bigint CHECK (source_version_seq IS NULL OR source_version_seq >= 1),
    ADD COLUMN source_upload_id   uuid,
    ADD COLUMN source_final_ref   bytea CHECK (source_final_ref IS NULL OR octet_length(source_final_ref) = 32);

-- Enforces in the same transaction that every new `collab_sources` row links to a Standard
-- upload that passed scanning (`state = 'published'`, `verdict = 'complete'`) and was
-- published as a Drive version in the same workspace.
CREATE FUNCTION collab_sources_published_gate()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_region text;
BEGIN
    IF NEW.source_item_id IS NULL
       OR NEW.source_version_seq IS NULL
       OR NEW.source_upload_id IS NULL
       OR NEW.source_final_ref IS NULL THEN
        RAISE EXCEPTION 'collab genesis requires a published upload reference'
            USING ERRCODE = 'MK409';
    END IF;

    IF NOT public.drive_scope(NEW.tenant_id, NEW.workspace_id) THEN
        RAISE EXCEPTION 'collab genesis scope mismatch' USING ERRCODE = 'MK401';
    END IF;

    v_region := pg_catalog.current_setting('maktab.region', true);
    IF v_region IS NULL OR v_region NOT IN ('me-ksa', 'eu', 'us', 'ae') THEN
        RAISE EXCEPTION 'collab genesis requires bound home region' USING ERRCODE = 'MK401';
    END IF;

    IF public.auth_restore_pending() THEN
        RAISE EXCEPTION 'identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;

    IF NOT EXISTS (
        SELECT 1
          FROM public.workspaces w
         WHERE w.tenant_id = NEW.tenant_id
           AND w.workspace_id = NEW.workspace_id
           AND w.home_region = v_region
           AND NOT w.reconcile_pending
    ) THEN
        RAISE EXCEPTION 'workspace missing, wrong region, or restore-fenced'
            USING ERRCODE = 'MK503';
    END IF;

    IF NOT EXISTS (
        SELECT 1
          FROM public.drive_items i
         WHERE i.tenant_id = NEW.tenant_id
           AND i.workspace_id = NEW.workspace_id
           AND i.item_id = NEW.source_item_id
           AND i.encryption_mode = 'standard'
           AND i.trashed_at IS NULL
    ) THEN
        RAISE EXCEPTION 'collab genesis requires a non-trashed Standard item in the same workspace'
            USING ERRCODE = 'MK409';
    END IF;

    IF NOT EXISTS (
        SELECT 1
          FROM public.quarantine_uploads u
         WHERE u.tenant_id = NEW.tenant_id
           AND u.workspace_id = NEW.workspace_id
           AND u.item_id = NEW.source_item_id
           AND u.version = NEW.source_version_seq
           AND u.upload_id = NEW.source_upload_id
           AND u.encryption_mode = 'standard'
           AND u.state = 'published'
           AND u.verdict = 'complete'
           AND u.final_ref = NEW.source_final_ref
    ) THEN
        RAISE EXCEPTION 'collab genesis source did not pass quarantine publication in this workspace'
            USING ERRCODE = 'MK409';
    END IF;

    IF NOT EXISTS (
        SELECT 1
          FROM public.versions v
         WHERE v.tenant_id = NEW.tenant_id
           AND v.workspace_id = NEW.workspace_id
           AND v.item_id = NEW.source_item_id
           AND v.seq = NEW.source_version_seq
           AND v.original = NEW.source_final_ref
    ) THEN
        RAISE EXCEPTION 'collab genesis source is not published as a Drive version'
            USING ERRCODE = 'MK409';
    END IF;

    RETURN NEW;
END
$$;

ALTER FUNCTION collab_sources_published_gate() OWNER TO maktab_collab_definer;
REVOKE ALL ON FUNCTION collab_sources_published_gate() FROM PUBLIC;

CREATE TRIGGER collab_sources_require_published_upload
    BEFORE INSERT ON collab_sources
    FOR EACH ROW EXECUTE FUNCTION collab_sources_published_gate();

-- ---------------------------------------------------------------------------
-- 2. Collaboration rooms, WAL, receipts, checkpoints, outbox, peer high-water marks
-- ---------------------------------------------------------------------------

CREATE TABLE collab_rooms (
    tenant_id          uuid NOT NULL,
    workspace_id       uuid NOT NULL,
    doc_id             uuid NOT NULL,
    home_region        text NOT NULL CHECK (home_region IN ('me-ksa', 'eu', 'us', 'ae')),
    codec              text NOT NULL CHECK (codec IN ('loro_v1', 'yrs_v1')),
    schema_ver         smallint NOT NULL CHECK (schema_ver >= 1),
    epoch              integer NOT NULL DEFAULT 1 CHECK (epoch >= 1),
    head_lsn           bigint NOT NULL DEFAULT 0 CHECK (head_lsn >= 0),
    floor_lsn          bigint NOT NULL DEFAULT 0 CHECK (floor_lsn >= 0 AND floor_lsn <= head_lsn),
    checkpoint_id      uuid,
    prev_checkpoint_id uuid,
    manifest_digest    bytea NOT NULL CHECK (octet_length(manifest_digest) = 32),
    acl_generation     bigint NOT NULL DEFAULT 1 CHECK (acl_generation >= 1),
    restore_generation uuid NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000',
    policy_rev         bigint NOT NULL DEFAULT 1 CHECK (policy_rev >= 1),
    writer_fence       bigint NOT NULL DEFAULT 0 CHECK (writer_fence >= 0),
    lease_owner        uuid,
    lease_until        timestamptz,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id),
    CONSTRAINT collab_rooms_manifest_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id, manifest_digest)
        REFERENCES collab_manifests (tenant_id, workspace_id, doc_id, manifest_digest)
        ON DELETE RESTRICT
);

-- Monotonic invariants on `collab_rooms`: never move `epoch`, `head_lsn`, `floor_lsn`,
-- `writer_fence`, or `home_region`/`codec` backwards or mutate immutable bindings.
CREATE FUNCTION collab_rooms_monotonic_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.doc_id, NEW.home_region, NEW.codec)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.doc_id, OLD.home_region, OLD.codec) THEN
        RAISE EXCEPTION 'collab room identity, region, and codec are immutable'
            USING ERRCODE = 'MK409';
    END IF;
    IF NEW.epoch < OLD.epoch THEN
        RAISE EXCEPTION 'collab room epoch never decreases' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.head_lsn < OLD.head_lsn THEN
        RAISE EXCEPTION 'collab room head_lsn never decreases' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.floor_lsn < OLD.floor_lsn OR NEW.floor_lsn > NEW.head_lsn THEN
        RAISE EXCEPTION 'collab room floor_lsn out of bounds' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.writer_fence < OLD.writer_fence THEN
        RAISE EXCEPTION 'collab room writer_fence never decreases' USING ERRCODE = 'MK409';
    END IF;
    IF NEW.epoch > OLD.epoch AND NEW.writer_fence <= OLD.writer_fence THEN
        RAISE EXCEPTION 'epoch transition must advance writer_fence' USING ERRCODE = 'MK409';
    END IF;
    NEW.updated_at := pg_catalog.clock_timestamp();
    RETURN NEW;
END
$$;

REVOKE ALL ON FUNCTION collab_rooms_monotonic_guard() FROM PUBLIC;

CREATE TRIGGER collab_rooms_guard
    BEFORE UPDATE ON collab_rooms
    FOR EACH ROW EXECUTE FUNCTION collab_rooms_monotonic_guard();

CREATE TABLE collab_changes (
    tenant_id        uuid NOT NULL,
    workspace_id     uuid NOT NULL,
    doc_id           uuid NOT NULL,
    lsn              bigint NOT NULL CHECK (lsn >= 1),
    epoch            integer NOT NULL CHECK (epoch >= 1),
    op_id            uuid NOT NULL,
    peer_id          bigint NOT NULL CHECK (peer_id >= 2 AND peer_id <= 9007199254740991),
    actor_id         uuid NOT NULL,
    base_vector      bytea NOT NULL,
    base_frontier    bytea NOT NULL,
    encrypted_intent bytea NOT NULL CHECK (octet_length(encrypted_intent) > 0),
    encrypted_raw    bytea NOT NULL CHECK (octet_length(encrypted_raw) > 0),
    raw_sha256       bytea NOT NULL CHECK (octet_length(raw_sha256) = 32),
    policy_rev       bigint NOT NULL CHECK (policy_rev >= 1),
    committed_at     timestamptz NOT NULL DEFAULT pg_catalog.clock_timestamp(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, lsn),
    CONSTRAINT collab_changes_op_unique UNIQUE (tenant_id, workspace_id, doc_id, op_id),
    CONSTRAINT collab_changes_room_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES collab_rooms (tenant_id, workspace_id, doc_id)
        ON DELETE RESTRICT
);

CREATE TABLE collab_receipts (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    doc_id       uuid NOT NULL,
    op_id        uuid NOT NULL,
    actor_id     uuid NOT NULL,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    epoch        integer NOT NULL CHECK (epoch >= 1),
    lsn          bigint NOT NULL CHECK (lsn >= 1),
    ack_vector   bytea NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT pg_catalog.clock_timestamp(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, op_id),
    CONSTRAINT collab_receipts_room_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES collab_rooms (tenant_id, workspace_id, doc_id)
        ON DELETE RESTRICT
);

CREATE TABLE collab_checkpoints (
    tenant_id           uuid NOT NULL,
    workspace_id        uuid NOT NULL,
    doc_id              uuid NOT NULL,
    checkpoint_id       uuid NOT NULL,
    epoch               integer NOT NULL CHECK (epoch >= 1),
    at_lsn              bigint NOT NULL CHECK (at_lsn >= 0),
    stamp_vector        bytea NOT NULL,
    stamp_frontier      bytea NOT NULL,
    blob_handle         text COLLATE "C" NOT NULL CHECK (length(blob_handle) BETWEEN 1 AND 256),
    pending_blob_handle text COLLATE "C" CHECK (pending_blob_handle IS NULL OR length(pending_blob_handle) BETWEEN 1 AND 256),
    manifest_digest     bytea NOT NULL CHECK (octet_length(manifest_digest) = 32),
    digest              bytea NOT NULL CHECK (octet_length(digest) = 32),
    pending_digest      bytea CHECK (pending_digest IS NULL OR octet_length(pending_digest) = 32),
    byte_len            bigint NOT NULL CHECK (byte_len > 0),
    peer_hwm_json       jsonb NOT NULL DEFAULT '{}'::jsonb,
    cut_kind            text NOT NULL CHECK (cut_kind IN ('full', 'shallow')),
    status              text NOT NULL DEFAULT 'staged'
                        CHECK (status IN ('staged', 'verified', 'archived', 'superseded')),
    created_at          timestamptz NOT NULL DEFAULT pg_catalog.clock_timestamp(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, checkpoint_id),
    CONSTRAINT collab_checkpoints_room_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES collab_rooms (tenant_id, workspace_id, doc_id)
        ON DELETE RESTRICT,
    CONSTRAINT collab_checkpoints_pending_pair
        CHECK ((pending_blob_handle IS NULL) = (pending_digest IS NULL))
);

ALTER TABLE collab_rooms
    ADD CONSTRAINT collab_rooms_checkpoint_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id, checkpoint_id)
        REFERENCES collab_checkpoints (tenant_id, workspace_id, doc_id, checkpoint_id)
        ON DELETE RESTRICT,
    ADD CONSTRAINT collab_rooms_prev_checkpoint_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id, prev_checkpoint_id)
        REFERENCES collab_checkpoints (tenant_id, workspace_id, doc_id, checkpoint_id)
        ON DELETE RESTRICT;

CREATE TABLE collab_outbox (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    doc_id          uuid NOT NULL,
    event_id        uuid NOT NULL,
    lsn             bigint NOT NULL CHECK (lsn >= 1),
    encrypted_event bytea NOT NULL CHECK (octet_length(encrypted_event) > 0),
    dispatched_at   timestamptz,
    created_at      timestamptz NOT NULL DEFAULT pg_catalog.clock_timestamp(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, event_id),
    CONSTRAINT collab_outbox_room_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES collab_rooms (tenant_id, workspace_id, doc_id)
        ON DELETE RESTRICT
);

CREATE INDEX collab_outbox_pending_idx
    ON collab_outbox (tenant_id, workspace_id, doc_id, lsn)
    WHERE dispatched_at IS NULL;

CREATE TABLE collab_peer_hwm (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    doc_id       uuid NOT NULL,
    peer_id      bigint NOT NULL CHECK (peer_id >= 2 AND peer_id <= 9007199254740991),
    last_counter bigint NOT NULL DEFAULT 0 CHECK (last_counter >= 0),
    last_clock   bigint NOT NULL DEFAULT 0 CHECK (last_clock >= 0),
    updated_at   timestamptz NOT NULL DEFAULT pg_catalog.clock_timestamp(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, peer_id),
    CONSTRAINT collab_peer_hwm_room_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES collab_rooms (tenant_id, workspace_id, doc_id)
        ON DELETE RESTRICT
);

-- ---------------------------------------------------------------------------
-- 3. FORCE ROW LEVEL SECURITY on all S05-02 collaboration tables
-- ---------------------------------------------------------------------------

ALTER TABLE collab_rooms ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_rooms FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_changes ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_changes FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_receipts ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_receipts FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_checkpoints ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_checkpoints FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_outbox FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_peer_hwm ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_peer_hwm FORCE ROW LEVEL SECURITY;

CREATE POLICY collab_rooms_scope ON collab_rooms
    TO maktab_collab, maktab_collab_definer
    USING (
        drive_scope(tenant_id, workspace_id)
        AND home_region = pg_catalog.current_setting('maktab.region', true)
    )
    WITH CHECK (
        drive_scope(tenant_id, workspace_id)
        AND home_region = pg_catalog.current_setting('maktab.region', true)
    );

CREATE POLICY collab_changes_scope ON collab_changes
    TO maktab_collab, maktab_collab_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY collab_receipts_scope ON collab_receipts
    TO maktab_collab, maktab_collab_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY collab_checkpoints_scope ON collab_checkpoints
    TO maktab_collab, maktab_collab_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY collab_outbox_scope ON collab_outbox
    TO maktab_collab, maktab_collab_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY collab_peer_hwm_scope ON collab_peer_hwm
    TO maktab_collab, maktab_collab_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

REVOKE ALL ON collab_rooms, collab_changes, collab_receipts, collab_checkpoints,
    collab_outbox, collab_peer_hwm FROM PUBLIC;

-- Least-privilege grants for `maktab_collab`:
-- * `collab_changes` and `collab_receipts`: append-only (no UPDATE or DELETE).
-- * `collab_rooms`: INSERT/SELECT/UPDATE (monotonic guard enforces invariants).
-- * `collab_checkpoints`: INSERT/SELECT/UPDATE (status transitions only).
-- * `collab_outbox`: INSERT/SELECT/UPDATE (dispatched_at only).
-- * `collab_peer_hwm`: INSERT/SELECT/UPDATE.
GRANT SELECT, INSERT, UPDATE ON collab_rooms TO maktab_collab;
GRANT SELECT, INSERT ON collab_changes TO maktab_collab;
GRANT SELECT, INSERT ON collab_receipts TO maktab_collab;
GRANT SELECT, INSERT, UPDATE (status) ON collab_checkpoints TO maktab_collab;
GRANT SELECT, INSERT, UPDATE (dispatched_at) ON collab_outbox TO maktab_collab;
GRANT SELECT, INSERT, UPDATE ON collab_peer_hwm TO maktab_collab;

GRANT SELECT, UPDATE ON collab_rooms TO maktab_collab_definer;
GRANT SELECT, DELETE ON collab_changes TO maktab_collab_definer;
GRANT SELECT ON collab_checkpoints TO maktab_collab_definer;

-- ---------------------------------------------------------------------------
-- 4. Database-clock lease, restore-fence check, and guarded compaction pruning
-- ---------------------------------------------------------------------------

-- Read live access/restore-fence state of `p_doc_id` in the bound workspace and region.
CREATE FUNCTION collab_room_access_state(p_doc_id uuid)
RETURNS TABLE (
    acl_epoch            bigint,
    restore_generation   uuid,
    reconcile_pending    boolean,
    identity_fenced      boolean,
    encryption_mode      text,
    home_region          text
)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT w.acl_epoch,
           w.restore_generation,
           w.reconcile_pending,
           public.auth_restore_pending() AS identity_fenced,
           i.encryption_mode::text,
           w.home_region
      FROM public.workspaces w
      JOIN public.drive_items i
        ON i.tenant_id = w.tenant_id
       AND i.workspace_id = w.workspace_id
       AND i.item_id = p_doc_id
     WHERE public.drive_scope(w.tenant_id, w.workspace_id)
       AND w.home_region = pg_catalog.current_setting('maktab.region', true);
$$;

-- Acquire a database-clock room writer lease (default 15 s) if no live owner holds it,
-- advancing `writer_fence` atomically. Refuses if the workspace or identity store is
-- restore-fenced or if the backing Drive item is not Standard.
CREATE FUNCTION collab_room_acquire_lease(
    p_doc_id uuid,
    p_owner  uuid,
    p_ttl_ms integer
)
RETURNS TABLE (
    writer_fence       bigint,
    lease_until        timestamptz,
    acl_epoch          bigint,
    restore_generation uuid
)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now          timestamptz := pg_catalog.clock_timestamp();
    v_acl_epoch    bigint;
    v_restore_gen  uuid;
    v_reconcile    boolean;
    v_mode         public.encryption_mode;
    v_room         public.collab_rooms%ROWTYPE;
    v_new_fence    bigint;
    v_new_until    timestamptz;
BEGIN
    IF p_owner IS NULL OR p_ttl_ms IS NULL OR p_ttl_ms < 1000 OR p_ttl_ms > 60000 THEN
        RAISE EXCEPTION 'invalid lease arguments' USING ERRCODE = 'MK409';
    END IF;
    IF public.auth_restore_pending() THEN
        RAISE EXCEPTION 'identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;

    SELECT w.acl_epoch, w.restore_generation, w.reconcile_pending, i.encryption_mode
      INTO v_acl_epoch, v_restore_gen, v_reconcile, v_mode
      FROM public.workspaces w
      JOIN public.drive_items i
        ON i.tenant_id = w.tenant_id
       AND i.workspace_id = w.workspace_id
       AND i.item_id = p_doc_id
     WHERE public.drive_scope(w.tenant_id, w.workspace_id)
       AND w.home_region = pg_catalog.current_setting('maktab.region', true);

    IF NOT FOUND THEN
        RAISE EXCEPTION 'room workspace or item not found in bound region' USING ERRCODE = 'MK404';
    END IF;
    IF v_reconcile THEN
        RAISE EXCEPTION 'workspace restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    IF v_mode <> 'standard' THEN
        RAISE EXCEPTION 'vault items cannot open server-validated collab rooms' USING ERRCODE = 'MK409';
    END IF;

    SELECT * INTO v_room
      FROM public.collab_rooms r
     WHERE public.drive_scope(r.tenant_id, r.workspace_id)
       AND r.doc_id = p_doc_id
       AND r.home_region = pg_catalog.current_setting('maktab.region', true)
       FOR UPDATE;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'collab room not found' USING ERRCODE = 'MK404';
    END IF;

    IF v_room.lease_owner IS NOT NULL
       AND v_room.lease_owner <> p_owner
       AND v_room.lease_until IS NOT NULL
       AND v_room.lease_until > v_now THEN
        RAISE EXCEPTION 'collab room lease held by another active writer' USING ERRCODE = 'MK409';
    END IF;

    v_new_fence := v_room.writer_fence + 1;
    v_new_until := v_now + (p_ttl_ms::text || ' milliseconds')::interval;

    UPDATE public.collab_rooms
       SET writer_fence = v_new_fence,
           lease_owner = p_owner,
           lease_until = v_new_until,
           acl_generation = v_acl_epoch,
           restore_generation = v_restore_gen
     WHERE tenant_id = v_room.tenant_id
       AND workspace_id = v_room.workspace_id
       AND doc_id = v_room.doc_id;

    RETURN QUERY SELECT v_new_fence, v_new_until, v_acl_epoch, v_restore_gen;
END
$$;

-- Renew an active database-clock lease for `(p_owner, p_fence)`. Fails closed if the
-- fence was superseded, expired, or a restore fence became active.
CREATE FUNCTION collab_room_renew_lease(
    p_doc_id uuid,
    p_owner  uuid,
    p_fence  bigint,
    p_ttl_ms integer
)
RETURNS timestamptz
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now       timestamptz := pg_catalog.clock_timestamp();
    v_new_until timestamptz;
BEGIN
    IF p_owner IS NULL OR p_ttl_ms IS NULL OR p_ttl_ms < 1000 OR p_ttl_ms > 60000 THEN
        RAISE EXCEPTION 'invalid lease arguments' USING ERRCODE = 'MK409';
    END IF;
    IF public.auth_restore_pending() THEN
        RAISE EXCEPTION 'identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    IF EXISTS (
        SELECT 1 FROM public.workspaces w
         WHERE public.drive_scope(w.tenant_id, w.workspace_id)
           AND w.home_region = pg_catalog.current_setting('maktab.region', true)
           AND w.reconcile_pending
    ) THEN
        RAISE EXCEPTION 'workspace restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;

    v_new_until := v_now + (p_ttl_ms::text || ' milliseconds')::interval;
    UPDATE public.collab_rooms r
       SET lease_until = v_new_until
     WHERE public.drive_scope(r.tenant_id, r.workspace_id)
       AND r.doc_id = p_doc_id
       AND r.home_region = pg_catalog.current_setting('maktab.region', true)
       AND r.lease_owner = p_owner
       AND r.writer_fence = p_fence
       AND r.lease_until > v_now;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'collab room lease expired or fenced' USING ERRCODE = 'MK412';
    END IF;
    RETURN v_new_until;
END
$$;

-- Guarded hot-WAL pruning: deletes only `collab_changes` rows at or below `floor_lsn`
-- covered by the room's verified active checkpoint, and ONLY when a previous verified
-- checkpoint exists for rollback (or a shallow epoch transition archived prior history).
-- `collab_receipts` are NEVER pruned here.
CREATE FUNCTION collab_prune_covered_changes(
    p_doc_id uuid,
    p_fence  bigint,
    p_up_to  bigint
)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_room     public.collab_rooms%ROWTYPE;
    v_cp_lsn   bigint;
    v_deleted  bigint;
BEGIN
    SELECT * INTO v_room
      FROM public.collab_rooms r
     WHERE public.drive_scope(r.tenant_id, r.workspace_id)
       AND r.doc_id = p_doc_id
       AND r.home_region = pg_catalog.current_setting('maktab.region', true)
       FOR UPDATE;

    IF NOT FOUND OR v_room.writer_fence <> p_fence THEN
        RAISE EXCEPTION 'stale fence for compaction prune' USING ERRCODE = 'MK412';
    END IF;
    IF v_room.checkpoint_id IS NULL OR p_up_to > v_room.floor_lsn THEN
        RAISE EXCEPTION 'cannot prune above verified floor_lsn' USING ERRCODE = 'MK409';
    END IF;

    SELECT c.at_lsn INTO v_cp_lsn
      FROM public.collab_checkpoints c
     WHERE c.tenant_id = v_room.tenant_id
       AND c.workspace_id = v_room.workspace_id
       AND c.doc_id = v_room.doc_id
       AND c.checkpoint_id = v_room.checkpoint_id
       AND c.status = 'verified';

    IF NOT FOUND OR v_cp_lsn < p_up_to THEN
        RAISE EXCEPTION 'active checkpoint does not cover prune boundary' USING ERRCODE = 'MK409';
    END IF;

    DELETE FROM public.collab_changes ch
     WHERE ch.tenant_id = v_room.tenant_id
       AND ch.workspace_id = v_room.workspace_id
       AND ch.doc_id = v_room.doc_id
       AND ch.lsn <= p_up_to;

    GET DIAGNOSTICS v_deleted = ROW_COUNT;
    RETURN v_deleted;
END
$$;

ALTER FUNCTION collab_room_access_state(uuid) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_room_acquire_lease(uuid, uuid, integer) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_room_renew_lease(uuid, uuid, bigint, integer) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_prune_covered_changes(uuid, bigint, bigint) OWNER TO maktab_collab_definer;

REVOKE ALL ON FUNCTION
    collab_room_access_state(uuid),
    collab_room_acquire_lease(uuid, uuid, integer),
    collab_room_renew_lease(uuid, uuid, bigint, integer),
    collab_prune_covered_changes(uuid, bigint, bigint)
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION
    collab_room_access_state(uuid),
    collab_room_acquire_lease(uuid, uuid, integer),
    collab_room_renew_lease(uuid, uuid, bigint, integer),
    collab_prune_covered_changes(uuid, bigint, bigint)
TO maktab_collab;

COMMIT;

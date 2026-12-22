-- 0502_collab_log.sql - S05-02 collaboration rooms, WAL changes, idempotency receipts,
-- verified checkpoints, outbox, peer high-water marks, restore-fence gating, and
-- genesis published-original enforcement.
--
-- Applied independently in every regional database after 0611_search_templates.sql.
-- Nothing here is replicated across regions.
--
-- * MUST run as the database owner with CREATEROLE (or a superuser), never as a runtime
--   login role.
-- * Every table carries composite `D = (tenant_id, workspace_id, doc_id)` keys and
--   ENABLE + FORCE ROW LEVEL SECURITY bound to `maktab.tenant_id`, `maktab.workspace_id`,
--   and `maktab.region` through parameterized `pg_catalog.set_config(..., true)`.
-- * Runtime logins for collaboration are NOINHERIT, hold no direct grants, own nothing,
--   and belong to the single service role `maktab_collab` (`WITH INHERIT FALSE, SET TRUE`).
-- * `maktab_collab_definer` owns SECURITY DEFINER helpers; it is NOLOGIN, NOSUPERUSER,
--   NOBYPASSRLS, NOINHERIT, owns no table, and has no members. Every SECURITY DEFINER
--   function pins `SET search_path = pg_catalog, public, pg_temp`.
-- * Lock order matches Drive sharing/trash/move: lock `workspaces` (`FOR SHARE`) FIRST,
--   then `collab_rooms` (`FOR UPDATE`), eliminating deadlocks against concurrent revocations.
-- * Genesis gate: before inserting `collab_sources`, the same transaction verifies that
--   the caller (`maktab.actor_id`) is an active workspace member with read access to the
--   non-trashed Standard item (no trashed ancestor), that the upload passed quarantine
--   (`state = 'published'`, `verdict = 'complete'`) and was published as a Drive version
--   in the same workspace, and a composite FK binds `collab_manifests.doc_id` to
--   `collab_sources.source_item_id`.
-- * Restore fence & trash checks: room creation, lease acquisition, lease renewal, shallow
--   epoch transition, and WAL commits check `workspaces.reconcile_pending = false`,
--   `NOT auth_restore_pending()`, `drive_items.encryption_mode = 'standard'`, and that
--   neither the item nor any ancestor folder is trashed.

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
        SELECT 1
          FROM pg_catalog.pg_auth_members m
          JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
         WHERE m.member = v_oid
            OR (
                m.roleid = v_oid
                AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                         AND mr.rolcreaterole)
            )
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
-- `auth_restore_pending()` is owned by `maktab_preauth` (0609_identity_restore.sql), so a
-- non-superuser owner temporarily assumes `maktab_preauth` to grant EXECUTE and revokes it.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
        SET LOCAL ROLE maktab_preauth;
        GRANT EXECUTE ON FUNCTION public.auth_restore_pending() TO maktab_collab_definer;
        RESET ROLE;
        EXECUTE format(
            'REVOKE maktab_preauth FROM %I GRANTED BY %I',
            current_user, current_user
        );
    ELSE
        GRANT EXECUTE ON FUNCTION public.auth_restore_pending() TO maktab_collab_definer;
    END IF;
END
$$;
GRANT SELECT ON workspaces, drive_items, item_ancestors, versions, quarantine_uploads,
    workspace_members, group_members, acl_entries TO maktab_collab_definer;
-- A6: Strictly column-scoped grants on identity/session tables so `maktab_collab_definer`
-- can NEVER read session handle/CSRF/SID MACs, device JKT public keys, or refresh boxes.
GRANT SELECT (tenant_id, actor_id, status) ON org_members TO maktab_collab_definer;
GRANT SELECT (tenant_id, session_id, actor_id, revoked_at, idle_until, absolute_until)
    ON web_sessions TO maktab_collab_definer;
GRANT UPDATE (idle_until) ON web_sessions TO maktab_collab_definer;
GRANT SELECT (tenant_id, device_id, actor_id, status, revoked_at)
    ON devices TO maktab_collab_definer;
GRANT SELECT (tenant_id, id, device_id, revoked_at, absolute_until)
    ON grant_families TO maktab_collab_definer;
-- PostgreSQL requires column UPDATE privilege on `workspaces` for `SELECT ... FOR SHARE OF w`.
-- `maktab_collab_definer` never updates `workspaces`; it only takes `FOR SHARE` row locks
-- to serialize room commits and lease checks against concurrent sharing/revocation mutations.
GRANT UPDATE (acl_epoch) ON workspaces TO maktab_collab_definer;

CREATE POLICY quarantine_uploads_collab_read ON quarantine_uploads
    FOR SELECT TO maktab_collab_definer
    USING (
        drive_scope(tenant_id, workspace_id)
        AND EXISTS (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id))
    );

CREATE POLICY org_members_collab_read ON org_members
    FOR SELECT TO maktab_collab_definer
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY web_sessions_collab_read ON web_sessions
    FOR SELECT TO maktab_collab_definer
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY web_sessions_collab_touch ON web_sessions
    FOR UPDATE TO maktab_collab_definer
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY devices_collab_read ON devices
    FOR SELECT TO maktab_collab_definer
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY grant_families_collab_read ON grant_families
    FOR SELECT TO maktab_collab_definer
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid);

-- ---------------------------------------------------------------------------
-- 1. Genesis published-original gate on `collab_sources` + `doc_id = source_item_id` FK
-- ---------------------------------------------------------------------------

ALTER TABLE collab_sources
    ADD COLUMN source_item_id     uuid,
    ADD COLUMN source_version_seq bigint CHECK (source_version_seq IS NULL OR source_version_seq >= 1),
    ADD COLUMN source_upload_id   uuid,
    ADD COLUMN source_final_ref   bytea CHECK (source_final_ref IS NULL OR octet_length(source_final_ref) = 32),
    ADD CONSTRAINT collab_sources_blob_item_unique
        UNIQUE (tenant_id, workspace_id, blob_id, source_item_id);

-- Ties `collab_manifests.doc_id` (and transitively `collab_genesis.doc_id`) directly to
-- `collab_sources.source_item_id` so document X can never be created from file Y, and adds
-- envelope encryption columns (`dek_id`, `encrypted_manifest`) so no plaintext genesis
-- snapshot or user-controlled manifest part paths enter PostgreSQL.
-- Pre-existing unsealed rows (if any) have NULL `dek_id`/`encrypted_manifest` and are
-- rejected fail-closed on read; all new inserts MUST be sealed (`MKS1` envelope).
ALTER TABLE collab_manifests
    ADD COLUMN dek_id             uuid,
    ADD COLUMN encrypted_manifest bytea CHECK (encrypted_manifest IS NULL OR octet_length(encrypted_manifest) > 0),
    ADD CONSTRAINT collab_manifests_source_doc_fk
        FOREIGN KEY (tenant_id, workspace_id, source_blob_id, doc_id)
        REFERENCES collab_sources (tenant_id, workspace_id, blob_id, source_item_id)
        ON DELETE RESTRICT;

ALTER TABLE collab_genesis
    ADD COLUMN dek_id uuid;

CREATE FUNCTION collab_manifests_require_sealed()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    -- Standard MKS1 envelope starts with CBOR array(7) + text(4) + "MKS1" (0x87 64 4d 4b 53 31).
    IF NEW.dek_id IS NULL
       OR NEW.encrypted_manifest IS NULL
       OR octet_length(NEW.encrypted_manifest) < 48
       OR substring(NEW.encrypted_manifest FROM 1 FOR 6) <> E'\\x87644d4b5331'::bytea
       OR NEW.manifest_json <> '{"sealed":true,"version":1}'::jsonb THEN
        RAISE EXCEPTION 'collab_manifests must store an MKS1-sealed manifest payload with dek_id and redacted marker'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

REVOKE ALL ON FUNCTION collab_manifests_require_sealed() FROM PUBLIC;

CREATE TRIGGER collab_manifests_sealed_guard
    BEFORE INSERT ON collab_manifests
    FOR EACH ROW EXECUTE FUNCTION collab_manifests_require_sealed();

CREATE FUNCTION collab_genesis_require_sealed()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.dek_id IS NULL
       OR NEW.checkpoint_bytes IS NULL
       OR octet_length(NEW.checkpoint_bytes) < 48
       OR substring(NEW.checkpoint_bytes FROM 1 FOR 6) <> E'\\x87644d4b5331'::bytea THEN
        RAISE EXCEPTION 'collab_genesis.checkpoint_bytes must be MKS1-sealed with dek_id'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

REVOKE ALL ON FUNCTION collab_genesis_require_sealed() FROM PUBLIC;

CREATE TRIGGER collab_genesis_sealed_guard
    BEFORE INSERT ON collab_genesis
    FOR EACH ROW EXECUTE FUNCTION collab_genesis_require_sealed();

-- Enforces in the same transaction that every new `collab_sources` row links to a Standard
-- upload that passed scanning (`state = 'published'`, `verdict = 'complete'`), was published
-- as a Drive version in the same workspace, has no trashed ancestor, and is readable by the
-- bound caller (`maktab.actor_id`) under the Drive ACL path rules.
CREATE FUNCTION collab_sources_published_gate()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_region             text;
    v_actor              uuid;
    v_member_kind        text;
    v_min_restricted     integer;
    v_now                timestamptz := pg_catalog.clock_timestamp();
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

    v_actor := nullif(pg_catalog.current_setting('maktab.actor_id', true), '')::uuid;
    IF v_actor IS NULL THEN
        RAISE EXCEPTION 'collab genesis requires bound actor_id' USING ERRCODE = 'MK401';
    END IF;

    IF public.auth_restore_pending() THEN
        RAISE EXCEPTION 'identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;

    -- Lock workspace row FOR SHARE first (same lock order as Drive sharing/trash).
    PERFORM 1
      FROM public.workspaces w
     WHERE w.tenant_id = NEW.tenant_id
       AND w.workspace_id = NEW.workspace_id
       AND w.home_region = v_region
       AND NOT w.reconcile_pending
       FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'workspace missing, wrong region, or restore-fenced'
            USING ERRCODE = 'MK503';
    END IF;

    -- Verify source item is a live (non-trashed, no trashed ancestor) Standard item.
    IF NOT EXISTS (
        SELECT 1
          FROM public.drive_items i
         WHERE i.tenant_id = NEW.tenant_id
           AND i.workspace_id = NEW.workspace_id
           AND i.item_id = NEW.source_item_id
           AND i.encryption_mode = 'standard'
           AND i.trashed_at IS NULL
           AND NOT EXISTS (
               SELECT 1
                 FROM public.item_ancestors ia
                 JOIN public.drive_items anc
                   ON anc.tenant_id = ia.tenant_id
                  AND anc.workspace_id = ia.workspace_id
                  AND anc.item_id = ia.ancestor_id
                WHERE ia.tenant_id = i.tenant_id
                  AND ia.workspace_id = i.workspace_id
                  AND ia.descendant_id = i.item_id
                  AND anc.trashed_at IS NOT NULL
           )
    ) THEN
        RAISE EXCEPTION 'collab genesis requires a live Standard item in the same workspace'
            USING ERRCODE = 'MK409';
    END IF;

    -- Verify the caller is an active, non-expired workspace principal with read permission
    -- on `NEW.source_item_id` (respecting `restricted` boundaries along `item_ancestors`).
    SELECT m.kind
      INTO v_member_kind
      FROM public.workspace_members m
     WHERE m.tenant_id = NEW.tenant_id
       AND m.workspace_id = NEW.workspace_id
       AND m.principal_id = v_actor
       AND m.active
       AND (m.expires_at IS NULL OR m.expires_at > v_now);

    IF NOT FOUND THEN
        RAISE EXCEPTION 'caller is not an active workspace member'
            USING ERRCODE = 'MK409';
    END IF;

    SELECT coalesce(min(ia.depth), 2147483647)
      INTO v_min_restricted
      FROM public.item_ancestors ia
      JOIN public.drive_items anc
        ON anc.tenant_id = ia.tenant_id
       AND anc.workspace_id = ia.workspace_id
       AND anc.item_id = ia.ancestor_id
     WHERE ia.tenant_id = NEW.tenant_id
       AND ia.workspace_id = NEW.workspace_id
       AND ia.descendant_id = NEW.source_item_id
       AND anc.boundary = 'restricted';

    IF NOT EXISTS (
        SELECT 1
          FROM public.item_ancestors ia
          JOIN public.drive_items anc
            ON anc.tenant_id = ia.tenant_id
           AND anc.workspace_id = ia.workspace_id
           AND anc.item_id = ia.ancestor_id
         WHERE ia.tenant_id = NEW.tenant_id
           AND ia.workspace_id = NEW.workspace_id
           AND ia.descendant_id = NEW.source_item_id
           AND ia.depth <= v_min_restricted
           AND (
               anc.owner_id = v_actor
               OR EXISTS (
                   SELECT 1
                     FROM public.acl_entries a
                    WHERE a.tenant_id = ia.tenant_id
                      AND a.workspace_id = ia.workspace_id
                      AND a.item_id = ia.ancestor_id
                      AND a.role >= 1
                      AND (
                          (a.subject_kind = 'user' AND a.subject_id = v_actor)
                          OR (
                              a.subject_kind = 'group'
                              AND EXISTS (
                                  SELECT 1
                                    FROM public.group_members gm
                                   WHERE gm.tenant_id = a.tenant_id
                                     AND gm.workspace_id = a.workspace_id
                                     AND gm.group_id = a.subject_id
                                     AND gm.principal_id = v_actor
                              )
                          )
                          OR (
                              v_member_kind = 'member'
                              AND a.subject_kind = 'workspace'
                              AND a.subject_id = NEW.workspace_id
                          )
                      )
               )
           )
    ) THEN
        RAISE EXCEPTION 'caller does not have read access to genesis source item'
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

REVOKE ALL ON FUNCTION collab_sources_published_gate() FROM PUBLIC;

CREATE TRIGGER collab_sources_require_published_upload
    BEFORE INSERT ON collab_sources
    FOR EACH ROW EXECUTE FUNCTION collab_sources_published_gate();

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
        GRANT CREATE ON SCHEMA public TO maktab_collab_definer;
    END IF;
END
$$;
ALTER FUNCTION collab_sources_published_gate() OWNER TO maktab_collab_definer;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer;
        EXECUTE format(
            'REVOKE maktab_collab_definer FROM %I GRANTED BY %I',
            current_user, current_user
        );
    END IF;
END
$$;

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
    dek_id           uuid NOT NULL,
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
    dek_id              uuid NOT NULL,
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
    epoch           integer NOT NULL CHECK (epoch >= 1),
    dek_id          uuid NOT NULL,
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
-- * `collab_rooms`: INSERT/SELECT + column-scoped UPDATE ONLY on non-lease/non-epoch columns.
--   `lease_owner`, `lease_until`, `writer_fence`, `epoch`, and `policy_rev` can ONLY be
--   mutated through the dedicated SECURITY DEFINER lease/epoch functions.
-- * `collab_checkpoints`: INSERT/SELECT/UPDATE (status only).
-- * `collab_outbox`: INSERT/SELECT/UPDATE (dispatched_at only).
-- * `collab_peer_hwm`: INSERT/SELECT/UPDATE.
GRANT SELECT, INSERT ON collab_rooms TO maktab_collab;
GRANT UPDATE (head_lsn, floor_lsn, checkpoint_id, prev_checkpoint_id, acl_generation, restore_generation)
    ON collab_rooms TO maktab_collab;
GRANT SELECT, INSERT ON collab_changes TO maktab_collab;
GRANT SELECT, INSERT ON collab_receipts TO maktab_collab;
GRANT SELECT, INSERT, UPDATE (status) ON collab_checkpoints TO maktab_collab;
GRANT SELECT, INSERT, UPDATE (dispatched_at) ON collab_outbox TO maktab_collab;
GRANT SELECT, INSERT, UPDATE ON collab_peer_hwm TO maktab_collab;

GRANT SELECT, UPDATE ON collab_rooms TO maktab_collab_definer;
GRANT SELECT, DELETE ON collab_changes TO maktab_collab_definer;
GRANT SELECT, UPDATE (status) ON collab_checkpoints TO maktab_collab_definer;

-- ---------------------------------------------------------------------------
-- 4. Database-clock lease, restore-fence/trash check, shallow publish, and guarded pruning
-- ---------------------------------------------------------------------------

-- Read live access, restore-fence, and trash state (including trashed ancestor folders)
-- of `p_doc_id` in the bound workspace and region.
CREATE FUNCTION collab_room_access_state(p_doc_id uuid)
RETURNS TABLE (
    acl_epoch            bigint,
    restore_generation   uuid,
    reconcile_pending    boolean,
    identity_fenced      boolean,
    encryption_mode      text,
    home_region          text,
    trashed              boolean
)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT w.acl_epoch,
           w.restore_generation,
           w.reconcile_pending,
           public.auth_restore_pending() AS identity_fenced,
           i.encryption_mode::text,
           w.home_region,
           (
               i.trashed_at IS NOT NULL
               OR EXISTS (
                   SELECT 1
                     FROM public.item_ancestors ia
                     JOIN public.drive_items anc
                       ON anc.tenant_id = ia.tenant_id
                      AND anc.workspace_id = ia.workspace_id
                      AND anc.item_id = ia.ancestor_id
                    WHERE ia.tenant_id = i.tenant_id
                      AND ia.workspace_id = i.workspace_id
                      AND ia.descendant_id = i.item_id
                      AND anc.trashed_at IS NOT NULL
               )
           ) AS trashed
      FROM public.workspaces w
      JOIN public.drive_items i
        ON i.tenant_id = w.tenant_id
       AND i.workspace_id = w.workspace_id
       AND i.item_id = p_doc_id
     WHERE public.drive_scope(w.tenant_id, w.workspace_id)
       AND w.home_region = pg_catalog.current_setting('maktab.region', true);
$$;

-- Same as `collab_room_access_state`, but locks the workspace row `FOR SHARE` FIRST
-- (matching Drive sharing/trash/move lock order) so a concurrent revocation or trash
-- cannot commit between this check and the caller's WAL commit in the same transaction.
CREATE FUNCTION collab_room_access_state_locked(p_doc_id uuid)
RETURNS TABLE (
    acl_epoch            bigint,
    restore_generation   uuid,
    reconcile_pending    boolean,
    identity_fenced      boolean,
    encryption_mode      text,
    home_region          text,
    trashed              boolean
)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_w record;
    v_i record;
    v_trashed boolean;
BEGIN
    SELECT w.tenant_id, w.workspace_id, w.acl_epoch, w.restore_generation,
           w.reconcile_pending, w.home_region
      INTO v_w
      FROM public.workspaces w
     WHERE public.drive_scope(w.tenant_id, w.workspace_id)
       AND w.home_region = pg_catalog.current_setting('maktab.region', true)
       FOR SHARE;

    IF NOT FOUND THEN
        RETURN;
    END IF;

    SELECT i.encryption_mode::text AS encryption_mode, i.trashed_at
      INTO v_i
      FROM public.drive_items i
     WHERE i.tenant_id = v_w.tenant_id
       AND i.workspace_id = v_w.workspace_id
       AND i.item_id = p_doc_id;

    IF NOT FOUND THEN
        RETURN;
    END IF;

    v_trashed := v_i.trashed_at IS NOT NULL OR EXISTS (
        SELECT 1
          FROM public.item_ancestors ia
          JOIN public.drive_items anc
            ON anc.tenant_id = ia.tenant_id
           AND anc.workspace_id = ia.workspace_id
           AND anc.item_id = ia.ancestor_id
         WHERE ia.tenant_id = v_w.tenant_id
           AND ia.workspace_id = v_w.workspace_id
           AND ia.descendant_id = p_doc_id
           AND anc.trashed_at IS NOT NULL
    );

    RETURN QUERY
    SELECT v_w.acl_epoch,
           v_w.restore_generation,
           v_w.reconcile_pending,
           public.auth_restore_pending(),
           v_i.encryption_mode,
           v_w.home_region,
           v_trashed;
END
$$;

-- Acquire a database-clock room writer lease (default 15 s) if no live owner holds it,
-- advancing `writer_fence` atomically. Locks `workspaces FOR SHARE` first, then checks
-- restore fences, Standard mode, and non-trashed item + ancestor chain before locking
-- `collab_rooms FOR UPDATE`.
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
    v_access       record;
    v_room         public.collab_rooms%ROWTYPE;
    v_new_fence    bigint;
    v_new_until    timestamptz;
BEGIN
    IF p_owner IS NULL OR p_ttl_ms IS NULL OR p_ttl_ms < 1000 OR p_ttl_ms > 60000 THEN
        RAISE EXCEPTION 'invalid lease arguments' USING ERRCODE = 'MK409';
    END IF;

    SELECT * INTO v_access FROM public.collab_room_access_state_locked(p_doc_id);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'room workspace or item not found in bound region' USING ERRCODE = 'MK404';
    END IF;
    IF v_access.identity_fenced OR v_access.reconcile_pending THEN
        RAISE EXCEPTION 'workspace or identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    IF v_access.encryption_mode <> 'standard' THEN
        RAISE EXCEPTION 'vault items cannot open server-validated collab rooms' USING ERRCODE = 'MK409';
    END IF;
    IF v_access.trashed THEN
        RAISE EXCEPTION 'trashed item cannot open collab room' USING ERRCODE = 'MK404';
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
           acl_generation = v_access.acl_epoch,
           restore_generation = v_access.restore_generation
     WHERE tenant_id = v_room.tenant_id
       AND workspace_id = v_room.workspace_id
       AND doc_id = v_room.doc_id;

    RETURN QUERY SELECT v_new_fence, v_new_until, v_access.acl_epoch, v_access.restore_generation;
END
$$;

-- Renew an active database-clock lease for `(p_owner, p_fence)`. Fails closed if the
-- fence was superseded, expired, trashed (self or ancestor), or a restore fence became
-- active. Also syncs `acl_generation` and `restore_generation` to the live workspace row
-- so unrelated sharing changes or completed restores never stall subsequent edits.
CREATE FUNCTION collab_room_renew_lease(
    p_doc_id uuid,
    p_owner  uuid,
    p_fence  bigint,
    p_ttl_ms integer
)
RETURNS TABLE (
    lease_until        timestamptz,
    acl_epoch          bigint,
    restore_generation uuid
)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now       timestamptz := pg_catalog.clock_timestamp();
    v_access    record;
    v_new_until timestamptz;
BEGIN
    IF p_owner IS NULL OR p_ttl_ms IS NULL OR p_ttl_ms < 1000 OR p_ttl_ms > 60000 THEN
        RAISE EXCEPTION 'invalid lease arguments' USING ERRCODE = 'MK409';
    END IF;

    SELECT * INTO v_access FROM public.collab_room_access_state_locked(p_doc_id);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'room workspace or item not found in bound region' USING ERRCODE = 'MK404';
    END IF;
    IF v_access.identity_fenced OR v_access.reconcile_pending THEN
        RAISE EXCEPTION 'workspace or identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    IF v_access.encryption_mode <> 'standard' THEN
        RAISE EXCEPTION 'vault items cannot renew collab room lease' USING ERRCODE = 'MK409';
    END IF;
    IF v_access.trashed THEN
        RAISE EXCEPTION 'trashed item cannot renew collab room lease' USING ERRCODE = 'MK404';
    END IF;

    v_new_until := v_now + (p_ttl_ms::text || ' milliseconds')::interval;
    UPDATE public.collab_rooms r
       SET lease_until = v_new_until,
           acl_generation = v_access.acl_epoch,
           restore_generation = v_access.restore_generation
     WHERE public.drive_scope(r.tenant_id, r.workspace_id)
       AND r.doc_id = p_doc_id
       AND r.home_region = pg_catalog.current_setting('maktab.region', true)
       AND r.lease_owner = p_owner
       AND r.writer_fence = p_fence
       AND r.lease_until > v_now;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'collab room lease expired or fenced' USING ERRCODE = 'MK412';
    END IF;
    RETURN QUERY SELECT v_new_until, v_access.acl_epoch, v_access.restore_generation;
END
$$;

-- Atomically publish a verified shallow epoch transition, requiring live lease, exact
-- `expected_epoch`, `expected_fence`, and exact `expected_head_lsn` so a concurrently
-- committed `H + 1` edit can never be stranded across the epoch boundary.
CREATE FUNCTION collab_room_publish_shallow_epoch(
    p_doc_id            uuid,
    p_owner             uuid,
    p_expected_epoch    integer,
    p_expected_fence    bigint,
    p_expected_head_lsn bigint,
    p_archived_cp_id    uuid,
    p_shallow_cp_id     uuid
)
RETURNS TABLE (
    new_epoch integer,
    new_fence bigint
)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now       timestamptz := pg_catalog.clock_timestamp();
    v_access    record;
    v_room      public.collab_rooms%ROWTYPE;
    v_new_epoch integer;
    v_new_fence bigint;
BEGIN
    SELECT * INTO v_access FROM public.collab_room_access_state_locked(p_doc_id);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'room workspace or item not found in bound region' USING ERRCODE = 'MK404';
    END IF;
    IF v_access.identity_fenced OR v_access.reconcile_pending THEN
        RAISE EXCEPTION 'workspace or identity restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    IF v_access.encryption_mode <> 'standard' OR v_access.trashed THEN
        RAISE EXCEPTION 'item not eligible for shallow epoch transition' USING ERRCODE = 'MK409';
    END IF;

    SELECT * INTO v_room
      FROM public.collab_rooms r
     WHERE public.drive_scope(r.tenant_id, r.workspace_id)
       AND r.doc_id = p_doc_id
       AND r.home_region = pg_catalog.current_setting('maktab.region', true)
       FOR UPDATE;

    IF NOT FOUND
       OR v_room.lease_owner IS DISTINCT FROM p_owner
       OR v_room.writer_fence <> p_expected_fence
       OR v_room.lease_until IS NULL
       OR v_room.lease_until <= v_now
       OR v_room.epoch <> p_expected_epoch
       OR v_room.head_lsn <> p_expected_head_lsn THEN
        RAISE EXCEPTION 'shallow epoch CAS mismatch (lease, fence, epoch, or concurrent head_lsn)'
            USING ERRCODE = 'MK412';
    END IF;

    v_new_epoch := p_expected_epoch + 1;
    v_new_fence := p_expected_fence + 1;

    UPDATE public.collab_checkpoints c
       SET status = 'archived'
     WHERE c.tenant_id = v_room.tenant_id
       AND c.workspace_id = v_room.workspace_id
       AND c.doc_id = v_room.doc_id
       AND c.checkpoint_id = p_archived_cp_id
       AND c.epoch = p_expected_epoch
       AND c.cut_kind = 'full'
       AND c.at_lsn = p_expected_head_lsn;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'missing archived old-epoch full checkpoint for shallow transition'
            USING ERRCODE = 'MK409';
    END IF;

    UPDATE public.collab_checkpoints c
       SET status = 'verified'
     WHERE c.tenant_id = v_room.tenant_id
       AND c.workspace_id = v_room.workspace_id
       AND c.doc_id = v_room.doc_id
       AND c.checkpoint_id = p_shallow_cp_id
       AND c.epoch = v_new_epoch
       AND c.cut_kind = 'shallow'
       AND c.at_lsn = p_expected_head_lsn;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'missing verified shallow checkpoint for shallow transition'
            USING ERRCODE = 'MK409';
    END IF;

    UPDATE public.collab_rooms
       SET prev_checkpoint_id = p_archived_cp_id,
           checkpoint_id = p_shallow_cp_id,
           epoch = v_new_epoch,
           writer_fence = v_new_fence,
           floor_lsn = p_expected_head_lsn,
           acl_generation = v_access.acl_epoch,
           restore_generation = v_access.restore_generation
     WHERE tenant_id = v_room.tenant_id
       AND workspace_id = v_room.workspace_id
       AND doc_id = v_room.doc_id;

    RETURN QUERY SELECT v_new_epoch, v_new_fence;
END
$$;

-- Guarded hot-WAL pruning:
-- * For `full` checkpoints: requires a previous verified/archived rollback checkpoint at
--   `prev_checkpoint_id` AND restricts pruning to `p_up_to <= prev_checkpoint.at_lsn` so
--   the previous checkpoint's full replay range `(prev_at_lsn + 1)..=head_lsn` is ALWAYS
--   preserved for fallback recovery if the latest checkpoint blob is corrupt.
-- * For `shallow` checkpoints: requires an archived old-epoch full checkpoint covering
--   `p_up_to`, and prunes only prior-epoch rows `lsn <= p_up_to AND epoch < active.epoch`.
-- * `collab_receipts` are NEVER pruned here.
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
    v_room       public.collab_rooms%ROWTYPE;
    v_cp_lsn     bigint;
    v_cp_kind    text;
    v_cp_epoch   integer;
    v_prev_lsn   bigint;
    v_deleted    bigint;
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
    IF v_room.checkpoint_id IS NULL OR p_up_to < 0 OR p_up_to > v_room.floor_lsn THEN
        RAISE EXCEPTION 'cannot prune above verified floor_lsn' USING ERRCODE = 'MK409';
    END IF;

    SELECT c.at_lsn, c.cut_kind, c.epoch
      INTO v_cp_lsn, v_cp_kind, v_cp_epoch
      FROM public.collab_checkpoints c
     WHERE c.tenant_id = v_room.tenant_id
       AND c.workspace_id = v_room.workspace_id
       AND c.doc_id = v_room.doc_id
       AND c.checkpoint_id = v_room.checkpoint_id
       AND c.status = 'verified';

    IF NOT FOUND OR v_cp_lsn < p_up_to THEN
        RAISE EXCEPTION 'active checkpoint does not cover prune boundary' USING ERRCODE = 'MK409';
    END IF;

    IF v_cp_kind = 'full' THEN
        IF v_room.prev_checkpoint_id IS NULL THEN
            RAISE EXCEPTION 'cannot prune without previous verified rollback checkpoint'
                USING ERRCODE = 'MK409';
        END IF;

        SELECT p.at_lsn INTO v_prev_lsn
          FROM public.collab_checkpoints p
         WHERE p.tenant_id = v_room.tenant_id
           AND p.workspace_id = v_room.workspace_id
           AND p.doc_id = v_room.doc_id
           AND p.checkpoint_id = v_room.prev_checkpoint_id
           AND p.status IN ('verified', 'archived');

        IF NOT FOUND THEN
            RAISE EXCEPTION 'previous rollback checkpoint is missing or unverified'
                USING ERRCODE = 'MK409';
        END IF;

        IF p_up_to > v_prev_lsn THEN
            RAISE EXCEPTION 'cannot prune above previous rollback checkpoint at_lsn %', v_prev_lsn
                USING ERRCODE = 'MK409';
        END IF;

        DELETE FROM public.collab_changes ch
         WHERE ch.tenant_id = v_room.tenant_id
           AND ch.workspace_id = v_room.workspace_id
           AND ch.doc_id = v_room.doc_id
           AND ch.lsn <= p_up_to;
    ELSE
        -- Shallow-epoch exception: require an archived prior-epoch full checkpoint covering p_up_to.
        IF NOT EXISTS (
            SELECT 1
              FROM public.collab_checkpoints a
             WHERE a.tenant_id = v_room.tenant_id
               AND a.workspace_id = v_room.workspace_id
               AND a.doc_id = v_room.doc_id
               AND a.cut_kind = 'full'
               AND a.status = 'archived'
               AND a.epoch < v_cp_epoch
               AND a.at_lsn >= p_up_to
        ) THEN
            RAISE EXCEPTION 'shallow prune requires archived old-epoch full checkpoint covering boundary'
                USING ERRCODE = 'MK409';
        END IF;

        DELETE FROM public.collab_changes ch
         WHERE ch.tenant_id = v_room.tenant_id
           AND ch.workspace_id = v_room.workspace_id
           AND ch.doc_id = v_room.doc_id
           AND ch.lsn <= p_up_to
           AND ch.epoch < v_cp_epoch;
    END IF;

    GET DIAGNOSTICS v_deleted = ROW_COUNT;
    RETURN v_deleted;
END
$$;

-- Check an actor's live workspace membership (matching `drive/acl.rs` `MemberRow::is_current`,
-- i.e. `active AND (expires_at IS NULL OR expires_at > clock_timestamp())`) AND required
-- login session (`web_sessions` or `grant_families` + `devices` + `org_members`) against the
-- authoritative DATABASE clock. Fails closed if `p_auth_kind` or `p_auth_id` is NULL.
-- Distinguishes `deny_reason = 'session_expired'` (idle/absolute timeout on an unrevoked
-- session of an active member) from `deny_reason = 'revoked'` (membership removed/expired,
-- explicit logout, or device/org revocation).
CREATE FUNCTION collab_actor_access_state(
    p_actor_id  uuid,
    p_auth_kind text,
    p_auth_id   uuid
)
RETURNS TABLE (
    allowed              boolean,
    deny_reason          text,
    effective_expires_at timestamptz,
    db_now               timestamptz
)
LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now      timestamptz := pg_catalog.clock_timestamp();
    v_tenant   uuid;
    v_ws       uuid;
    v_mem_exp  timestamptz;
    v_ws_row   record;
    v_gf_row   record;
    v_sess_exp timestamptz;
    v_eff_exp  timestamptz;
BEGIN
    v_tenant := nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid;
    v_ws := nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid;
    IF p_actor_id IS NULL OR p_auth_kind IS NULL OR p_auth_id IS NULL
       OR v_tenant IS NULL OR v_ws IS NULL
       OR NOT public.drive_scope(v_tenant, v_ws) THEN
        RETURN QUERY SELECT false, 'revoked'::text, NULL::timestamptz, v_now;
        RETURN;
    END IF;

    SELECT m.expires_at
      INTO v_mem_exp
      FROM public.workspace_members m
     WHERE m.tenant_id = v_tenant
       AND m.workspace_id = v_ws
       AND m.principal_id = p_actor_id
       AND m.active
       AND (m.expires_at IS NULL OR m.expires_at > v_now);

    IF NOT FOUND THEN
        RETURN QUERY SELECT false, 'revoked'::text, NULL::timestamptz, v_now;
        RETURN;
    END IF;

    v_eff_exp := v_mem_exp;

    IF p_auth_kind = 'web' THEN
        SELECT ws.revoked_at, ws.idle_until, ws.absolute_until, om.status AS org_status
          INTO v_ws_row
          FROM public.web_sessions ws
          JOIN public.org_members om
            ON om.tenant_id = ws.tenant_id
           AND om.actor_id = ws.actor_id
         WHERE ws.tenant_id = v_tenant
           AND ws.session_id = p_auth_id
           AND ws.actor_id = p_actor_id;

        IF NOT FOUND OR v_ws_row.revoked_at IS NOT NULL OR v_ws_row.org_status <> 'active' THEN
            RETURN QUERY SELECT false, 'revoked'::text, NULL::timestamptz, v_now;
            RETURN;
        END IF;

        v_sess_exp := least(v_ws_row.idle_until, v_ws_row.absolute_until);
        IF v_sess_exp <= v_now THEN
            RETURN QUERY SELECT false, 'session_expired'::text, v_sess_exp, v_now;
            RETURN;
        END IF;
    ELSIF p_auth_kind = 'native' THEN
        SELECT gf.revoked_at AS gf_revoked, gf.absolute_until,
               d.status AS dev_status, d.revoked_at AS dev_revoked,
               om.status AS org_status
          INTO v_gf_row
          FROM public.grant_families gf
          JOIN public.devices d
            ON d.tenant_id = gf.tenant_id
           AND d.device_id = gf.device_id
          JOIN public.org_members om
            ON om.tenant_id = d.tenant_id
           AND om.actor_id = d.actor_id
         WHERE gf.tenant_id = v_tenant
           AND gf.id = p_auth_id
           AND d.actor_id = p_actor_id;

        IF NOT FOUND OR v_gf_row.gf_revoked IS NOT NULL OR v_gf_row.dev_revoked IS NOT NULL
           OR v_gf_row.dev_status <> 'active' OR v_gf_row.org_status <> 'active' THEN
            RETURN QUERY SELECT false, 'revoked'::text, NULL::timestamptz, v_now;
            RETURN;
        END IF;

        v_sess_exp := v_gf_row.absolute_until;
        IF v_sess_exp <= v_now THEN
            RETURN QUERY SELECT false, 'session_expired'::text, v_sess_exp, v_now;
            RETURN;
        END IF;
    ELSE
        RETURN QUERY SELECT false, 'revoked'::text, NULL::timestamptz, v_now;
        RETURN;
    END IF;

    IF v_eff_exp IS NULL OR v_sess_exp < v_eff_exp THEN
        v_eff_exp := v_sess_exp;
    END IF;

    RETURN QUERY SELECT true, NULL::text, v_eff_exp, v_now;
END
$$;

-- A4: Batched single-query check of all open subscribers on the 1 s periodic room tick.
CREATE FUNCTION collab_actors_access_state(
    p_actor_ids  uuid[],
    p_auth_kinds text[],
    p_auth_ids   uuid[]
)
RETURNS TABLE (
    idx                  integer,
    allowed              boolean,
    deny_reason          text,
    effective_expires_at timestamptz,
    db_now               timestamptz
)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT u.ord::integer AS idx,
           st.allowed,
           st.deny_reason,
           st.effective_expires_at,
           st.db_now
      FROM unnest(p_actor_ids, p_auth_kinds, p_auth_ids)
           WITH ORDINALITY AS u(actor_id, auth_kind, auth_id, ord)
      CROSS JOIN LATERAL public.collab_actor_access_state(u.actor_id, u.auth_kind, u.auth_id) AS st
     ORDER BY u.ord ASC;
$$;

-- A1(b): Narrow SECURITY DEFINER renewal of `web_sessions.idle_until` on real user socket
-- activity (accepted edits or user-input presence, throttled ~60 s).
-- * Updates `idle_until` alone, never lowers it, and never extends past `absolute_until`.
-- * Touches no revoked, already-expired, or inactive-member session.
-- * Does nothing while `auth_restore_pending()` or `workspaces.reconcile_pending` is true
--   so a restored old session can never be kept alive across a restore fence.
-- * Executable ONLY by `maktab_collab`, scoped to the caller's own actor, session, tenant,
--   workspace, and home region.
CREATE FUNCTION collab_touch_web_session(
    p_actor_id   uuid,
    p_session_id uuid,
    p_idle_secs  integer DEFAULT 1800
)
RETURNS timestamptz
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_now      timestamptz := pg_catalog.clock_timestamp();
    v_tenant   uuid;
    v_ws       uuid;
    v_region   text;
    v_actor    uuid;
    v_new_idle timestamptz;
BEGIN
    v_tenant := nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid;
    v_ws := nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid;
    v_region := pg_catalog.current_setting('maktab.region', true);
    v_actor := nullif(pg_catalog.current_setting('maktab.actor_id', true), '')::uuid;

    IF p_actor_id IS NULL OR p_session_id IS NULL
       OR v_tenant IS NULL OR v_ws IS NULL OR v_actor IS NULL
       OR v_actor <> p_actor_id
       OR v_region IS NULL OR v_region NOT IN ('me-ksa', 'eu', 'us', 'ae')
       OR NOT public.drive_scope(v_tenant, v_ws)
       OR p_idle_secs IS NULL OR p_idle_secs < 60 OR p_idle_secs > 1800 THEN
        RETURN NULL;
    END IF;

    IF public.auth_restore_pending() THEN
        RETURN NULL;
    END IF;

    UPDATE public.web_sessions ws
       SET idle_until = least(ws.absolute_until, v_now + (p_idle_secs::text || ' seconds')::interval)
      FROM public.org_members om,
           public.workspaces w,
           public.workspace_members wm
     WHERE ws.tenant_id = v_tenant
       AND ws.session_id = p_session_id
       AND ws.actor_id = p_actor_id
       AND ws.revoked_at IS NULL
       AND ws.idle_until > v_now
       AND ws.absolute_until > v_now
       AND om.tenant_id = ws.tenant_id
       AND om.actor_id = ws.actor_id
       AND om.status = 'active'
       AND w.tenant_id = v_tenant
       AND w.workspace_id = v_ws
       AND w.home_region = v_region
       AND NOT w.reconcile_pending
       AND wm.tenant_id = v_tenant
       AND wm.workspace_id = v_ws
       AND wm.principal_id = p_actor_id
       AND wm.active
       AND (wm.expires_at IS NULL OR wm.expires_at > v_now)
       AND least(ws.absolute_until, v_now + (p_idle_secs::text || ' seconds')::interval) > ws.idle_until
     RETURNING ws.idle_until INTO v_new_idle;

    RETURN v_new_idle;
END
$$;

REVOKE ALL ON FUNCTION
    collab_room_access_state(uuid),
    collab_room_access_state_locked(uuid),
    collab_actor_access_state(uuid, text, uuid),
    collab_actors_access_state(uuid[], text[], uuid[]),
    collab_touch_web_session(uuid, uuid, integer),
    collab_room_acquire_lease(uuid, uuid, integer),
    collab_room_renew_lease(uuid, uuid, bigint, integer),
    collab_room_publish_shallow_epoch(uuid, uuid, integer, bigint, bigint, uuid, uuid),
    collab_prune_covered_changes(uuid, bigint, bigint)
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION
    collab_room_access_state(uuid),
    collab_room_access_state_locked(uuid),
    collab_actor_access_state(uuid, text, uuid),
    collab_actors_access_state(uuid[], text[], uuid[]),
    collab_touch_web_session(uuid, uuid, integer),
    collab_room_acquire_lease(uuid, uuid, integer),
    collab_room_renew_lease(uuid, uuid, bigint, integer),
    collab_room_publish_shallow_epoch(uuid, uuid, integer, bigint, bigint, uuid, uuid),
    collab_prune_covered_changes(uuid, bigint, bigint)
TO maktab_collab;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
        GRANT CREATE ON SCHEMA public TO maktab_collab_definer;
    END IF;
END
$$;

ALTER FUNCTION collab_room_access_state(uuid) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_room_access_state_locked(uuid) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_actor_access_state(uuid, text, uuid) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_actors_access_state(uuid[], text[], uuid[]) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_touch_web_session(uuid, uuid, integer) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_room_acquire_lease(uuid, uuid, integer) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_room_renew_lease(uuid, uuid, bigint, integer) OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_room_publish_shallow_epoch(uuid, uuid, integer, bigint, bigint, uuid, uuid)
    OWNER TO maktab_collab_definer;
ALTER FUNCTION collab_prune_covered_changes(uuid, bigint, bigint) OWNER TO maktab_collab_definer;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer;
        EXECUTE format(
            'REVOKE maktab_collab_definer FROM %I GRANTED BY %I',
            current_user, current_user
        );
    END IF;
END
$$;

COMMIT;

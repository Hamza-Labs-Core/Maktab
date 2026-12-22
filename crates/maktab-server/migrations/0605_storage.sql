-- 0605_storage.sql - S04-04 Standard envelope storage and the immutable mode boundary,
-- on the Drive schema of 0601_drive.sql and the sharing model of 0602_acl.sql.
--
-- Applied independently in every regional database after 0401_identity.sql,
-- 0601_drive.sql and 0602_acl.sql. Nothing here is replicated across regions.
--
-- * NOTE: this migration refuses to run when `blobs` holds any row. Every blob must
--   carry its item and mode, and a Standard blob its write reservation; rows written
--   before this migration have neither, and there is no safe default. A region that
--   already stores Drive blobs needs a data migration first.
--
-- * NOTE: like 0601_drive.sql this MUST run as the database owner with CREATEROLE (or a
--   superuser), never as a runtime login role. It verifies cluster service roles and
--   creates SECURITY DEFINER functions.
-- * There is one schema. This migration adds no second workspace, item, closure or
--   version table: it extends `workspaces`, `drive_items`, `blobs` and `versions`.
-- * `drive_items.encryption_mode` is the single source of the protection mode. It is a
--   non-null enum fixed at creation, and `vault` is generated from it. `item_identities`
--   binds an item ID to one mode forever, so deleting and reusing an ID cannot change it.
--   Blobs, versions, write reservations and the search index reference the mode through
--   composite keys. There is no in-place conversion.
-- * A Standard blob needs a same-workspace key generation and a write reservation with a
--   unique (dek_id, salt). A Vault blob has no server key and no server-produced purpose.
-- * Only wrapped keys and the KMS key version are stored. Key references are names and
--   must be approved for the workspace home region.
-- * Every table ENABLEs and FORCEs row-level security with the Drive scope: each
--   transaction binds `search_path`, `maktab.tenant_id`, `maktab.workspace_id` and
--   `maktab.region` (and `maktab.actor_id` for object creation) through parameterized
--   `pg_catalog.set_config(..., true)` right after `SET LOCAL ROLE`. A missing scope
--   matches no rows.
-- * Storage runs under the Drive service roles. `maktab_drive_app` serves requests and
--   cannot change keys; `maktab_drive_admin` manages keys, rotation and workspace policy.
-- * Sharing is not defined here. Grants, groups, invitations and share links are the
--   tables of 0602_acl.sql, and `workspaces.acl_epoch` is the single counter that
--   revokes access. Creating an item writes its creator grant into `acl_entries`.
--
-- Restricted functions raise SQLSTATE MK401 (no scope), MK404 (not found) and MK409
-- (conflict or immutable).

BEGIN;

-- Worker and indexer service roles, verified the same way 0601_drive.sql verifies the
-- Drive roles. Roles are cluster wide, so concurrent migrations may race on creation.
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
    FOREACH r IN ARRAY ARRAY['maktab_worker', 'maktab_indexer'] LOOP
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
            RAISE EXCEPTION 'storage service role % must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
             WHERE m.member = v_oid
        ) THEN
            RAISE EXCEPTION 'storage service role % must not belong to other roles', r;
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
            RAISE EXCEPTION 'storage service role % has unexpected privileged or inheriting member', r;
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
                                  'maktab_worker', 'maktab_indexer')
               AND NOT (m1.admin_option AND NOT m1.inherit_option AND NOT m1.set_option
                        AND mr.rolcreaterole)
        ) THEN
            RAISE EXCEPTION 'storage service role % shares a login member with another service role', r;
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
            RAISE EXCEPTION 'storage service role % must not own the database or any object in it', r;
        END IF;
    END LOOP;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_worker, maktab_indexer;

-- Owner of the SECURITY DEFINER functions of this file. It is not a superuser, does not
-- bypass row-level security and owns no table, so those functions run under the same
-- scope policies as the request that calls them. No login is ever a member of it.
--
-- `maktab_epoch_fence_definer` owns only the gateway epoch fence below. It is the one
-- role with a policy that reaches another workspace's gateway rows, and that policy is
-- limited to the workspace whose epoch the fence is moving right now.
--
-- Both roles are verified when they already exist, NOINHERIT included: a role created
-- earlier by hand with INHERIT, a login or a membership stops the migration.
DO $$
DECLARE
    r text;
    v_oid oid;
    v_ok boolean;
BEGIN
    FOREACH r IN ARRAY ARRAY['maktab_storage_definer', 'maktab_epoch_fence_definer'] LOOP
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

GRANT USAGE ON SCHEMA public TO maktab_storage_definer, maktab_epoch_fence_definer;

-- The one-step blob migration below cannot derive sealed digests for existing rows.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM blobs) THEN
        RAISE EXCEPTION '0605_storage.sql needs an empty blobs table';
    END IF;
END
$$;

CREATE TYPE encryption_mode AS ENUM ('standard', 'vault');
CREATE TYPE workspace_key_status AS ENUM ('active', 'retiring', 'disabled', 'retired');

-- Transaction-local actor. NULL when unbound.
CREATE FUNCTION storage_actor()
RETURNS uuid
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT nullif(pg_catalog.current_setting('maktab.actor_id', true), '')::pg_catalog.uuid;
$$;

-- Approved regional key references: kms://<region>/<provider>/<key>. me-ksa is limited to
-- domestic sites. No in-memory or test provider is accepted here.
CREATE FUNCTION storage_kek_ref_approved(p_kek_ref text, p_region text)
RETURNS boolean
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT coalesce(
        CASE p_region
            WHEN 'me-ksa' THEN (p_kek_ref COLLATE "C")
                ~ '^kms://me-ksa/(cranl-ksa|oci-riyadh|oci-jeddah|gcp-dammam)/[a-z0-9-]{1,64}$'
            WHEN 'eu' THEN (p_kek_ref COLLATE "C") ~ '^kms://eu/cranl-eu/[a-z0-9-]{1,64}$'
            WHEN 'us' THEN (p_kek_ref COLLATE "C") ~ '^kms://us/cranl-us/[a-z0-9-]{1,64}$'
            ELSE false
        END,
        false);
$$;

CREATE FUNCTION storage_reject_change()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION '% rows are permanent', TG_TABLE_NAME USING ERRCODE = 'MK409';
END
$$;

-- Workspaces: the organization ceiling and the legal hold. `acl_epoch` is the single
-- generation that invalidates outstanding grants.

ALTER TABLE workspaces
    -- Organization ceiling intersected with every document grant.
    ADD COLUMN ceiling_bits integer NOT NULL DEFAULT 255
        CONSTRAINT workspaces_ceiling_bits_range CHECK (ceiling_bits BETWEEN 0 AND 255),
    ADD COLUMN legal_hold boolean NOT NULL DEFAULT false;

CREATE FUNCTION workspaces_epoch_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.acl_epoch < OLD.acl_epoch THEN
        RAISE EXCEPTION 'acl_epoch never decreases' USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER workspaces_epoch_monotonic BEFORE UPDATE OF acl_epoch ON workspaces
    FOR EACH ROW EXECUTE FUNCTION workspaces_epoch_guard();

-- The organization ceiling is intersected with every role, and decisions are cached and
-- gateway grants signed per epoch. A ceiling change that left the epoch where it was
-- would keep both alive under the old ceiling, so it must move the epoch in the same
-- statement (`storage::pg::PgStorageTx::set_workspace_policy` does).
CREATE FUNCTION workspaces_ceiling_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.ceiling_bits IS DISTINCT FROM OLD.ceiling_bits
       AND NEW.acl_epoch <= OLD.acl_epoch THEN
        RAISE EXCEPTION 'a ceiling change must move acl_epoch' USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER workspaces_ceiling_moves_epoch BEFORE UPDATE OF ceiling_bits ON workspaces
    FOR EACH ROW EXECUTE FUNCTION workspaces_ceiling_guard();

-- The R2 blob gateway (0301) signs each grant over the `generation` of its
-- drive_access_grants row and refuses a grant whose generation is no longer current.
-- `acl_epoch` is the one counter that revokes access in a workspace, so every move of it
-- moves those generations too: a gateway grant issued before the ACL changed stops
-- working at the gateway's own generation check, and the next grant is issued from the
-- new state. Runs as maktab_epoch_fence_definer because the role that moves the epoch
-- has no right on the gateway's table. That role's only policy admits the rows of the
-- workspace named in `maktab.epoch_fence`, which is set here for the one UPDATE and
-- cleared right after it. A revoked row is left as it is: it grants nothing to fence,
-- and its generation is the epoch from which a restore reconcile lets the ACL decide
-- again (`blob_access_project` lifts a revocation only for a newer epoch).
CREATE FUNCTION workspaces_epoch_fences_gateway()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM pg_catalog.set_config('maktab.epoch_fence',
        NEW.tenant_id::text || '/' || NEW.workspace_id::text, true);
    UPDATE public.drive_access_grants
       SET generation = generation + 1, updated_at = pg_catalog.clock_timestamp()
     WHERE tenant_id = NEW.tenant_id AND workspace_id = NEW.workspace_id
       AND NOT revoked;
    PERFORM pg_catalog.set_config('maktab.epoch_fence', '', true);
    RETURN NULL;
END
$$;

CREATE TRIGGER workspaces_epoch_fences_gateway AFTER UPDATE OF acl_epoch ON workspaces
    FOR EACH ROW WHEN (NEW.acl_epoch IS DISTINCT FROM OLD.acl_epoch)
    EXECUTE FUNCTION workspaces_epoch_fences_gateway();
REVOKE ALL ON FUNCTION workspaces_epoch_fences_gateway() FROM PUBLIC;

-- Items: the mode.

-- Permanent registry: an item ID belongs to one mode forever.
CREATE TABLE item_identities (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    item_id         uuid NOT NULL,
    encryption_mode encryption_mode NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, item_id),
    CONSTRAINT item_identities_mode_key
        UNIQUE (tenant_id, workspace_id, item_id, encryption_mode),
    CONSTRAINT item_identities_workspace_fk FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id) ON DELETE RESTRICT
);

CREATE TRIGGER item_identities_permanent BEFORE UPDATE OR DELETE ON item_identities
    FOR EACH ROW EXECUTE FUNCTION storage_reject_change();
CREATE TRIGGER item_identities_no_truncate BEFORE TRUNCATE ON item_identities
    FOR EACH STATEMENT EXECUTE FUNCTION storage_reject_change();

ALTER TABLE drive_items ADD COLUMN encryption_mode encryption_mode;

UPDATE drive_items
   SET encryption_mode = CASE WHEN vault THEN 'vault' ELSE 'standard' END::encryption_mode;

INSERT INTO item_identities (tenant_id, workspace_id, item_id, encryption_mode)
SELECT tenant_id, workspace_id, item_id, encryption_mode FROM drive_items;

ALTER TABLE drive_items ALTER COLUMN encryption_mode SET NOT NULL;
ALTER TABLE drive_items DROP COLUMN vault;

ALTER TABLE drive_items
    -- Kept for Drive code that reads a boolean. The mode is the only stored fact.
    ADD COLUMN vault boolean
        GENERATED ALWAYS AS (encryption_mode = 'vault'::encryption_mode) STORED,
    ADD CONSTRAINT drive_items_mode_key
        UNIQUE (tenant_id, workspace_id, item_id, encryption_mode),
    ADD CONSTRAINT drive_items_identity_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES item_identities (tenant_id, workspace_id, item_id, encryption_mode);

-- Every new item registers its identity. A reused ID keeps its first mode: the insert
-- below does nothing and the item row then fails drive_items_identity_fk.
CREATE FUNCTION bind_item_identity()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    INSERT INTO public.item_identities (tenant_id, workspace_id, item_id, encryption_mode)
    VALUES (NEW.tenant_id, NEW.workspace_id, NEW.item_id, NEW.encryption_mode)
    ON CONFLICT (tenant_id, workspace_id, item_id) DO NOTHING;
    RETURN NEW;
END
$$;

CREATE TRIGGER bind_item_identity BEFORE INSERT ON drive_items
    FOR EACH ROW EXECUTE FUNCTION bind_item_identity();

-- The Drive guards read the mode. A generated column has no value yet in a BEFORE
-- trigger, so they must not read `vault`.
CREATE OR REPLACE FUNCTION freeze_drive_item() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.item_id, NEW.kind, NEW.encryption_mode)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.item_id, OLD.kind, OLD.encryption_mode) THEN
        RAISE EXCEPTION 'immutable drive item binding';
    END IF;
    IF OLD.parent_id IS NULL AND NEW.parent_id IS NOT NULL THEN
        RAISE EXCEPTION 'root folder cannot be moved';
    END IF;
    IF OLD.parent_id IS NOT NULL AND NEW.parent_id IS NULL THEN
        RAISE EXCEPTION 'non-root item cannot become root';
    END IF;
    IF OLD.trashed_at IS NULL AND NEW.trashed_at IS NOT NULL THEN
        NEW.trashed_at := pg_catalog.date_trunc('second', pg_catalog.statement_timestamp());
        NEW.purge_after := NEW.trashed_at + interval '720 hours';
    ELSIF OLD.trashed_at IS NOT NULL AND NEW.trashed_at IS NOT NULL
          AND (NEW.trashed_at IS DISTINCT FROM OLD.trashed_at
               OR NEW.purge_after IS DISTINCT FROM OLD.purge_after) THEN
        RAISE EXCEPTION 'trashed_at cannot be modified while trashed';
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION validate_drive_item_parent() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    p_kind text;
    p_mode public.encryption_mode;
    p_parent uuid;
    v_vault boolean;
    p_vault boolean;
BEGIN
    IF TG_OP = 'INSERT' AND NEW.trashed_at IS NOT NULL THEN
        RAISE EXCEPTION 'new drive item cannot start trashed';
    END IF;
    IF NEW.parent_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT kind, encryption_mode, parent_id
      INTO p_kind, p_mode, p_parent
      FROM public.drive_items
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND item_id = NEW.parent_id;
    IF p_kind IS NULL THEN
        RAISE EXCEPTION 'missing parent folder';
    END IF;
    IF p_kind <> 'folder' THEN
        RAISE EXCEPTION 'parent must be a folder';
    END IF;
    v_vault := NEW.encryption_mode = 'vault';
    p_vault := p_mode = 'vault';
    IF p_vault AND NOT v_vault THEN
        RAISE EXCEPTION 'vault boundary violation';
    END IF;
    IF TG_OP = 'UPDATE'
       AND v_vault
       AND NOT p_vault
       AND NOT (p_parent IS NULL AND NEW.trashed_at IS NOT NULL) THEN
        RAISE EXCEPTION 'vault boundary violation';
    END IF;
    RETURN NEW;
END;
$$;

-- The insert rule of 0603_share_hardening.sql, reading the mode for the same reason: a
-- Vault item may be inserted only under another Vault item or directly under the
-- workspace root.
CREATE OR REPLACE FUNCTION validate_vault_insert() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    p_mode public.encryption_mode;
    p_parent uuid;
BEGIN
    IF NEW.encryption_mode <> 'vault' OR NEW.parent_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT encryption_mode, parent_id
      INTO p_mode, p_parent
      FROM public.drive_items
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND item_id = NEW.parent_id;
    -- A missing parent is refused by `validate_drive_item_parent`.
    IF FOUND AND p_mode <> 'vault' AND p_parent IS NOT NULL THEN
        RAISE EXCEPTION 'vault boundary violation';
    END IF;
    RETURN NEW;
END;
$$;

-- The remaining Drive trigger functions get the same pinned search_path, ending in
-- pg_temp so a temporary object can never shadow a table they read.
ALTER FUNCTION freeze_home() SET search_path = pg_catalog, public, pg_temp;
ALTER FUNCTION forbid_root_delete() SET search_path = pg_catalog, public, pg_temp;
ALTER FUNCTION verify_item_closure_depth1() SET search_path = pg_catalog, public, pg_temp;
ALTER FUNCTION verify_ancestors_closure_depth1() SET search_path = pg_catalog, public, pg_temp;

-- Moves cannot create a cycle: the deferred closure triggers of 0601_drive.sql require
-- every ancestor of the new parent as an ancestor of the moved item, and a cycle would
-- need the item as its own ancestor at a depth above zero, which item_ancestors rejects.

-- Keys.

CREATE TABLE workspace_keys (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    dek_id       uuid NOT NULL,
    generation   bigint NOT NULL CHECK (generation >= 1),
    kek_ref      text COLLATE "C" NOT NULL,
    kek_version  integer NOT NULL CHECK (kek_version >= 1),
    -- KMS output only. The plaintext key never reaches the database.
    wrapped_dek  bytea NOT NULL CHECK (octet_length(wrapped_dek) BETWEEN 40 AND 1024),
    status       workspace_key_status NOT NULL DEFAULT 'active',
    -- Earliest retirement (backup retention), set when the generation is rotated out.
    retain_until timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, dek_id),
    CONSTRAINT workspace_keys_dek_id_key UNIQUE (dek_id),
    CONSTRAINT workspace_keys_generation_key UNIQUE (tenant_id, workspace_id, generation),
    CONSTRAINT workspace_keys_workspace_fk FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id) ON DELETE RESTRICT
);

-- One active write generation per workspace.
CREATE UNIQUE INDEX workspace_keys_one_active
    ON workspace_keys (tenant_id, workspace_id) WHERE status = 'active';

CREATE FUNCTION workspace_keys_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_region text;
BEGIN
    SELECT w.home_region INTO v_region
      FROM public.workspaces w
     WHERE w.tenant_id = NEW.tenant_id AND w.workspace_id = NEW.workspace_id;
    IF v_region IS NULL OR NOT public.storage_kek_ref_approved(NEW.kek_ref, v_region) THEN
        RAISE EXCEPTION 'key reference is not approved for the workspace region'
            USING ERRCODE = 'MK409';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF (NEW.tenant_id, NEW.workspace_id, NEW.dek_id, NEW.generation, NEW.kek_ref)
           IS DISTINCT FROM
           (OLD.tenant_id, OLD.workspace_id, OLD.dek_id, OLD.generation, OLD.kek_ref) THEN
            RAISE EXCEPTION 'key identity is immutable' USING ERRCODE = 'MK409';
        END IF;
        IF NEW.kek_version < OLD.kek_version THEN
            RAISE EXCEPTION 'key wrapping never moves to an older version'
                USING ERRCODE = 'MK409';
        END IF;
        IF NEW.status IS DISTINCT FROM OLD.status AND NOT (
            (OLD.status = 'active' AND NEW.status IN ('retiring', 'disabled'))
            OR (OLD.status = 'retiring' AND NEW.status IN ('disabled', 'retired'))
        ) THEN
            RAISE EXCEPTION 'key status transition is not allowed' USING ERRCODE = 'MK409';
        END IF;
    ELSIF NEW.status <> 'active' THEN
        RAISE EXCEPTION 'a new key generation starts active' USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER workspace_keys_guarded BEFORE INSERT OR UPDATE ON workspace_keys
    FOR EACH ROW EXECUTE FUNCTION workspace_keys_guard();

-- Salt and complete write dimensions, reserved before the envelope is published. The
-- row outlives the item, so it references the permanent identity and not the item.
-- `object_id` and `version` are the envelope object and version bound into the sealed
-- header (`blobs.object_id`, `blobs.object_version`).
CREATE TABLE write_reservations (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id      uuid NOT NULL,
    object_id    uuid NOT NULL,
    version      bigint NOT NULL CHECK (version >= 1),
    -- 1 original, 2 CRDT update, 3 snapshot, 4 preservation manifest, 5 projection,
    -- 6 preview, 7 tile, 8 extraction, 9 attachment, 10 export, 11 signed PDF,
    -- 12 quarantine.
    purpose      smallint NOT NULL CHECK (purpose BETWEEN 1 AND 12),
    dek_id       uuid NOT NULL,
    salt         bytea NOT NULL CHECK (octet_length(salt) = 32),
    chunk_count  integer NOT NULL CHECK (chunk_count BETWEEN 1 AND 16384),
    total_len    bigint NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    -- Standard items only: a Vault item can never reserve a server-side write.
    encryption_mode encryption_mode NOT NULL DEFAULT 'standard'
        CONSTRAINT write_reservations_standard_only CHECK (encryption_mode = 'standard'),
    PRIMARY KEY (dek_id, salt),
    CONSTRAINT write_reservations_scope_key
        UNIQUE (dek_id, salt, tenant_id, workspace_id, item_id, object_id, version, purpose),
    CONSTRAINT write_reservations_bounds
        CHECK (total_len >= 0 AND total_len <= chunk_count::bigint * 4194304),
    CONSTRAINT write_reservations_key_fk FOREIGN KEY (tenant_id, workspace_id, dek_id)
        REFERENCES workspace_keys (tenant_id, workspace_id, dek_id) ON DELETE RESTRICT,
    CONSTRAINT write_reservations_identity_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES item_identities (tenant_id, workspace_id, item_id, encryption_mode)
);

CREATE INDEX write_reservations_scope_idx ON write_reservations (tenant_id, workspace_id);

CREATE TRIGGER write_reservations_permanent BEFORE UPDATE OR DELETE ON write_reservations
    FOR EACH ROW EXECUTE FUNCTION storage_reject_change();
CREATE TRIGGER write_reservations_no_truncate BEFORE TRUNCATE ON write_reservations
    FOR EACH STATEMENT EXECUTE FUNCTION storage_reject_change();

-- Blobs: the envelope pointer of one stored representation.

ALTER TABLE blobs
    -- The item that first stored the blob. A deduplicated blob may serve other items of
    -- the same mode; versions enforce that below.
    ADD COLUMN item_id uuid NOT NULL,
    ADD COLUMN encryption_mode encryption_mode NOT NULL,
    ADD COLUMN purpose_code smallint NOT NULL,
    ADD COLUMN schema_ver smallint NOT NULL
        CONSTRAINT blobs_schema_ver_positive CHECK (schema_ver >= 1),
    -- SHA-256 of the stored bytes, the compare-and-swap token of an envelope swap.
    ADD COLUMN sealed_digest bytea NOT NULL
        CONSTRAINT blobs_sealed_digest_len CHECK (octet_length(sealed_digest) = 32),
    ALTER COLUMN dek_id DROP NOT NULL,
    ALTER COLUMN key_version DROP NOT NULL,
    ALTER COLUMN salt DROP NOT NULL;

ALTER TABLE blobs
    ADD CONSTRAINT blobs_purpose_code_matches CHECK (
        purpose_code BETWEEN 1 AND 12 AND purpose_code = CASE purpose
            WHEN 'original' THEN 1
            WHEN 'crdt_update' THEN 2
            WHEN 'snapshot' THEN 3
            WHEN 'manifest' THEN 4
            WHEN 'projection' THEN 5
            WHEN 'preview' THEN 6
            WHEN 'tile' THEN 7
            WHEN 'extraction' THEN 8
            WHEN 'attachment' THEN 9
            WHEN 'export' THEN 10
            WHEN 'signed_pdf' THEN 11
            WHEN 'quarantine' THEN 12
            ELSE 0
        END
    ),
    -- Standard requires a wrapped-key reference. Vault forbids a server key and allows
    -- only client-encrypted purposes (original, CRDT update, snapshot, preservation
    -- manifest, client-encrypted projection, attachment): no server derivative, export,
    -- signed PDF or quarantine.
    ADD CONSTRAINT blobs_mode_shape CHECK (
        (encryption_mode = 'standard' AND dek_id IS NOT NULL AND key_version IS NOT NULL
            AND salt IS NOT NULL)
        OR (encryption_mode = 'vault' AND dek_id IS NULL AND key_version IS NULL
            AND salt IS NULL AND purpose_code IN (1, 2, 3, 4, 5, 9))
    ),
    ADD CONSTRAINT blobs_mode_key UNIQUE (tenant_id, workspace_id, blob_id, encryption_mode),
    ADD CONSTRAINT blobs_identity_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES item_identities (tenant_id, workspace_id, item_id, encryption_mode),
    ADD CONSTRAINT blobs_key_fk FOREIGN KEY (tenant_id, workspace_id, dek_id)
        REFERENCES workspace_keys (tenant_id, workspace_id, dek_id) ON DELETE RESTRICT,
    -- The envelope must have been reserved for exactly this scope.
    ADD CONSTRAINT blobs_reservation_fk
        FOREIGN KEY (dek_id, salt, tenant_id, workspace_id, item_id, object_id,
                     object_version, purpose_code)
        REFERENCES write_reservations
            (dek_id, salt, tenant_id, workspace_id, item_id, object_id, version, purpose);

CREATE INDEX blobs_key_idx ON blobs (tenant_id, workspace_id, dek_id);

-- The logical blob is immutable; only the physical envelope pointer may be swapped. New
-- envelopes need the active key generation, and a swap may also target a retiring one.
-- SECURITY DEFINER so the key row can be locked against a concurrent rotation without
-- giving the request role any right on keys.
CREATE FUNCTION blobs_guard()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_status public.workspace_key_status;
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF (NEW.tenant_id, NEW.workspace_id, NEW.blob_id, NEW.object_id, NEW.item_id,
            NEW.encryption_mode, NEW.purpose, NEW.purpose_code, NEW.object_version,
            NEW.schema_ver, NEW.size_bytes)
           IS DISTINCT FROM
           (OLD.tenant_id, OLD.workspace_id, OLD.blob_id, OLD.object_id, OLD.item_id,
            OLD.encryption_mode, OLD.purpose, OLD.purpose_code, OLD.object_version,
            OLD.schema_ver, OLD.size_bytes) THEN
            RAISE EXCEPTION 'blob scope, purpose and encryption mode are immutable'
                USING ERRCODE = 'MK409';
        END IF;
        IF NEW.dek_id IS NOT DISTINCT FROM OLD.dek_id
           AND NEW.salt IS NOT DISTINCT FROM OLD.salt THEN
            RETURN NEW;
        END IF;
    END IF;
    IF NEW.dek_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT k.status INTO v_status
      FROM public.workspace_keys k
     WHERE k.tenant_id = NEW.tenant_id
       AND k.workspace_id = NEW.workspace_id
       AND k.dek_id = NEW.dek_id
       FOR SHARE;
    IF NOT FOUND THEN
        -- blobs_key_fk reports the missing key.
        RETURN NEW;
    END IF;
    IF TG_OP = 'INSERT' AND v_status <> 'active' THEN
        RAISE EXCEPTION 'a new envelope needs the active key generation'
            USING ERRCODE = 'MK409';
    END IF;
    IF v_status NOT IN ('active', 'retiring') THEN
        RAISE EXCEPTION 'an envelope cannot move to a disabled or retired key generation'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER blobs_guarded BEFORE INSERT OR UPDATE ON blobs
    FOR EACH ROW EXECUTE FUNCTION blobs_guard();

-- Versions: the mode chain. A version carries the mode of its item, and its four blobs
-- must carry the same mode, so a Standard item can never point at a Vault blob or the
-- other way round, even when a blob is deduplicated across items.

ALTER TABLE versions
    ADD COLUMN encryption_mode encryption_mode NOT NULL,
    ADD CONSTRAINT versions_item_mode_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES drive_items (tenant_id, workspace_id, item_id, encryption_mode),
    ADD CONSTRAINT versions_original_mode_fk
        FOREIGN KEY (tenant_id, workspace_id, original, encryption_mode)
        REFERENCES blobs (tenant_id, workspace_id, blob_id, encryption_mode),
    ADD CONSTRAINT versions_snapshot_mode_fk
        FOREIGN KEY (tenant_id, workspace_id, snapshot, encryption_mode)
        REFERENCES blobs (tenant_id, workspace_id, blob_id, encryption_mode),
    ADD CONSTRAINT versions_manifest_mode_fk
        FOREIGN KEY (tenant_id, workspace_id, manifest, encryption_mode)
        REFERENCES blobs (tenant_id, workspace_id, blob_id, encryption_mode),
    ADD CONSTRAINT versions_projection_mode_fk
        FOREIGN KEY (tenant_id, workspace_id, projection, encryption_mode)
        REFERENCES blobs (tenant_id, workspace_id, blob_id, encryption_mode);

-- The mode comes from the item row, never from the request.
CREATE FUNCTION bind_version_mode()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    NEW.encryption_mode := (
        SELECT i.encryption_mode
          FROM public.drive_items i
         WHERE i.tenant_id = NEW.tenant_id
           AND i.workspace_id = NEW.workspace_id
           AND i.item_id = NEW.item_id
    );
    RETURN NEW;
END
$$;

CREATE TRIGGER bind_version_mode BEFORE INSERT ON versions
    FOR EACH ROW EXECUTE FUNCTION bind_version_mode();

-- Idempotent item creation.

CREATE TABLE idempotency_keys (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    actor_id        uuid NOT NULL,
    idempotency_key text COLLATE "C" NOT NULL
                    CHECK (octet_length(idempotency_key) BETWEEN 1 AND 128),
    body_digest     bytea NOT NULL CHECK (octet_length(body_digest) = 32),
    item_id         uuid NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, actor_id, idempotency_key),
    CONSTRAINT idempotency_keys_workspace_fk FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id) ON DELETE RESTRICT
);

-- Standard-only search index. Search exposes terms to authorized regional database
-- processing; it is not a zero-knowledge index, and a Vault item can never satisfy the
-- parent reference.
CREATE TABLE standard_search_index (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    item_id         uuid NOT NULL,
    version         bigint NOT NULL CHECK (version >= 1),
    encryption_mode encryption_mode NOT NULL DEFAULT 'standard'
        CONSTRAINT standard_search_index_standard_only CHECK (encryption_mode = 'standard'),
    terms           tsvector NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, item_id),
    CONSTRAINT standard_search_index_item_fk
        FOREIGN KEY (tenant_id, workspace_id, item_id, encryption_mode)
        REFERENCES drive_items (tenant_id, workspace_id, item_id, encryption_mode)
        ON DELETE CASCADE
);

CREATE INDEX standard_search_index_terms_idx ON standard_search_index USING gin (terms);

-- Row-level security: the Drive scope on every workspace-owned table.

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'item_identities', 'workspace_keys', 'write_reservations',
        'idempotency_keys', 'standard_search_index'
    ] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY storage_only ON %I USING
            (drive_scope(tenant_id, workspace_id) AND EXISTS
             (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))
            WITH CHECK (drive_scope(tenant_id, workspace_id) AND EXISTS
             (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))', t);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', t);
    END LOOP;
END
$$;

-- Restricted functions.

-- The bound scope of a SECURITY DEFINER function, checked against the home region the
-- same way the workspaces policy does. Raises MK401 when unbound and MK404 when the
-- workspace is not in this region.
CREATE FUNCTION storage_require_scope(OUT o_tenant uuid, OUT o_workspace uuid)
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    o_tenant := nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid;
    o_workspace := nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid;
    IF o_tenant IS NULL OR o_workspace IS NULL THEN
        RAISE EXCEPTION 'no workspace scope' USING ERRCODE = 'MK401';
    END IF;
    PERFORM 1
       FROM public.workspaces w
      WHERE w.tenant_id = o_tenant
        AND w.workspace_id = o_workspace
        AND w.home_region = pg_catalog.current_setting('maktab.region', true);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'workspace not found' USING ERRCODE = 'MK404';
    END IF;
END
$$;

-- Create an item with its closure rows, creator grant and idempotency record. Returns
-- true when created and false when the same key and body were already applied.
-- SECURITY DEFINER because no runtime role may write the idempotency records directly.
-- Every row it touches is keyed by the bound scope. The creator grant does not bump the
-- epoch: nothing could hold a grant on an item that did not exist.
CREATE FUNCTION storage_create_object(
    p_item uuid,
    p_mode encryption_mode,
    p_parent uuid,
    p_kind text,
    p_name text,
    p_idempotency_key text,
    p_body_digest bytea
)
RETURNS boolean
LANGUAGE plpgsql VOLATILE
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_actor uuid := public.storage_actor();
    v_digest bytea;
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.storage_require_scope() s;
    IF v_actor IS NULL THEN
        RAISE EXCEPTION 'no actor scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT k.body_digest INTO v_digest
      FROM public.idempotency_keys k
     WHERE k.tenant_id = v_tenant
       AND k.workspace_id = v_workspace
       AND k.actor_id = v_actor
       AND k.idempotency_key = p_idempotency_key;
    IF FOUND THEN
        IF v_digest = p_body_digest THEN
            RETURN false;
        END IF;
        RAISE EXCEPTION 'idempotency key reused with a different body'
            USING ERRCODE = 'MK409';
    END IF;
    IF p_mode IS NULL THEN
        RAISE EXCEPTION 'an explicit encryption mode is required' USING ERRCODE = 'MK409';
    END IF;
    IF p_parent IS NULL THEN
        RAISE EXCEPTION 'a parent folder is required' USING ERRCODE = 'MK409';
    END IF;
    -- A reused ID keeps its original mode.
    INSERT INTO public.item_identities (tenant_id, workspace_id, item_id, encryption_mode)
    VALUES (v_tenant, v_workspace, p_item, p_mode)
    ON CONFLICT (tenant_id, workspace_id, item_id) DO NOTHING;
    IF NOT EXISTS (
        SELECT 1
          FROM public.item_identities i
         WHERE i.tenant_id = v_tenant
           AND i.workspace_id = v_workspace
           AND i.item_id = p_item
           AND i.encryption_mode = p_mode
    ) THEN
        RAISE EXCEPTION 'item ID is bound to another encryption mode'
            USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO public.drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name,
                                    owner_id, encryption_mode)
    VALUES (v_tenant, v_workspace, p_item, p_parent, p_kind, p_name, v_actor, p_mode);
    INSERT INTO public.item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id,
                                       depth)
    SELECT v_tenant, v_workspace, a.ancestor_id, p_item, a.depth + 1
      FROM public.item_ancestors a
     WHERE a.tenant_id = v_tenant
       AND a.workspace_id = v_workspace
       AND a.descendant_id = p_parent
    UNION ALL
    SELECT v_tenant, v_workspace, p_item, p_item, 0;
    -- The creator's grant is `drive_items.owner_id`: 0602_acl.sql resolves the owner from
    -- that column and never stores an Owner row in `acl_entries` (roles there are 0..3).
    INSERT INTO public.idempotency_keys (tenant_id, workspace_id, actor_id, idempotency_key,
                                         body_digest, item_id)
    VALUES (v_tenant, v_workspace, v_actor, p_idempotency_key, p_body_digest, p_item);
    RETURN true;
END
$$;

-- Compare-and-swap the physical envelope of an unchanged logical Standard blob. The new
-- (dek_id, salt) must be reserved for the same envelope scope, and blobs_guard allows
-- only an active or retiring target generation. SECURITY INVOKER: row-level security and
-- the column grants of the calling role still apply.
CREATE FUNCTION storage_swap_envelope(
    p_blob_id bytea,
    p_old_digest bytea,
    p_dek_id uuid,
    p_key_version integer,
    p_salt bytea,
    p_storage_mac bytea,
    p_sealed_digest bytea
)
RETURNS boolean
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    UPDATE public.blobs
       SET dek_id = p_dek_id,
           key_version = p_key_version,
           salt = p_salt,
           storage_mac = p_storage_mac,
           sealed_digest = p_sealed_digest
     WHERE tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid
       AND workspace_id
           = nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid
       AND blob_id = p_blob_id
       AND encryption_mode = 'standard'
       AND state = 'ready'
       AND sealed_digest = p_old_digest;
    RETURN FOUND;
END
$$;

-- Install the next key generation as the only active one. The previous active
-- generation becomes decrypt-only until its retention time. SECURITY INVOKER.
CREATE FUNCTION storage_rotate_active_key(
    p_dek_id uuid,
    p_generation bigint,
    p_kek_ref text,
    p_kek_version integer,
    p_wrapped_dek bytea,
    p_retain_old_until timestamptz
)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid;
    v_workspace uuid
        := nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid;
    v_latest bigint;
BEGIN
    IF v_tenant IS NULL OR v_workspace IS NULL THEN
        RAISE EXCEPTION 'no workspace scope' USING ERRCODE = 'MK401';
    END IF;
    PERFORM 1
       FROM public.workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
        FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'workspace not found' USING ERRCODE = 'MK404';
    END IF;
    SELECT coalesce(max(k.generation), 0) INTO v_latest
      FROM public.workspace_keys k
     WHERE k.tenant_id = v_tenant AND k.workspace_id = v_workspace;
    IF p_generation <> v_latest + 1 THEN
        RAISE EXCEPTION 'key generation is not the next one' USING ERRCODE = 'MK409';
    END IF;
    UPDATE public.workspace_keys
       SET status = 'retiring', retain_until = p_retain_old_until
     WHERE tenant_id = v_tenant AND workspace_id = v_workspace AND status = 'active';
    INSERT INTO public.workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                       kek_version, wrapped_dek, status)
    VALUES (v_tenant, v_workspace, p_dek_id, p_generation, p_kek_ref, p_kek_version,
            p_wrapped_dek, 'active');
END
$$;

-- Grants.

REVOKE ALL ON FUNCTION
    storage_actor(),
    storage_kek_ref_approved(text, text),
    storage_reject_change(),
    workspaces_epoch_guard(),
    workspaces_ceiling_guard(),
    bind_item_identity(),
    workspace_keys_guard(),
    blobs_guard(),
    bind_version_mode(),
    storage_require_scope(),
    storage_create_object(uuid, encryption_mode, uuid, text, text, text, bytea),
    storage_swap_envelope(bytea, bytea, uuid, integer, bytea, bytea, bytea),
    storage_rotate_active_key(uuid, bigint, text, integer, bytea, timestamptz)
FROM PUBLIC;

GRANT USAGE ON TYPE encryption_mode, workspace_key_status
    TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin, maktab_worker, maktab_indexer;

-- Request role: reads keys and policy, reserves writes and registers identities through
-- the item insert. It cannot write keys, the mode or the idempotency records directly.
GRANT SELECT ON item_identities, workspace_keys, write_reservations,
    idempotency_keys, standard_search_index TO maktab_drive_app;
GRANT INSERT ON item_identities, write_reservations TO maktab_drive_app;
GRANT EXECUTE ON FUNCTION
    storage_create_object(uuid, encryption_mode, uuid, text, text, text, bytea)
TO maktab_drive_app;

-- Admin role: workspace policy, key generations, rotation and envelope swaps.
GRANT EXECUTE ON FUNCTION storage_kek_ref_approved(text, text) TO maktab_drive_admin;
GRANT SELECT, INSERT ON item_identities TO maktab_drive_admin;
GRANT UPDATE (ceiling_bits, legal_hold) ON workspaces TO maktab_drive_admin;
GRANT SELECT, INSERT ON workspace_keys, write_reservations TO maktab_drive_admin;
GRANT UPDATE (kek_version, wrapped_dek, status, retain_until) ON workspace_keys
    TO maktab_drive_admin;
GRANT SELECT ON blobs TO maktab_drive_admin;
GRANT UPDATE (dek_id, key_version, salt, storage_mac, sealed_digest) ON blobs
    TO maktab_drive_admin;
GRANT EXECUTE ON FUNCTION
    storage_swap_envelope(bytea, bytea, uuid, integer, bytea, bytea, bytea),
    storage_rotate_active_key(uuid, bigint, text, integer, bytea, timestamptz)
TO maktab_drive_admin;

-- The definer role: exactly what blobs_guard and storage_create_object read and write,
-- still filtered by the scope policies. Locking a key row FOR SHARE needs an UPDATE right
-- on one column; neither function updates a key, and workspace_keys_guard would refuse.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format(
            'GRANT maktab_storage_definer, maktab_epoch_fence_definer TO %I WITH INHERIT FALSE, SET TRUE',
            current_user
        );
        GRANT CREATE ON SCHEMA public TO maktab_storage_definer, maktab_epoch_fence_definer;
    END IF;
END
$$;

ALTER FUNCTION blobs_guard() OWNER TO maktab_storage_definer;
ALTER FUNCTION storage_create_object(uuid, encryption_mode, uuid, text, text, text, bytea)
    OWNER TO maktab_storage_definer;
-- The fence has its own owner: it reads and moves only the generation of gateway grants.
-- The trigger names the workspace whose epoch moved; the transaction that moved it may be
-- bound to no Drive scope at all, so the policy cannot go through drive_scope(). It goes
-- through the fence's own setting instead, which names exactly one workspace.
ALTER FUNCTION workspaces_epoch_fences_gateway() OWNER TO maktab_epoch_fence_definer;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_storage_definer, maktab_epoch_fence_definer;
        EXECUTE format(
            'REVOKE maktab_storage_definer, maktab_epoch_fence_definer FROM %I GRANTED BY %I',
            current_user, current_user
        );
    END IF;
END
$$;
GRANT SELECT (tenant_id, workspace_id, generation, revoked) ON drive_access_grants
    TO maktab_epoch_fence_definer;
GRANT UPDATE (generation, updated_at) ON drive_access_grants TO maktab_epoch_fence_definer;
CREATE POLICY drive_access_grants_epoch_fence ON drive_access_grants
    TO maktab_epoch_fence_definer
    USING (tenant_id::text || '/' || workspace_id::text
           = pg_catalog.current_setting('maktab.epoch_fence', true))
    WITH CHECK (tenant_id::text || '/' || workspace_id::text
                = pg_catalog.current_setting('maktab.epoch_fence', true));
GRANT USAGE ON TYPE encryption_mode, workspace_key_status TO maktab_storage_definer;
GRANT EXECUTE ON FUNCTION drive_scope(uuid, uuid), storage_actor(), storage_require_scope()
    TO maktab_storage_definer;
GRANT SELECT ON workspaces, workspace_keys TO maktab_storage_definer;
GRANT UPDATE (retain_until) ON workspace_keys TO maktab_storage_definer;
GRANT SELECT, INSERT ON drive_items, item_ancestors, item_identities, idempotency_keys
    TO maktab_storage_definer;

-- Workers read scoped rows only. A derivative is published by the request role after
-- the worker's job authorization has been redeemed, so a worker can never change ACLs,
-- keys, item modes, pointers or workspace policy.
GRANT EXECUTE ON FUNCTION drive_scope(uuid, uuid) TO maktab_worker, maktab_indexer;
GRANT SELECT ON workspaces, workspace_keys, drive_items, blobs, versions, write_reservations
    TO maktab_worker;

-- The indexing role maintains the Standard-only index and nothing else.
GRANT SELECT ON workspaces, drive_items, blobs, versions TO maktab_indexer;
GRANT SELECT, INSERT, UPDATE, DELETE ON standard_search_index TO maktab_indexer;

COMMIT;

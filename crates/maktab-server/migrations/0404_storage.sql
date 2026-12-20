-- 0404_storage.sql - S04-04 Standard envelope storage and the immutable mode boundary.
--
-- Applied independently in every regional database (me-ksa, eu, us) after
-- 0401_identity.sql. Nothing here is replicated across regions.
--
-- * Every row carries tenant_id and every child references its parent through the full
--   (tenant_id, workspace_id, object_id) prefix, so two tenants may reuse local IDs
--   without ever sharing a row.
-- * encryption_mode is a non-null enum fixed at object creation. Child rows reference
--   the parent INCLUDING its mode, triggers reject every update of mode, scope or home
--   region, the application role has no UPDATE grant on those columns, and
--   object_identities binds an object ID to one mode forever, so deleting and reusing an
--   ID cannot change it. There is no in-place conversion.
-- * Standard versions require a same-workspace wrapped key and a write reservation with
--   a unique (dek_id, salt). Vault versions forbid a server key and every
--   server-produced representation (derivatives, search, signing, quarantine).
-- * Only wrapped keys and the KMS key version are stored. Key references are names and
--   must be approved for the workspace home region.
-- * All tables ENABLE and FORCE row-level security for non-owner roles without
--   BYPASSRLS. The application binds `SET LOCAL maktab.tenant_id` and
--   `SET LOCAL maktab.actor_id` in each transaction; a missing scope matches no rows.
--
-- Restricted functions raise SQLSTATE MK401 (no scope), MK404 (not found), MK409
-- (conflict or immutable) and MK412 (stale head or grant).

BEGIN;

-- Roles are cluster wide, so concurrent migrations of separate databases may race here.
DO $$
DECLARE
    r text;
BEGIN
    FOREACH r IN ARRAY ARRAY['maktab_app', 'maktab_worker', 'maktab_indexer'] LOOP
        BEGIN
            EXECUTE format('CREATE ROLE %I NOLOGIN NOBYPASSRLS', r);
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END;
    END LOOP;
END
$$;

CREATE TYPE encryption_mode AS ENUM ('standard', 'vault');
CREATE TYPE workspace_key_status AS ENUM ('active', 'retiring', 'disabled', 'retired');

-- Transaction-local tenant scope. NULL when unbound, which matches no rows.
CREATE FUNCTION storage_tenant()
RETURNS uuid
LANGUAGE sql STABLE
AS $$
    SELECT nullif(current_setting('maktab.tenant_id', true), '')::uuid;
$$;

CREATE FUNCTION storage_actor()
RETURNS uuid
LANGUAGE sql STABLE
AS $$
    SELECT nullif(current_setting('maktab.actor_id', true), '')::uuid;
$$;

-- Approved regional key references: kms://<region>/<provider>/<key>. me-ksa is limited to
-- domestic sites. `local` is the in-memory test provider, refused in production by the
-- service configuration guard.
CREATE FUNCTION storage_kek_ref_approved(p_kek_ref text, p_region text)
RETURNS boolean
LANGUAGE sql IMMUTABLE
AS $$
    SELECT (p_kek_ref COLLATE "C") ~ (
        '^kms://' || p_region || '/('
        || CASE p_region
               WHEN 'me-ksa' THEN 'cranl-ksa|oci-riyadh|oci-jeddah|gcp-dammam|local'
               WHEN 'eu' THEN 'cranl-eu|local'
               WHEN 'us' THEN 'cranl-us|local'
               ELSE 'local'
           END
        || ')/[a-z0-9-]{1,64}$'
    );
$$;

-- A workspace is homed in the single region of its tenant.
ALTER TABLE org_identity_bindings
    ADD CONSTRAINT org_identity_bindings_tenant_region_key UNIQUE (tenant_id, region);

CREATE TABLE storage_workspaces (
    tenant_id      uuid NOT NULL,
    workspace_id   uuid NOT NULL,
    home_region    text NOT NULL CHECK (home_region IN ('me-ksa', 'eu', 'us', 'ae')),
    acl_generation bigint NOT NULL DEFAULT 1 CHECK (acl_generation >= 1),
    -- Organization ceiling intersected with every document grant.
    ceiling_bits   integer NOT NULL DEFAULT 255 CHECK (ceiling_bits BETWEEN 0 AND 255),
    legal_hold     boolean NOT NULL DEFAULT false,
    created_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id),
    CONSTRAINT storage_workspaces_tenant_region_fk FOREIGN KEY (tenant_id, home_region)
        REFERENCES org_identity_bindings (tenant_id, region) ON DELETE RESTRICT
);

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
        REFERENCES storage_workspaces (tenant_id, workspace_id) ON DELETE RESTRICT
);

-- One active write generation per workspace.
CREATE UNIQUE INDEX workspace_keys_one_active
    ON workspace_keys (tenant_id, workspace_id) WHERE status = 'active';

-- Permanent registry: an object ID belongs to one mode forever.
CREATE TABLE object_identities (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    object_id       uuid NOT NULL,
    encryption_mode encryption_mode NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, object_id),
    CONSTRAINT object_identities_mode_key
        UNIQUE (tenant_id, workspace_id, object_id, encryption_mode),
    CONSTRAINT object_identities_workspace_fk FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES storage_workspaces (tenant_id, workspace_id) ON DELETE RESTRICT
);

CREATE TABLE objects (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    object_id       uuid NOT NULL,
    encryption_mode encryption_mode NOT NULL,
    head_version    bigint NOT NULL DEFAULT 0 CHECK (head_version >= 0),
    parent_id       uuid,
    -- Restricted inheritance boundary: grants above this item do not flow below it.
    restricted      boolean NOT NULL DEFAULT false,
    link_generation bigint NOT NULL DEFAULT 1 CHECK (link_generation >= 1),
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, object_id),
    CONSTRAINT objects_mode_key UNIQUE (tenant_id, workspace_id, object_id, encryption_mode),
    CONSTRAINT objects_identity_fk
        FOREIGN KEY (tenant_id, workspace_id, object_id, encryption_mode)
        REFERENCES object_identities (tenant_id, workspace_id, object_id, encryption_mode),
    CONSTRAINT objects_parent_fk FOREIGN KEY (tenant_id, workspace_id, parent_id)
        REFERENCES objects (tenant_id, workspace_id, object_id) ON DELETE RESTRICT,
    CONSTRAINT objects_not_own_parent CHECK (parent_id IS DISTINCT FROM object_id)
);

CREATE INDEX objects_parent_idx ON objects (tenant_id, workspace_id, parent_id);

-- Salt and complete write dimensions, reserved before any byte is encrypted.
CREATE TABLE write_reservations (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    object_id    uuid NOT NULL,
    version      bigint NOT NULL CHECK (version >= 1),
    purpose      smallint NOT NULL CHECK (purpose BETWEEN 1 AND 12),
    dek_id       uuid NOT NULL,
    salt         bytea NOT NULL CHECK (octet_length(salt) = 32),
    chunk_count  integer NOT NULL CHECK (chunk_count BETWEEN 1 AND 16384),
    total_len    bigint NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (dek_id, salt),
    CONSTRAINT write_reservations_scope_key
        UNIQUE (dek_id, salt, tenant_id, workspace_id, object_id, version, purpose),
    CONSTRAINT write_reservations_bounds
        CHECK (total_len >= 0 AND total_len <= chunk_count::bigint * 4194304),
    CONSTRAINT write_reservations_key_fk FOREIGN KEY (tenant_id, workspace_id, dek_id)
        REFERENCES workspace_keys (tenant_id, workspace_id, dek_id) ON DELETE RESTRICT,
    -- Standard objects only: a Vault object can never reserve a server-side write.
    encryption_mode encryption_mode NOT NULL DEFAULT 'standard'
        CHECK (encryption_mode = 'standard'),
    CONSTRAINT write_reservations_object_fk
        FOREIGN KEY (tenant_id, workspace_id, object_id, encryption_mode)
        REFERENCES objects (tenant_id, workspace_id, object_id, encryption_mode)
        ON DELETE RESTRICT
);

-- Purposes: 1 original, 2 CRDT update, 3 snapshot, 4 preservation manifest,
-- 5 projection, 6 preview, 7 tile, 8 extraction, 9 attachment, 10 export, 11 signed PDF,
-- 12 quarantine.
CREATE TABLE object_versions (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    object_id       uuid NOT NULL,
    encryption_mode encryption_mode NOT NULL,
    version         bigint NOT NULL CHECK (version >= 1),
    purpose         smallint NOT NULL CHECK (purpose BETWEEN 1 AND 12),
    schema_ver      smallint NOT NULL CHECK (schema_ver >= 1),
    dek_id          uuid,
    salt            bytea CHECK (salt IS NULL OR octet_length(salt) = 32),
    -- HMAC-SHA256(workspace_address_key, SHA-256(sealed_bytes)).
    blob_ref        bytea NOT NULL CHECK (octet_length(blob_ref) = 32),
    sealed_digest   bytea NOT NULL CHECK (octet_length(sealed_digest) = 32),
    state           text NOT NULL DEFAULT 'published'
                    CHECK (state IN ('published', 'retired')),
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, object_id, version, purpose),
    -- The parent reference includes the mode.
    CONSTRAINT object_versions_object_fk
        FOREIGN KEY (tenant_id, workspace_id, object_id, encryption_mode)
        REFERENCES objects (tenant_id, workspace_id, object_id, encryption_mode)
        ON DELETE RESTRICT,
    CONSTRAINT object_versions_key_fk FOREIGN KEY (tenant_id, workspace_id, dek_id)
        REFERENCES workspace_keys (tenant_id, workspace_id, dek_id) ON DELETE RESTRICT,
    -- The envelope must have been reserved for exactly this scope.
    CONSTRAINT object_versions_reservation_fk
        FOREIGN KEY (dek_id, salt, tenant_id, workspace_id, object_id, version, purpose)
        REFERENCES write_reservations
            (dek_id, salt, tenant_id, workspace_id, object_id, version, purpose),
    CONSTRAINT object_versions_salt_key UNIQUE (dek_id, salt),
    -- Standard requires a wrapped-key reference. Vault forbids a server key and allows
    -- only client-encrypted purposes (original, CRDT update, snapshot, preservation
    -- manifest, attachment): no derivative, export, signed PDF or quarantine.
    CONSTRAINT object_versions_mode_shape CHECK (
        (encryption_mode = 'standard' AND dek_id IS NOT NULL AND salt IS NOT NULL)
        OR (encryption_mode = 'vault' AND dek_id IS NULL AND salt IS NULL
            AND purpose IN (1, 2, 3, 4, 9))
    )
);

CREATE INDEX object_versions_key_idx ON object_versions (tenant_id, workspace_id, dek_id);

CREATE TABLE doc_acl (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    object_id       uuid NOT NULL,
    principal_type  text NOT NULL CHECK (principal_type IN ('actor', 'group', 'link')),
    principal_id    uuid NOT NULL,
    -- 1 read, 2 comment, 4 edit, 8 manage ACL, 16 export, 32 download, 64 share, 128 sign.
    allow_bits      integer NOT NULL CHECK (allow_bits BETWEEN 0 AND 255),
    deny_bits       integer NOT NULL DEFAULT 0 CHECK (deny_bits BETWEEN 0 AND 255),
    expires_at      timestamptz,
    link_generation bigint,
    watermark_only  boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, workspace_id, object_id, principal_type, principal_id),
    CONSTRAINT doc_acl_object_fk FOREIGN KEY (tenant_id, workspace_id, object_id)
        REFERENCES objects (tenant_id, workspace_id, object_id) ON DELETE CASCADE,
    CONSTRAINT doc_acl_link_shape CHECK (
        (principal_type = 'link') = (link_generation IS NOT NULL)
        AND (principal_type = 'link' OR NOT watermark_only)
    )
);

CREATE TABLE group_members (
    tenant_id uuid NOT NULL,
    group_id  uuid NOT NULL,
    actor_id  uuid NOT NULL,
    PRIMARY KEY (tenant_id, group_id, actor_id),
    CONSTRAINT group_members_member_fk FOREIGN KEY (tenant_id, actor_id)
        REFERENCES org_members (tenant_id, actor_id) ON DELETE CASCADE
);

CREATE INDEX group_members_actor_idx ON group_members (tenant_id, actor_id);

-- Closure table maintained by objects_sync_ancestors. depth 1 is the direct parent.
CREATE TABLE object_ancestors (
    tenant_id     uuid NOT NULL,
    workspace_id  uuid NOT NULL,
    ancestor_id   uuid NOT NULL,
    descendant_id uuid NOT NULL,
    depth         integer NOT NULL CHECK (depth BETWEEN 1 AND 64),
    PRIMARY KEY (tenant_id, workspace_id, descendant_id, ancestor_id),
    CONSTRAINT object_ancestors_ancestor_fk FOREIGN KEY (tenant_id, workspace_id, ancestor_id)
        REFERENCES objects (tenant_id, workspace_id, object_id) ON DELETE CASCADE,
    CONSTRAINT object_ancestors_descendant_fk
        FOREIGN KEY (tenant_id, workspace_id, descendant_id)
        REFERENCES objects (tenant_id, workspace_id, object_id) ON DELETE CASCADE,
    CONSTRAINT object_ancestors_distinct CHECK (ancestor_id <> descendant_id)
);

CREATE INDEX object_ancestors_ancestor_idx
    ON object_ancestors (tenant_id, workspace_id, ancestor_id);

CREATE TABLE idempotency_keys (
    tenant_id       uuid NOT NULL,
    actor_id        uuid NOT NULL,
    idempotency_key text COLLATE "C" NOT NULL
                    CHECK (octet_length(idempotency_key) BETWEEN 1 AND 128),
    body_digest     bytea NOT NULL CHECK (octet_length(body_digest) = 32),
    workspace_id    uuid NOT NULL,
    object_id       uuid NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, actor_id, idempotency_key)
);

-- Standard-only search index. Search exposes terms to authorized regional database
-- processing; it is not a zero-knowledge index, and a Vault object can never satisfy the
-- parent reference.
CREATE TABLE standard_search_index (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    object_id       uuid NOT NULL,
    version         bigint NOT NULL CHECK (version >= 1),
    encryption_mode encryption_mode NOT NULL DEFAULT 'standard'
                    CHECK (encryption_mode = 'standard'),
    terms           tsvector NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, object_id),
    CONSTRAINT standard_search_index_object_fk
        FOREIGN KEY (tenant_id, workspace_id, object_id, encryption_mode)
        REFERENCES objects (tenant_id, workspace_id, object_id, encryption_mode)
        ON DELETE CASCADE
);

CREATE INDEX standard_search_index_terms_idx ON standard_search_index USING gin (terms);

-- Immutability triggers.

CREATE FUNCTION storage_workspaces_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.home_region)
       IS DISTINCT FROM (OLD.tenant_id, OLD.workspace_id, OLD.home_region) THEN
        RAISE EXCEPTION 'workspace scope and home region are immutable'
            USING ERRCODE = 'MK409';
    END IF;
    IF NEW.acl_generation < OLD.acl_generation THEN
        RAISE EXCEPTION 'acl_generation never decreases' USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER storage_workspaces_immutable BEFORE UPDATE ON storage_workspaces
    FOR EACH ROW EXECUTE FUNCTION storage_workspaces_guard();

CREATE FUNCTION workspace_keys_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_region text;
BEGIN
    SELECT w.home_region INTO v_region
      FROM storage_workspaces w
     WHERE w.tenant_id = NEW.tenant_id AND w.workspace_id = NEW.workspace_id;
    IF v_region IS NULL OR NOT storage_kek_ref_approved(NEW.kek_ref, v_region) THEN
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

CREATE FUNCTION storage_reject_change()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    RAISE EXCEPTION '% rows are permanent', TG_TABLE_NAME USING ERRCODE = 'MK409';
END
$$;

CREATE TRIGGER object_identities_permanent BEFORE UPDATE OR DELETE ON object_identities
    FOR EACH ROW EXECUTE FUNCTION storage_reject_change();

CREATE TRIGGER write_reservations_permanent BEFORE UPDATE ON write_reservations
    FOR EACH ROW EXECUTE FUNCTION storage_reject_change();

CREATE FUNCTION objects_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.object_id, NEW.encryption_mode)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.object_id, OLD.encryption_mode) THEN
        RAISE EXCEPTION 'object scope and encryption mode are immutable'
            USING ERRCODE = 'MK409';
    END IF;
    IF NEW.head_version < OLD.head_version OR NEW.link_generation < OLD.link_generation THEN
        RAISE EXCEPTION 'head_version and link_generation never decrease'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER objects_immutable BEFORE UPDATE ON objects
    FOR EACH ROW EXECUTE FUNCTION objects_guard();

CREATE FUNCTION object_versions_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    -- The logical version is immutable. Only the physical envelope pointer may be swapped.
    IF (NEW.tenant_id, NEW.workspace_id, NEW.object_id, NEW.encryption_mode, NEW.version,
        NEW.purpose, NEW.schema_ver)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.object_id, OLD.encryption_mode, OLD.version,
        OLD.purpose, OLD.schema_ver) THEN
        RAISE EXCEPTION 'version scope and encryption mode are immutable'
            USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER object_versions_immutable BEFORE UPDATE ON object_versions
    FOR EACH ROW EXECUTE FUNCTION object_versions_guard();

-- Closure-table maintenance. A move rewrites the subtree links and bumps the ACL
-- generation so that jobs, sockets, share tickets and pending access are invalidated.
CREATE FUNCTION objects_sync_ancestors()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF NEW.parent_id IS NOT DISTINCT FROM OLD.parent_id THEN
            RETURN NULL;
        END IF;
        IF NEW.parent_id IS NOT NULL AND EXISTS (
            SELECT 1
              FROM object_ancestors a
             WHERE a.tenant_id = NEW.tenant_id
               AND a.workspace_id = NEW.workspace_id
               AND a.ancestor_id = NEW.object_id
               AND a.descendant_id = NEW.parent_id
        ) THEN
            RAISE EXCEPTION 'a move cannot create a cycle' USING ERRCODE = 'MK409';
        END IF;
        DELETE FROM object_ancestors a
         WHERE a.tenant_id = NEW.tenant_id
           AND a.workspace_id = NEW.workspace_id
           AND (a.descendant_id = NEW.object_id OR a.descendant_id IN (
                   SELECT d.descendant_id
                     FROM object_ancestors d
                    WHERE d.tenant_id = NEW.tenant_id
                      AND d.workspace_id = NEW.workspace_id
                      AND d.ancestor_id = NEW.object_id))
           AND a.ancestor_id <> NEW.object_id
           AND a.ancestor_id NOT IN (
                   SELECT d.descendant_id
                     FROM object_ancestors d
                    WHERE d.tenant_id = NEW.tenant_id
                      AND d.workspace_id = NEW.workspace_id
                      AND d.ancestor_id = NEW.object_id);
        UPDATE storage_workspaces
           SET acl_generation = acl_generation + 1
         WHERE tenant_id = NEW.tenant_id AND workspace_id = NEW.workspace_id;
    END IF;
    IF NEW.parent_id IS NOT NULL THEN
        INSERT INTO object_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth)
        SELECT NEW.tenant_id, NEW.workspace_id, sup.ancestor_id, sub.descendant_id,
               sup.depth + sub.depth
          FROM (SELECT NEW.parent_id AS ancestor_id, 1 AS depth
                UNION ALL
                SELECT a.ancestor_id, a.depth + 1
                  FROM object_ancestors a
                 WHERE a.tenant_id = NEW.tenant_id
                   AND a.workspace_id = NEW.workspace_id
                   AND a.descendant_id = NEW.parent_id) sup
         CROSS JOIN (SELECT NEW.object_id AS descendant_id, 0 AS depth
                UNION ALL
                SELECT d.descendant_id, d.depth
                  FROM object_ancestors d
                 WHERE d.tenant_id = NEW.tenant_id
                   AND d.workspace_id = NEW.workspace_id
                   AND d.ancestor_id = NEW.object_id) sub;
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER objects_ancestors AFTER INSERT OR UPDATE ON objects
    FOR EACH ROW EXECUTE FUNCTION objects_sync_ancestors();

-- Every ACL change invalidates outstanding grants of the workspace. The creator grant
-- written by storage_create_object is the one exception: nothing could hold a grant on
-- an object that did not exist.
CREATE FUNCTION doc_acl_bump_generation()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
BEGIN
    IF TG_OP = 'DELETE' THEN
        v_tenant := OLD.tenant_id;
        v_workspace := OLD.workspace_id;
    ELSE
        v_tenant := NEW.tenant_id;
        v_workspace := NEW.workspace_id;
    END IF;
    IF TG_OP = 'INSERT'
       AND coalesce(current_setting('maktab.acl_bootstrap', true), '') = 'on' THEN
        RETURN NULL;
    END IF;
    UPDATE storage_workspaces
       SET acl_generation = acl_generation + 1
     WHERE tenant_id = v_tenant AND workspace_id = v_workspace;
    RETURN NULL;
END
$$;

CREATE TRIGGER doc_acl_generation AFTER INSERT OR UPDATE OR DELETE ON doc_acl
    FOR EACH ROW EXECUTE FUNCTION doc_acl_bump_generation();

CREATE FUNCTION group_members_bump_generation()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_tenant uuid;
BEGIN
    IF TG_OP = 'DELETE' THEN
        v_tenant := OLD.tenant_id;
    ELSE
        v_tenant := NEW.tenant_id;
    END IF;
    UPDATE storage_workspaces SET acl_generation = acl_generation + 1 WHERE tenant_id = v_tenant;
    RETURN NULL;
END
$$;

CREATE TRIGGER group_members_generation AFTER INSERT OR UPDATE OR DELETE ON group_members
    FOR EACH ROW EXECUTE FUNCTION group_members_bump_generation();

-- Row-level security and grants.

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'storage_workspaces', 'workspace_keys', 'object_identities', 'objects', 'write_reservations',
        'object_versions', 'doc_acl', 'group_members', 'object_ancestors', 'idempotency_keys',
        'standard_search_index'
    ] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format(
            'CREATE POLICY %I ON %I TO maktab_app, maktab_worker, maktab_indexer '
            'USING (tenant_id = storage_tenant()) WITH CHECK (tenant_id = storage_tenant())',
            t || '_tenant', t);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', t);
    END LOOP;
END
$$;

-- The application role cannot update mode, scope or home region columns at all.
GRANT SELECT ON storage_workspaces, workspace_keys, object_identities, objects, write_reservations,
    object_versions, doc_acl, group_members, object_ancestors, idempotency_keys,
    standard_search_index TO maktab_app;
GRANT INSERT ON storage_workspaces, workspace_keys, object_identities, objects, write_reservations,
    object_versions, doc_acl, group_members, object_ancestors, idempotency_keys TO maktab_app;
GRANT UPDATE (acl_generation, ceiling_bits, legal_hold) ON storage_workspaces TO maktab_app;
GRANT UPDATE (kek_version, wrapped_dek, status, retain_until) ON workspace_keys TO maktab_app;
GRANT UPDATE (head_version, parent_id, restricted, link_generation) ON objects TO maktab_app;
GRANT UPDATE (dek_id, salt, blob_ref, sealed_digest, state) ON object_versions TO maktab_app;
GRANT UPDATE (allow_bits, deny_bits, expires_at, link_generation, watermark_only)
    ON doc_acl TO maktab_app;
GRANT DELETE ON objects, doc_acl, group_members, object_ancestors TO maktab_app;

-- Workers read scoped rows only. A derivative is published by the application role
-- after the worker's job authorization has been redeemed, so a worker can never change
-- ACLs, keys, object modes, pointers or workspace policy.
GRANT SELECT ON storage_workspaces, workspace_keys, objects, object_versions, write_reservations
    TO maktab_worker;

-- The authenticated indexing role maintains the Standard-only index and nothing else.
GRANT SELECT ON objects, object_versions TO maktab_indexer;
GRANT SELECT, INSERT, UPDATE, DELETE ON standard_search_index TO maktab_indexer;

-- Restricted functions (SECURITY INVOKER: row-level security still applies).

-- Create an object with its creator grant and idempotency record. Returns true when
-- created and false when the same key and body were already applied.
CREATE FUNCTION storage_create_object(
    p_workspace uuid,
    p_object uuid,
    p_mode encryption_mode,
    p_parent uuid,
    p_idempotency_key text,
    p_body_digest bytea
)
RETURNS boolean
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_tenant uuid := storage_tenant();
    v_actor uuid := storage_actor();
    v_digest bytea;
BEGIN
    IF v_tenant IS NULL OR v_actor IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT k.body_digest INTO v_digest
      FROM idempotency_keys k
     WHERE k.tenant_id = v_tenant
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
    -- A reused ID keeps its original mode: the object row must match the registry.
    INSERT INTO object_identities (tenant_id, workspace_id, object_id, encryption_mode)
    VALUES (v_tenant, p_workspace, p_object, p_mode)
    ON CONFLICT DO NOTHING;
    IF NOT EXISTS (
        SELECT 1
          FROM object_identities i
         WHERE i.tenant_id = v_tenant
           AND i.workspace_id = p_workspace
           AND i.object_id = p_object
           AND i.encryption_mode = p_mode
    ) THEN
        RAISE EXCEPTION 'object ID is bound to another encryption mode'
            USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO objects (tenant_id, workspace_id, object_id, encryption_mode, parent_id)
    VALUES (v_tenant, p_workspace, p_object, p_mode, p_parent);
    PERFORM set_config('maktab.acl_bootstrap', 'on', true);
    -- Owner: read, comment, edit, manage ACL, export, download, share (127). Never sign.
    INSERT INTO doc_acl (tenant_id, workspace_id, object_id, principal_type, principal_id,
                         allow_bits)
    VALUES (v_tenant, p_workspace, p_object, 'actor', v_actor, 127);
    PERFORM set_config('maktab.acl_bootstrap', '', true);
    INSERT INTO idempotency_keys (tenant_id, actor_id, idempotency_key, body_digest,
                                  workspace_id, object_id)
    VALUES (v_tenant, v_actor, p_idempotency_key, p_body_digest, p_workspace, p_object);
    RETURN true;
END
$$;

-- Atomically publish a verified version pointer. Returns the head version.
CREATE FUNCTION storage_publish_version(
    p_workspace uuid,
    p_object uuid,
    p_mode encryption_mode,
    p_version bigint,
    p_purpose smallint,
    p_schema_ver smallint,
    p_dek_id uuid,
    p_salt bytea,
    p_blob_ref bytea,
    p_sealed_digest bytea,
    p_expected_head bigint,
    p_acl_generation bigint
)
RETURNS bigint
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_tenant uuid := storage_tenant();
    v_generation bigint;
    v_mode encryption_mode;
    v_head bigint;
BEGIN
    IF v_tenant IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    SELECT w.acl_generation INTO v_generation
      FROM storage_workspaces w
     WHERE w.tenant_id = v_tenant AND w.workspace_id = p_workspace
       FOR SHARE;
    SELECT o.encryption_mode, o.head_version INTO v_mode, v_head
      FROM objects o
     WHERE o.tenant_id = v_tenant AND o.workspace_id = p_workspace AND o.object_id = p_object
       FOR UPDATE;
    IF v_generation IS NULL OR v_mode IS NULL THEN
        RAISE EXCEPTION 'object not found' USING ERRCODE = 'MK404';
    END IF;
    -- The mode comes from the database, never from the request.
    IF v_mode <> p_mode THEN
        RAISE EXCEPTION 'encryption mode is immutable' USING ERRCODE = 'MK409';
    END IF;
    IF v_generation <> p_acl_generation THEN
        RAISE EXCEPTION 'authorization is stale' USING ERRCODE = 'MK412';
    END IF;
    IF p_purpose = 1 THEN
        IF v_head <> p_expected_head OR p_version <> p_expected_head + 1 THEN
            RAISE EXCEPTION 'head version is stale' USING ERRCODE = 'MK412';
        END IF;
    ELSIF NOT EXISTS (
        SELECT 1
          FROM object_versions v
         WHERE v.tenant_id = v_tenant
           AND v.workspace_id = p_workspace
           AND v.object_id = p_object
           AND v.version = p_version
           AND v.purpose = 1
    ) THEN
        RAISE EXCEPTION 'pinned original not found' USING ERRCODE = 'MK404';
    END IF;
    INSERT INTO object_versions (tenant_id, workspace_id, object_id, encryption_mode, version,
                                 purpose, schema_ver, dek_id, salt, blob_ref, sealed_digest)
    VALUES (v_tenant, p_workspace, p_object, p_mode, p_version, p_purpose, p_schema_ver,
            p_dek_id, p_salt, p_blob_ref, p_sealed_digest);
    IF p_purpose = 1 THEN
        UPDATE objects
           SET head_version = p_version
         WHERE tenant_id = v_tenant AND workspace_id = p_workspace AND object_id = p_object;
        v_head := p_version;
    END IF;
    RETURN v_head;
END
$$;

-- Compare-and-swap the physical envelope of an unchanged logical Standard version.
CREATE FUNCTION storage_swap_envelope(
    p_workspace uuid,
    p_object uuid,
    p_version bigint,
    p_purpose smallint,
    p_old_digest bytea,
    p_dek_id uuid,
    p_salt bytea,
    p_blob_ref bytea,
    p_sealed_digest bytea
)
RETURNS boolean
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public
AS $$
BEGIN
    UPDATE object_versions
       SET dek_id = p_dek_id,
           salt = p_salt,
           blob_ref = p_blob_ref,
           sealed_digest = p_sealed_digest
     WHERE tenant_id = storage_tenant()
       AND workspace_id = p_workspace
       AND object_id = p_object
       AND version = p_version
       AND purpose = p_purpose
       AND encryption_mode = 'standard'
       AND sealed_digest = p_old_digest;
    RETURN FOUND;
END
$$;

-- Install the next key generation as the only active one. The previous active
-- generation becomes decrypt-only until its retention time.
CREATE FUNCTION storage_rotate_active_key(
    p_workspace uuid,
    p_dek_id uuid,
    p_generation bigint,
    p_kek_ref text,
    p_kek_version integer,
    p_wrapped_dek bytea,
    p_retain_old_until timestamptz
)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_tenant uuid := storage_tenant();
    v_latest bigint;
BEGIN
    IF v_tenant IS NULL THEN
        RAISE EXCEPTION 'no tenant scope' USING ERRCODE = 'MK401';
    END IF;
    PERFORM 1
       FROM storage_workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = p_workspace
        FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'workspace not found' USING ERRCODE = 'MK404';
    END IF;
    SELECT coalesce(max(k.generation), 0) INTO v_latest
      FROM workspace_keys k
     WHERE k.tenant_id = v_tenant AND k.workspace_id = p_workspace;
    IF p_generation <> v_latest + 1 THEN
        RAISE EXCEPTION 'key generation is not the next one' USING ERRCODE = 'MK409';
    END IF;
    UPDATE workspace_keys
       SET status = 'retiring', retain_until = p_retain_old_until
     WHERE tenant_id = v_tenant AND workspace_id = p_workspace AND status = 'active';
    INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref,
                                kek_version, wrapped_dek, status)
    VALUES (v_tenant, p_workspace, p_dek_id, p_generation, p_kek_ref, p_kek_version,
            p_wrapped_dek, 'active');
END
$$;

REVOKE ALL ON FUNCTION
    storage_create_object(uuid, uuid, encryption_mode, uuid, text, bytea),
    storage_publish_version(uuid, uuid, encryption_mode, bigint, smallint, smallint, uuid,
        bytea, bytea, bytea, bigint, bigint),
    storage_swap_envelope(uuid, uuid, bigint, smallint, bytea, uuid, bytea, bytea, bytea),
    storage_rotate_active_key(uuid, uuid, bigint, text, integer, bytea, timestamptz)
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION
    storage_create_object(uuid, uuid, encryption_mode, uuid, text, bytea),
    storage_publish_version(uuid, uuid, encryption_mode, bigint, smallint, smallint, uuid,
        bytea, bytea, bytea, bigint, bigint),
    storage_swap_envelope(uuid, uuid, bigint, smallint, bytea, uuid, bytea, bytea, bytea),
    storage_rotate_active_key(uuid, uuid, bigint, text, integer, bytea, timestamptz)
TO maktab_app;

COMMIT;

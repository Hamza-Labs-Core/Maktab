-- 0601_drive.sql - S06-01 Drive PostgreSQL schema, RLS, closure table and blob store.
--
-- Applied independently on each regional primary (me-ksa, eu, us, ae). Nothing here is
-- replicated across regions.
--
-- * NOTE: 0601_drive.sql MUST run as the database owner with CREATEROLE (or a superuser),
--   never a runtime login role: it provisions/verifies cluster service roles and revokes
--   CREATE ON SCHEMA public and TEMP ON DATABASE FROM PUBLIC.
-- * Unified GUC namespace: every regional transaction binds transaction-local
--   `search_path` (`pg_catalog, public, pg_temp`), `maktab.tenant_id`, `maktab.workspace_id` and
--   `maktab.region` via parameterized `pg_catalog.set_config(..., true)` immediately after
--   `SET LOCAL ROLE`. Missing scope matches zero rows.
-- * Every workspace-owned relation carries composite (tenant_id, workspace_id) keys and
--   full-prefix foreign keys; item-owned relations include item_id.
-- * Every Drive table ENABLEs and FORCEs row-level security.
-- * Separate non-owner, NOLOGIN, NOSUPERUSER, NOBYPASSRLS, NOCREATEROLE, NOCREATEDB,
--   NOREPLICATION service roles (`maktab_drive_app`, `maktab_drive_purge`, `maktab_drive_admin`)
--   enforce column-scoped least-privilege grants.
-- * Runtime login roles MUST be provisioned as `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS`,
--   must NOT own any Drive table or schema, and must be granted ONLY their single matching
--   service role (`WITH INHERIT FALSE, SET TRUE`) so pooled connections hold zero privileges
--   outside explicit `SET LOCAL ROLE` transactions.
-- * `versions` grants NO UPDATE to any service role; only `maktab_drive_purge` may DELETE.

BEGIN;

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
    FOREACH r IN ARRAY ARRAY['maktab_drive_app', 'maktab_drive_purge', 'maktab_drive_admin'] LOOP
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
            RAISE EXCEPTION 'drive service role % must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
             WHERE m.member = v_oid
        ) THEN
            RAISE EXCEPTION 'drive service role % must not belong to other roles', r;
        END IF;

        -- On PostgreSQL 16+, a non-superuser CREATEROLE owner automatically receives an
        -- ADMIN-only (INHERIT FALSE, SET FALSE) management grant on roles it creates.
        -- Allow only that management grant; reject any inheriting, SET-capable, or
        -- non-CREATEROLE privileged member.
        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
              JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
             WHERE m.roleid = v_oid
               AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                        AND mr.rolcreaterole)
               AND (mr.rolsuper OR mr.rolbypassrls OR mr.rolinherit OR m.inherit_option)
        ) THEN
            RAISE EXCEPTION 'drive service role % has unexpected privileged or inheriting member', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m1
              JOIN pg_catalog.pg_auth_members m2
                ON m2.member = m1.member AND m2.roleid <> m1.roleid
              JOIN pg_catalog.pg_roles mr ON mr.oid = m1.member
              JOIN pg_catalog.pg_roles g2 ON g2.oid = m2.roleid
             WHERE m1.roleid = v_oid
               AND g2.rolname IN ('maktab_drive_app', 'maktab_drive_purge', 'maktab_drive_admin')
               AND NOT (m1.admin_option AND NOT m1.inherit_option AND NOT m1.set_option
                        AND mr.rolcreaterole)
        ) THEN
            RAISE EXCEPTION 'drive service role % shares a login member with another drive role', r;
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
            RAISE EXCEPTION 'drive service role % must not own the database or any object in it', r;
        END IF;
    END LOOP;

    EXECUTE format('REVOKE TEMP ON DATABASE %I FROM PUBLIC', pg_catalog.current_database());
END
$$;

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

CREATE TABLE organizations (
    tenant_id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE workspaces (
    tenant_id uuid NOT NULL REFERENCES organizations,
    workspace_id uuid NOT NULL,
    home_region text NOT NULL CHECK (home_region IN ('me-ksa', 'eu', 'us', 'ae')),
    acl_epoch bigint NOT NULL DEFAULT 1 CHECK (acl_epoch > 0),
    quota_bytes bigint NOT NULL CHECK (quota_bytes >= 0),
    used_bytes bigint NOT NULL DEFAULT 0 CHECK (used_bytes >= 0),
    reserved_bytes bigint NOT NULL DEFAULT 0 CHECK (reserved_bytes >= 0),
    PRIMARY KEY (tenant_id, workspace_id),
    CHECK (used_bytes <= quota_bytes - reserved_bytes)
);

CREATE FUNCTION freeze_home() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.home_region) IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.home_region) THEN
        RAISE EXCEPTION 'immutable workspace binding';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER fixed_home BEFORE UPDATE ON workspaces
    FOR EACH ROW EXECUTE FUNCTION freeze_home();

CREATE TABLE drive_items (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    parent_id uuid,
    kind text NOT NULL CHECK (kind IN ('folder', 'nosos', 'jadawel', 'shara2e7', 'rosoom', 'wathaeq', 'file')),
    name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 255),
    owner_id uuid NOT NULL,
    boundary text NOT NULL DEFAULT 'inherit' CHECK (boundary IN ('inherit', 'restricted')),
    vault boolean NOT NULL DEFAULT false,
    head_id uuid,
    doc_epoch bigint NOT NULL DEFAULT 1,
    revision bigint NOT NULL DEFAULT 1,
    trashed_at timestamptz,
    purge_after timestamptz,
    legal_hold boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, workspace_id, item_id),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces,
    FOREIGN KEY (tenant_id, workspace_id, parent_id) REFERENCES drive_items,
    CHECK (parent_id IS NULL OR parent_id <> item_id),
    CHECK (parent_id IS NOT NULL OR (kind = 'folder' AND trashed_at IS NULL)),
    CHECK (kind <> 'folder' OR head_id IS NULL),
    CHECK ((trashed_at IS NULL) = (purge_after IS NULL)),
    CHECK (purge_after IS NULL OR purge_after = trashed_at + interval '720 hours')
);

CREATE UNIQUE INDEX one_root ON drive_items (tenant_id, workspace_id) WHERE parent_id IS NULL;
CREATE INDEX children ON drive_items (tenant_id, workspace_id, parent_id, item_id);
CREATE INDEX purge_due ON drive_items (tenant_id, workspace_id, purge_after) WHERE purge_after IS NOT NULL;

CREATE FUNCTION freeze_drive_item() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.item_id, NEW.kind, NEW.vault) IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.item_id, OLD.kind, OLD.vault) THEN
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

CREATE TRIGGER fixed_drive_item BEFORE UPDATE ON drive_items
    FOR EACH ROW EXECUTE FUNCTION freeze_drive_item();

CREATE FUNCTION forbid_root_delete() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF OLD.parent_id IS NULL THEN
        RAISE EXCEPTION 'root folder is undeletable';
    END IF;
    RETURN OLD;
END;
$$;

CREATE TRIGGER protect_root_delete BEFORE DELETE ON drive_items
    FOR EACH ROW EXECUTE FUNCTION forbid_root_delete();

CREATE FUNCTION validate_drive_item_parent() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    p_kind text;
    p_vault boolean;
    p_parent uuid;
BEGIN
    IF TG_OP = 'INSERT' AND NEW.trashed_at IS NOT NULL THEN
        RAISE EXCEPTION 'new drive item cannot start trashed';
    END IF;
    IF NEW.parent_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT kind, vault, parent_id
      INTO p_kind, p_vault, p_parent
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
    IF p_vault AND NOT NEW.vault THEN
        RAISE EXCEPTION 'vault boundary violation';
    END IF;
    IF TG_OP = 'UPDATE'
       AND NEW.vault
       AND NOT p_vault
       AND NOT (p_parent IS NULL AND NEW.trashed_at IS NOT NULL) THEN
        RAISE EXCEPTION 'vault boundary violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER check_drive_item_parent BEFORE INSERT OR UPDATE OF parent_id ON drive_items
    FOR EACH ROW EXECUTE FUNCTION validate_drive_item_parent();

CREATE TABLE item_ancestors (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    ancestor_id uuid NOT NULL,
    descendant_id uuid NOT NULL,
    depth integer NOT NULL CHECK (depth BETWEEN 0 AND 128),
    PRIMARY KEY (tenant_id, workspace_id, ancestor_id, descendant_id),
    UNIQUE (tenant_id, workspace_id, descendant_id, depth),
    FOREIGN KEY (tenant_id, workspace_id, ancestor_id) REFERENCES drive_items,
    FOREIGN KEY (tenant_id, workspace_id, descendant_id) REFERENCES drive_items,
    CHECK ((depth = 0) = (ancestor_id = descendant_id))
);

CREATE FUNCTION verify_item_closure_depth1() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    cur_parent uuid;
    d1_ancestor uuid;
    has_self boolean;
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.parent_id IS NOT DISTINCT FROM OLD.parent_id THEN
        RETURN NULL;
    END IF;
    SELECT parent_id
      INTO cur_parent
      FROM public.drive_items
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND item_id = NEW.item_id;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    SELECT EXISTS (
        SELECT 1
          FROM public.item_ancestors
         WHERE tenant_id = NEW.tenant_id
           AND workspace_id = NEW.workspace_id
           AND ancestor_id = NEW.item_id
           AND descendant_id = NEW.item_id
           AND depth = 0
    ) INTO has_self;
    IF NOT has_self THEN
        RAISE EXCEPTION 'missing depth-0 closure row';
    END IF;
    SELECT ancestor_id
      INTO d1_ancestor
      FROM public.item_ancestors
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND descendant_id = NEW.item_id
       AND depth = 1;
    IF cur_parent IS NULL THEN
        IF d1_ancestor IS NOT NULL OR EXISTS (
            SELECT 1
              FROM public.item_ancestors
             WHERE tenant_id = NEW.tenant_id
               AND workspace_id = NEW.workspace_id
               AND descendant_id = NEW.item_id
               AND depth >= 1
        ) THEN
            RAISE EXCEPTION 'root item must not have depth-1 closure row';
        END IF;
    ELSE
        IF d1_ancestor IS DISTINCT FROM cur_parent THEN
            RAISE EXCEPTION 'depth-1 closure ancestor does not match parent_id';
        END IF;
        IF EXISTS (
            SELECT 1
              FROM public.item_ancestors pa
             WHERE pa.tenant_id = NEW.tenant_id
               AND pa.workspace_id = NEW.workspace_id
               AND pa.descendant_id = cur_parent
               AND NOT EXISTS (
                   SELECT 1
                     FROM public.item_ancestors xa
                    WHERE xa.tenant_id = NEW.tenant_id
                      AND xa.workspace_id = NEW.workspace_id
                      AND xa.descendant_id = NEW.item_id
                      AND xa.ancestor_id = pa.ancestor_id
                      AND xa.depth = pa.depth + 1
               )
        ) THEN
            RAISE EXCEPTION 'closure completeness violation: missing transitive ancestor row';
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

CREATE FUNCTION verify_ancestors_closure_depth1() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    v_anc uuid;
    v_desc uuid;
    v_depth integer;
    cur_parent uuid;
    d1_ancestor uuid;
    has_self boolean;
    row_exists boolean;
    parent_link_exists boolean;
BEGIN
    IF TG_OP = 'DELETE' THEN
        v_tenant := OLD.tenant_id;
        v_workspace := OLD.workspace_id;
        v_anc := OLD.ancestor_id;
        v_desc := OLD.descendant_id;
        v_depth := OLD.depth;
    ELSE
        v_tenant := NEW.tenant_id;
        v_workspace := NEW.workspace_id;
        v_anc := NEW.ancestor_id;
        v_desc := NEW.descendant_id;
        v_depth := NEW.depth;
    END IF;

    SELECT parent_id
      INTO cur_parent
      FROM public.drive_items
     WHERE tenant_id = v_tenant
       AND workspace_id = v_workspace
       AND item_id = v_desc;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;

    SELECT EXISTS (
        SELECT 1
          FROM public.item_ancestors
         WHERE tenant_id = v_tenant
           AND workspace_id = v_workspace
           AND ancestor_id = v_desc
           AND descendant_id = v_desc
           AND depth = 0
    ) INTO has_self;
    IF NOT has_self THEN
        RAISE EXCEPTION 'missing depth-0 closure row';
    END IF;

    SELECT ancestor_id
      INTO d1_ancestor
      FROM public.item_ancestors
     WHERE tenant_id = v_tenant
       AND workspace_id = v_workspace
       AND descendant_id = v_desc
       AND depth = 1;
    IF cur_parent IS NULL THEN
        IF d1_ancestor IS NOT NULL THEN
            RAISE EXCEPTION 'root item must not have depth-1 closure row';
        END IF;
    ELSE
        IF d1_ancestor IS DISTINCT FROM cur_parent THEN
            RAISE EXCEPTION 'depth-1 closure ancestor does not match parent_id';
        END IF;
        IF EXISTS (
            SELECT 1
              FROM public.item_ancestors pa
             WHERE pa.tenant_id = v_tenant
               AND pa.workspace_id = v_workspace
               AND pa.descendant_id = cur_parent
               AND NOT EXISTS (
                   SELECT 1
                     FROM public.item_ancestors xa
                    WHERE xa.tenant_id = v_tenant
                      AND xa.workspace_id = v_workspace
                      AND xa.descendant_id = v_desc
                      AND xa.ancestor_id = pa.ancestor_id
                      AND xa.depth = pa.depth + 1
               )
        ) THEN
            RAISE EXCEPTION 'closure completeness violation: missing transitive ancestor row';
        END IF;
    END IF;

    IF v_depth >= 1 THEN
        SELECT EXISTS (
            SELECT 1
              FROM public.item_ancestors
             WHERE tenant_id = v_tenant
               AND workspace_id = v_workspace
               AND ancestor_id = v_anc
               AND descendant_id = v_desc
               AND depth = v_depth
        ) INTO row_exists;

        SELECT cur_parent IS NOT NULL AND EXISTS (
            SELECT 1
              FROM public.item_ancestors
             WHERE tenant_id = v_tenant
               AND workspace_id = v_workspace
               AND ancestor_id = v_anc
               AND descendant_id = cur_parent
               AND depth = v_depth - 1
        ) INTO parent_link_exists;

        IF row_exists AND NOT parent_link_exists THEN
            RAISE EXCEPTION 'closure induction violation: missing (ancestor, parent, depth-1)';
        END IF;
        IF TG_OP = 'DELETE' AND parent_link_exists AND NOT row_exists THEN
            RAISE EXCEPTION 'closure induction violation: deleted required transitive closure row';
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER check_drive_item_closure_depth1
    AFTER INSERT OR UPDATE OF parent_id ON drive_items
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION verify_item_closure_depth1();

CREATE CONSTRAINT TRIGGER check_ancestors_closure_depth1
    AFTER INSERT OR UPDATE OR DELETE ON item_ancestors
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION verify_ancestors_closure_depth1();

CREATE TABLE blobs (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    blob_id bytea NOT NULL CHECK (octet_length(blob_id) = 32),
    object_id uuid NOT NULL,
    dek_id uuid NOT NULL,
    key_version integer NOT NULL,
    salt bytea NOT NULL CHECK (octet_length(salt) = 32),
    purpose text NOT NULL,
    object_version bigint NOT NULL,
    storage_mac bytea NOT NULL CHECK (octet_length(storage_mac) = 32),
    size_bytes bigint NOT NULL CHECK (size_bytes >= 0),
    state text NOT NULL CHECK (state IN ('ready', 'deleting')),
    PRIMARY KEY (tenant_id, workspace_id, blob_id),
    UNIQUE (tenant_id, workspace_id, object_id),
    UNIQUE (tenant_id, workspace_id, storage_mac),
    UNIQUE (tenant_id, workspace_id, dek_id, salt),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces
);

CREATE TABLE uploads (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    op_id uuid NOT NULL,
    actor_id uuid NOT NULL,
    item_id uuid NOT NULL,
    reserved bigint NOT NULL CHECK (reserved >= 0),
    expires_at timestamptz NOT NULL,
    request_mac bytea NOT NULL,
    state text NOT NULL CHECK (state IN ('open', 'committed', 'expired')),
    PRIMARY KEY (tenant_id, workspace_id, op_id),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items
);

CREATE TABLE versions (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    version_id uuid NOT NULL,
    parent_version uuid,
    restored_from uuid,
    seq bigint NOT NULL CHECK (seq > 0),
    author_id uuid NOT NULL,
    op_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    frontier bytea NOT NULL,
    kind text NOT NULL CHECK (kind IN ('import', 'auto', 'named', 'restore', 'export', 'template')),
    original bytea NOT NULL,
    snapshot bytea NOT NULL,
    manifest bytea NOT NULL,
    projection bytea NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, item_id, version_id),
    UNIQUE (tenant_id, workspace_id, item_id, seq),
    UNIQUE (tenant_id, workspace_id, op_id),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items,
    FOREIGN KEY (tenant_id, workspace_id, item_id, parent_version) REFERENCES versions,
    FOREIGN KEY (tenant_id, workspace_id, item_id, restored_from) REFERENCES versions,
    FOREIGN KEY (tenant_id, workspace_id, original) REFERENCES blobs,
    FOREIGN KEY (tenant_id, workspace_id, snapshot) REFERENCES blobs,
    FOREIGN KEY (tenant_id, workspace_id, manifest) REFERENCES blobs,
    FOREIGN KEY (tenant_id, workspace_id, projection) REFERENCES blobs,
    CHECK ((kind = 'restore') = (restored_from IS NOT NULL))
);

ALTER TABLE drive_items ADD CONSTRAINT own_head
    FOREIGN KEY (tenant_id, workspace_id, item_id, head_id) REFERENCES versions
    DEFERRABLE INITIALLY DEFERRED;

CREATE TABLE outbox (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    event_id uuid NOT NULL,
    topic text NOT NULL,
    dedupe bytea NOT NULL,
    payload_cipher bytea NOT NULL,
    due_at timestamptz NOT NULL,
    attempts integer NOT NULL DEFAULT 0,
    lease_id uuid,
    lease_until timestamptz,
    done_at timestamptz,
    dead_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, event_id),
    UNIQUE (tenant_id, workspace_id, topic, dedupe),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces
);

CREATE INDEX outbox_due ON outbox (tenant_id, workspace_id, due_at)
    WHERE done_at IS NULL AND dead_at IS NULL;

-- Inlineable, schema-qualified RLS scope predicate using the unified `maktab.*` GUC namespace.
CREATE FUNCTION drive_scope(t uuid, w uuid) RETURNS boolean
LANGUAGE sql STABLE
AS $$
    SELECT t = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid
       AND w = nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::pg_catalog.uuid
$$;

ALTER TABLE organizations ENABLE ROW LEVEL SECURITY;
ALTER TABLE organizations FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_only ON organizations
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid)
    WITH CHECK (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid);

ALTER TABLE workspaces ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspaces FORCE ROW LEVEL SECURITY;
CREATE POLICY home_only ON workspaces
    USING (drive_scope(tenant_id, workspace_id)
           AND home_region = pg_catalog.current_setting('maktab.region', true))
    WITH CHECK (drive_scope(tenant_id, workspace_id)
           AND home_region = pg_catalog.current_setting('maktab.region', true));

CREATE FUNCTION drive_rls(rel regclass) RETURNS void LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', rel);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', rel);
    EXECUTE format('CREATE POLICY drive_only ON %s USING
        (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))
        WITH CHECK (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))', rel);
END;
$$;

SELECT drive_rls('drive_items'),
       drive_rls('item_ancestors'),
       drive_rls('blobs'),
       drive_rls('uploads'),
       drive_rls('versions'),
       drive_rls('outbox');

-- Migration-only helper; drop immediately after attaching policies.
DROP FUNCTION drive_rls(regclass);

REVOKE ALL ON FUNCTION
    freeze_home(),
    freeze_drive_item(),
    forbid_root_delete(),
    validate_drive_item_parent(),
    verify_item_closure_depth1(),
    verify_ancestors_closure_depth1(),
    drive_scope(uuid, uuid)
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION drive_scope(uuid, uuid) TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

REVOKE ALL ON organizations, workspaces, drive_items, item_ancestors,
    blobs, uploads, versions, outbox FROM PUBLIC;

-- Runtime application role: column-scoped UPDATE only; cannot create workspaces or set/raise
-- quota_bytes, alter legal_hold, DELETE drive_items/versions, or UPDATE versions.
GRANT SELECT ON organizations TO maktab_drive_app;
GRANT SELECT ON workspaces TO maktab_drive_app;
GRANT UPDATE (acl_epoch, used_bytes, reserved_bytes) ON workspaces TO maktab_drive_app;
GRANT SELECT, INSERT ON drive_items TO maktab_drive_app;
GRANT UPDATE (parent_id, name, head_id, doc_epoch, revision, trashed_at, purge_after, boundary)
    ON drive_items TO maktab_drive_app;
GRANT SELECT, INSERT, DELETE ON item_ancestors TO maktab_drive_app;
GRANT SELECT, INSERT ON blobs TO maktab_drive_app;
GRANT SELECT, INSERT ON uploads TO maktab_drive_app;
GRANT UPDATE (reserved, state) ON uploads TO maktab_drive_app;
GRANT SELECT, INSERT ON versions TO maktab_drive_app;
GRANT SELECT, INSERT ON outbox TO maktab_drive_app;
GRANT UPDATE (attempts, lease_id, lease_until, done_at, dead_at, due_at) ON outbox TO maktab_drive_app;

-- Purge/GC sweeper role: only role allowed to DELETE versions and drive_items; still NO version UPDATE
-- and cannot change quota_bytes, legal_hold, or trashed_at.
GRANT SELECT ON organizations TO maktab_drive_purge;
GRANT SELECT ON workspaces TO maktab_drive_purge;
GRANT UPDATE (acl_epoch, used_bytes, reserved_bytes) ON workspaces TO maktab_drive_purge;
GRANT SELECT, DELETE ON drive_items TO maktab_drive_purge;
GRANT UPDATE (parent_id, head_id, revision) ON drive_items TO maktab_drive_purge;
GRANT SELECT, INSERT, DELETE ON item_ancestors TO maktab_drive_purge;
GRANT SELECT, DELETE ON blobs TO maktab_drive_purge;
GRANT UPDATE (state) ON blobs TO maktab_drive_purge;
GRANT SELECT, DELETE ON uploads TO maktab_drive_purge;
GRANT UPDATE (state) ON uploads TO maktab_drive_purge;
GRANT SELECT, DELETE ON versions TO maktab_drive_purge;
GRANT SELECT, INSERT ON outbox TO maktab_drive_purge;
GRANT UPDATE (attempts, lease_id, lease_until, done_at, dead_at, due_at) ON outbox TO maktab_drive_purge;

-- Admin/compliance role: provisions organizations/workspaces/roots atomically and administers
-- quota_bytes and legal_hold.
GRANT SELECT, INSERT ON organizations TO maktab_drive_admin;
GRANT SELECT, INSERT ON workspaces TO maktab_drive_admin;
GRANT UPDATE (quota_bytes) ON workspaces TO maktab_drive_admin;
GRANT SELECT, INSERT ON drive_items TO maktab_drive_admin;
GRANT UPDATE (legal_hold) ON drive_items TO maktab_drive_admin;
GRANT SELECT, INSERT ON item_ancestors TO maktab_drive_admin;

COMMIT;

-- 0610_search_templates.sql - S06-03 Arabic/English ACL-filtered search chunks and
-- bilingual Templates Gallery.
--
-- Applied independently on each regional primary after 0604_share_audit_regions.sql.
-- Nothing here is replicated across regions.
--
-- * Must run as a superuser (never a runtime login role): it installs `pg_trgm` into
--   `public` and verifies the regional database provides `pg_catalog.arabic`,
--   `pg_catalog.english` and `pg_trgm`.
-- * Every table carries composite (tenant_id, workspace_id) keys, full-prefix foreign
--   keys to `versions`, ENABLEs and FORCEs row-level security, and binds its `drive_only`
--   policy strictly to `maktab_drive_app`, `maktab_drive_purge` and `maktab_drive_admin`
--   (never `maktab_drive_locator`).
-- * Private Vault items and folders are blocked at the database layer from entering
--   `search_chunks` or `templates`.
-- * `templates` rows are immutable once published except for one-way retirement
--   (`retired_at` transitioning from NULL to non-NULL).
-- * Every trigger/helper function pins `search_path = pg_catalog, public, pg_temp`.

BEGIN;

CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM pg_catalog.pg_ts_config c
          JOIN pg_catalog.pg_namespace n ON n.oid = c.cfgnamespace
         WHERE n.nspname = 'pg_catalog' AND c.cfgname = 'arabic'
    ) THEN
        RAISE EXCEPTION 'regional PostgreSQL missing pg_catalog.arabic Snowball configuration';
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM pg_catalog.pg_ts_config c
          JOIN pg_catalog.pg_namespace n ON n.oid = c.cfgnamespace
         WHERE n.nspname = 'pg_catalog' AND c.cfgname = 'english'
    ) THEN
        RAISE EXCEPTION 'regional PostgreSQL missing pg_catalog.english Snowball configuration';
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM pg_catalog.pg_extension
         WHERE extname = 'pg_trgm'
    ) THEN
        RAISE EXCEPTION 'regional PostgreSQL missing pg_trgm extension';
    END IF;
END
$$;

CREATE TABLE search_chunks (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    version_id uuid NOT NULL,
    part integer NOT NULL CHECK (part >= 0),
    field text NOT NULL CHECK (field IN ('title', 'body')),
    locator jsonb NOT NULL CHECK (jsonb_typeof(locator) = 'object'),
    original_text text NOT NULL CHECK (octet_length(original_text) <= 8192),
    folded text NOT NULL,
    normalizer_rev integer NOT NULL CHECK (normalizer_rev > 0),
    source_revision bigint NOT NULL CHECK (source_revision > 0),
    ar tsvector GENERATED ALWAYS AS (to_tsvector('pg_catalog.arabic'::regconfig, folded)) STORED,
    en tsvector GENERATED ALWAYS AS (to_tsvector('pg_catalog.english'::regconfig, folded)) STORED,
    PRIMARY KEY (tenant_id, workspace_id, item_id, version_id, part),
    FOREIGN KEY (tenant_id, workspace_id, item_id, version_id)
        REFERENCES versions (tenant_id, workspace_id, item_id, version_id)
        ON DELETE CASCADE,
    CHECK ((part = 0) = (field = 'title'))
);

CREATE INDEX search_ar ON search_chunks USING gin(ar);
CREATE INDEX search_en ON search_chunks USING gin(en);
CREATE INDEX search_trgm ON search_chunks USING gin(folded public.gin_trgm_ops);

CREATE FUNCTION guard_search_chunk() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_vault boolean;
    v_kind text;
BEGIN
    SELECT vault, kind
      INTO v_vault, v_kind
      FROM public.drive_items
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND item_id = NEW.item_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'missing drive item for search chunk';
    END IF;
    IF v_vault OR v_kind = 'folder' THEN
        RAISE EXCEPTION 'vault or folder item cannot be indexed';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER check_search_chunk BEFORE INSERT OR UPDATE ON search_chunks
    FOR EACH ROW EXECUTE FUNCTION guard_search_chunk();

CREATE TABLE templates (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    template_id uuid NOT NULL,
    edition integer NOT NULL CHECK (edition > 0),
    item_id uuid NOT NULL,
    version_id uuid NOT NULL,
    category text NOT NULL CHECK (category IN ('contract', 'budget', 'pitch_deck', 'flowchart', 'general')),
    title_ar text NOT NULL CHECK (length(btrim(title_ar)) BETWEEN 1 AND 255),
    title_en text NOT NULL CHECK (length(btrim(title_en)) BETWEEN 1 AND 255),
    description_ar text NOT NULL CHECK (length(btrim(description_ar)) BETWEEN 1 AND 2000),
    description_en text NOT NULL CHECK (length(btrim(description_en)) BETWEEN 1 AND 2000),
    published_at timestamptz NOT NULL,
    retired_at timestamptz,
    publisher_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, template_id, edition),
    FOREIGN KEY (tenant_id, workspace_id, item_id, version_id)
        REFERENCES versions (tenant_id, workspace_id, item_id, version_id)
        ON DELETE CASCADE,
    CHECK (retired_at IS NULL OR retired_at >= published_at)
);

CREATE INDEX templates_live_by_category
    ON templates (tenant_id, workspace_id, category, template_id, edition DESC)
    WHERE retired_at IS NULL;

CREATE INDEX templates_by_source
    ON templates (tenant_id, workspace_id, item_id, version_id);

CREATE FUNCTION guard_template_insert() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_vault boolean;
    v_kind text;
BEGIN
    SELECT vault, kind
      INTO v_vault, v_kind
      FROM public.drive_items
     WHERE tenant_id = NEW.tenant_id
       AND workspace_id = NEW.workspace_id
       AND item_id = NEW.item_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'missing drive item for template';
    END IF;
    IF v_vault OR v_kind = 'folder' THEN
        RAISE EXCEPTION 'vault or folder item cannot be published as template';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER check_template_insert BEFORE INSERT ON templates
    FOR EACH ROW EXECUTE FUNCTION guard_template_insert();

CREATE FUNCTION guard_template_update() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.template_id, NEW.edition,
        NEW.item_id, NEW.version_id, NEW.category,
        NEW.title_ar, NEW.title_en, NEW.description_ar, NEW.description_en,
        NEW.published_at, NEW.publisher_id)
        IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.template_id, OLD.edition,
        OLD.item_id, OLD.version_id, OLD.category,
        OLD.title_ar, OLD.title_en, OLD.description_ar, OLD.description_en,
        OLD.published_at, OLD.publisher_id) THEN
        RAISE EXCEPTION 'template edition fields are immutable';
    END IF;
    IF OLD.retired_at IS NOT NULL AND NEW.retired_at IS DISTINCT FROM OLD.retired_at THEN
        RAISE EXCEPTION 'retired template edition cannot be modified or restored';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER check_template_update BEFORE UPDATE ON templates
    FOR EACH ROW EXECUTE FUNCTION guard_template_update();

-- Migration-only helper, as in 0601_drive.sql, 0602_acl.sql and 0603_share_hardening.sql.
CREATE FUNCTION drive_rls(rel regclass) RETURNS void LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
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

SELECT drive_rls('search_chunks'), drive_rls('templates');

DROP FUNCTION drive_rls(regclass);

ALTER POLICY drive_only ON search_chunks TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON templates TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

REVOKE ALL ON FUNCTION
    guard_search_chunk(),
    guard_template_insert(),
    guard_template_update()
FROM PUBLIC;

REVOKE ALL ON search_chunks, templates FROM PUBLIC;

-- Runtime application role: atomic chunk replacement (no UPDATE on chunks),
-- immutable template publishing and column-scoped one-way retirement (`retired_at`).
GRANT SELECT, INSERT, DELETE ON search_chunks TO maktab_drive_app;
GRANT SELECT, INSERT ON templates TO maktab_drive_app;
GRANT UPDATE (retired_at) ON templates TO maktab_drive_app;

-- Purge/GC sweeper role: removes search chunks and template bindings of purged items.
GRANT SELECT, DELETE ON search_chunks, templates TO maktab_drive_purge;

COMMIT;

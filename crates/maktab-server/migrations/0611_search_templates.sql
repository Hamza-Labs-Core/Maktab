-- 0611_search_templates.sql - S06-03 Arabic/English ACL-filtered search chunks and
-- bilingual Templates Gallery.
--
-- Applied independently on each regional primary after 0604_share_audit_regions.sql,
-- 0605_storage.sql and 0606_quarantine_audit.sql. Nothing here is replicated across
-- regions.
--
-- * Must run as the database owner (or a superuser), never a runtime login role: it installs
--   the trusted `pg_trgm` extension into `public` and verifies the regional database
--   provides `pg_catalog.arabic`, `pg_catalog.english` and `pg_trgm`.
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
DECLARE
    v_ctype text;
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
          FROM pg_catalog.pg_extension e
          JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
         WHERE e.extname = 'pg_trgm'
           AND n.nspname = 'public'
    ) THEN
        RAISE EXCEPTION 'regional PostgreSQL missing pg_trgm extension in public schema';
    END IF;
    IF pg_catalog.cardinality(
        public.show_trgm(
            pg_catalog.chr(1605) || pg_catalog.chr(1585) || pg_catalog.chr(1581)
            || pg_catalog.chr(1576) || pg_catalog.chr(1575)
        )
    ) = 0 THEN
        SELECT datctype
          INTO v_ctype
          FROM pg_catalog.pg_database
         WHERE datname = pg_catalog.current_database();
        RAISE WARNING 'database ctype "%" does not support Arabic pg_trgm trigrams; use a UTF-8 locale (e.g. en_US.UTF-8 or builtin C.UTF-8) for Arabic fuzzy search',
            coalesce(v_ctype, '<null>');
    END IF;
END
$$;

-- Track content/title revisions separately from ACL, move, boundary, owner or trash mutations
-- so search chunks remain valid across non-content Drive updates.
ALTER TABLE drive_items
    ADD COLUMN content_revision bigint NOT NULL DEFAULT 1 CHECK (content_revision > 0);

CREATE FUNCTION bump_drive_content_revision() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.content_revision IS DISTINCT FROM OLD.content_revision THEN
        RAISE EXCEPTION 'drive_items.content_revision is server-managed';
    END IF;
    IF NEW.name IS DISTINCT FROM OLD.name
       OR NEW.head_id IS DISTINCT FROM OLD.head_id THEN
        NEW.content_revision := OLD.content_revision + 1;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER track_drive_content_revision BEFORE UPDATE ON drive_items
    FOR EACH ROW EXECUTE FUNCTION bump_drive_content_revision();

CREATE TABLE search_chunks (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    version_id uuid NOT NULL,
    part integer NOT NULL CHECK (part >= 0),
    field text NOT NULL CHECK (field IN ('title', 'body')),
    locator jsonb NOT NULL CHECK (jsonb_typeof(locator) = 'object'),
    original_text text NOT NULL CHECK (octet_length(original_text) <= 8192),
    ar_light text NOT NULL,
    folded text NOT NULL,
    normalizer_rev integer NOT NULL CHECK (normalizer_rev > 0),
    source_revision bigint NOT NULL CHECK (source_revision > 0),
    ar tsvector GENERATED ALWAYS AS (to_tsvector('pg_catalog.arabic'::regconfig, ar_light)) STORED,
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

-- Scoped, search_path-pinned SECURITY DEFINER index-lookup helpers for `search_chunks`.
-- PostgreSQL's `ts_match_vq` (`@@`) and `pg_trgm` (`<<%`) operators are not marked
-- `LEAKPROOF`, so RLS on `search_chunks` would otherwise prevent the planner from using
-- the `search_ar`, `search_en` and `search_trgm` GIN indexes. Each helper validates the
-- exact `maktab.tenant_id`, `maktab.workspace_id` and `maktab.region` scope against
-- `workspaces.home_region` before reading any row, returns only rows in that workspace,
-- and is executable ONLY by `maktab_drive_app` (never `PUBLIC` or `maktab_drive_locator`).
-- `p_items` are the items the caller may read. The query works them out first, under
-- `maktab_drive_app` with `FORCE ROW LEVEL SECURITY` on `drive_items`, `item_ancestors`
-- and `acl_entries`, so text of any other item is never matched, ranked or returned.
CREATE FUNCTION search_chunks_match(
    p_items uuid[],
    p_ar_light text,
    p_folded text,
    p_normalizer_rev integer,
    p_fuzzy boolean,
    p_mixed_ar text DEFAULT NULL,
    p_mixed_en text DEFAULT NULL
) RETURNS TABLE (
    item_id uuid,
    version_id uuid,
    part integer,
    field text,
    locator_json text,
    original_text text,
    folded text,
    ar tsvector,
    en tsvector,
    source_revision bigint,
    is_exact_or_stem boolean
) LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid;
    v_workspace uuid := nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid;
    v_region text := pg_catalog.current_setting('maktab.region', true);
BEGIN
    IF v_tenant IS NULL OR v_workspace IS NULL OR v_region IS NULL OR v_region = '' THEN
        RETURN;
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM public.workspaces w
         WHERE w.tenant_id = v_tenant
           AND w.workspace_id = v_workspace
           AND w.home_region = v_region
    ) THEN
        RETURN;
    END IF;

    IF p_mixed_ar IS NOT NULL AND p_mixed_en IS NOT NULL THEN
        IF p_fuzzy THEN
            RETURN QUERY
            SELECT c.item_id, c.version_id, c.part, c.field, c.locator::text,
                   c.original_text, c.folded, c.ar, c.en, c.source_revision,
                   (c.ar @@ plainto_tsquery('pg_catalog.arabic', p_ar_light)
                    OR c.en @@ plainto_tsquery('pg_catalog.english', p_folded)
                    OR (c.ar @@ plainto_tsquery('pg_catalog.arabic', p_mixed_ar)
                        AND c.en @@ plainto_tsquery('pg_catalog.english', p_mixed_en)))
              FROM public.search_chunks c
             WHERE c.tenant_id = v_tenant
               AND c.workspace_id = v_workspace
               AND c.normalizer_rev = p_normalizer_rev
               AND c.item_id = ANY (p_items)
               AND (
                   c.ar @@ plainto_tsquery('pg_catalog.arabic', p_ar_light)
                   OR c.en @@ plainto_tsquery('pg_catalog.english', p_folded)
                   OR (c.ar @@ plainto_tsquery('pg_catalog.arabic', p_mixed_ar)
                       AND c.en @@ plainto_tsquery('pg_catalog.english', p_mixed_en))
                   OR p_folded OPERATOR(public.<<%) c.folded
               );
        ELSE
            RETURN QUERY
            SELECT c.item_id, c.version_id, c.part, c.field, c.locator::text,
                   c.original_text, c.folded, c.ar, c.en, c.source_revision,
                   true
              FROM public.search_chunks c
             WHERE c.tenant_id = v_tenant
               AND c.workspace_id = v_workspace
               AND c.normalizer_rev = p_normalizer_rev
               AND c.item_id = ANY (p_items)
               AND (
                   c.ar @@ plainto_tsquery('pg_catalog.arabic', p_ar_light)
                   OR c.en @@ plainto_tsquery('pg_catalog.english', p_folded)
                   OR (c.ar @@ plainto_tsquery('pg_catalog.arabic', p_mixed_ar)
                       AND c.en @@ plainto_tsquery('pg_catalog.english', p_mixed_en))
               );
        END IF;
    ELSE
        IF p_fuzzy THEN
            RETURN QUERY
            SELECT c.item_id, c.version_id, c.part, c.field, c.locator::text,
                   c.original_text, c.folded, c.ar, c.en, c.source_revision,
                   (c.ar @@ plainto_tsquery('pg_catalog.arabic', p_ar_light)
                    OR c.en @@ plainto_tsquery('pg_catalog.english', p_folded))
              FROM public.search_chunks c
             WHERE c.tenant_id = v_tenant
               AND c.workspace_id = v_workspace
               AND c.normalizer_rev = p_normalizer_rev
               AND c.item_id = ANY (p_items)
               AND (
                   c.ar @@ plainto_tsquery('pg_catalog.arabic', p_ar_light)
                   OR c.en @@ plainto_tsquery('pg_catalog.english', p_folded)
                   OR p_folded OPERATOR(public.<<%) c.folded
               );
        ELSE
            RETURN QUERY
            SELECT c.item_id, c.version_id, c.part, c.field, c.locator::text,
                   c.original_text, c.folded, c.ar, c.en, c.source_revision,
                   true
              FROM public.search_chunks c
             WHERE c.tenant_id = v_tenant
               AND c.workspace_id = v_workspace
               AND c.normalizer_rev = p_normalizer_rev
               AND c.item_id = ANY (p_items)
               AND (
                   c.ar @@ plainto_tsquery('pg_catalog.arabic', p_ar_light)
                   OR c.en @@ plainto_tsquery('pg_catalog.english', p_folded)
               );
        END IF;
    END IF;
END;
$$;

CREATE FUNCTION search_chunks_suggest(
    p_items uuid[],
    p_folded text,
    p_normalizer_rev integer
) RETURNS TABLE (
    item_id uuid,
    version_id uuid,
    part integer,
    original_text text,
    folded text,
    source_revision bigint
) LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::uuid;
    v_workspace uuid := nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::uuid;
    v_region text := pg_catalog.current_setting('maktab.region', true);
BEGIN
    IF v_tenant IS NULL OR v_workspace IS NULL OR v_region IS NULL OR v_region = '' THEN
        RETURN;
    END IF;
    IF NOT EXISTS (
        SELECT 1
          FROM public.workspaces w
         WHERE w.tenant_id = v_tenant
           AND w.workspace_id = v_workspace
           AND w.home_region = v_region
    ) THEN
        RETURN;
    END IF;

    RETURN QUERY
    SELECT c.item_id, c.version_id, c.part, c.original_text, c.folded, c.source_revision
      FROM public.search_chunks c
     WHERE c.tenant_id = v_tenant
       AND c.workspace_id = v_workspace
       AND c.normalizer_rev = p_normalizer_rev
       AND c.item_id = ANY (p_items)
       AND p_folded OPERATOR(public.<<%) c.folded;
END;
$$;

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

-- The audit chain refuses a code it does not know (0606_quarantine_audit.sql), so the
-- codes of the Templates Gallery join the list here. Everything else in the list is as
-- 0606 left it, and the function keeps its owner and grants.
CREATE OR REPLACE FUNCTION drive_audit_event_code(p_code text)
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
        -- The Templates Gallery (0611). Publishing opens content to everyone who can
        -- read the gallery, and retiring closes it again.
        WHEN 'template.publish' THEN 'acl_change'
        WHEN 'template.clone' THEN 'access'
        WHEN 'template.retire' THEN 'revocation'
    END;
$$;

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
    bump_drive_content_revision(),
    guard_search_chunk(),
    search_chunks_match(uuid[], text, text, integer, boolean, text, text),
    search_chunks_suggest(uuid[], text, integer),
    guard_template_insert(),
    guard_template_update()
FROM PUBLIC;

REVOKE ALL ON search_chunks, templates FROM PUBLIC;

-- Runtime application role: atomic chunk replacement (no UPDATE on chunks),
-- GIN-indexed scoped search helpers, immutable template publishing and column-scoped
-- one-way retirement (`retired_at`).
GRANT SELECT, INSERT, DELETE ON search_chunks TO maktab_drive_app;
GRANT EXECUTE ON FUNCTION search_chunks_match(uuid[], text, text, integer, boolean, text, text) TO maktab_drive_app;
GRANT EXECUTE ON FUNCTION search_chunks_suggest(uuid[], text, integer) TO maktab_drive_app;
GRANT SELECT, INSERT ON templates TO maktab_drive_app;
GRANT UPDATE (retired_at) ON templates TO maktab_drive_app;

-- Purge/GC sweeper role: removes search chunks of purged items (`templates` rows bound to
-- purged versions are removed via the `versions` ON DELETE CASCADE foreign key).
GRANT SELECT, DELETE ON search_chunks TO maktab_drive_purge;

COMMIT;

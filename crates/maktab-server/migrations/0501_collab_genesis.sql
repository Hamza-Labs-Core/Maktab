-- 0501_collab_genesis.sql - S05-01 immutable source artifacts, preservation manifests,
-- and canonical CRDT genesis checkpoints.
--
-- * Every table uses workspace-scoped composite keys `(tenant_id, workspace_id, ...)`
--   with ENABLE + FORCE ROW LEVEL SECURITY bound to `maktab.tenant_id` and
--   `maktab.workspace_id`.
-- * Runtime DB logins MUST be created `NOINHERIT`, granted membership in exactly one
--   service role (`maktab_collab`), and activate it via `SET LOCAL ROLE maktab_collab`
--   inside each transaction.
-- * `maktab_collab` has INSERT and SELECT only (no UPDATE or DELETE), guaranteeing
--   immutable source artifacts, manifests, and genesis checkpoints.

BEGIN;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_collab') THEN
        CREATE ROLE maktab_collab NOLOGIN NOINHERIT NOBYPASSRLS;
    END IF;
END $$;

GRANT USAGE ON SCHEMA public TO maktab_collab;

CREATE TABLE collab_sources (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    blob_id      uuid NOT NULL,
    native_kind  text NOT NULL CHECK (native_kind IN ('docx', 'xlsx', 'pptx', 'diagram_xml', 'pdf')),
    sha256       bytea NOT NULL CHECK (octet_length(sha256) = 32),
    byte_len     bigint NOT NULL CHECK (byte_len > 0),
    storage_key  text COLLATE "C" NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, blob_id)
);

CREATE TABLE collab_manifests (
    tenant_id       uuid NOT NULL,
    workspace_id    uuid NOT NULL,
    doc_id          uuid NOT NULL,
    manifest_digest bytea NOT NULL CHECK (octet_length(manifest_digest) = 32),
    source_blob_id  uuid NOT NULL,
    manifest_ver    smallint NOT NULL CHECK (manifest_ver >= 1),
    baseline_digest bytea NOT NULL CHECK (octet_length(baseline_digest) = 32),
    manifest_json   jsonb NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, manifest_digest),
    CONSTRAINT collab_manifests_source_fk FOREIGN KEY (tenant_id, workspace_id, source_blob_id)
        REFERENCES collab_sources (tenant_id, workspace_id, blob_id) ON DELETE RESTRICT
);

CREATE TABLE collab_genesis (
    tenant_id         uuid NOT NULL,
    workspace_id      uuid NOT NULL,
    doc_id            uuid NOT NULL,
    epoch             integer NOT NULL CHECK (epoch >= 1),
    codec             text NOT NULL CHECK (codec IN ('loro_v1', 'yrs_v1')),
    schema_ver        smallint NOT NULL CHECK (schema_ver >= 1),
    manifest_digest   bytea NOT NULL CHECK (octet_length(manifest_digest) = 32),
    projection_digest bytea NOT NULL CHECK (octet_length(projection_digest) = 32),
    checkpoint_bytes  bytea NOT NULL CHECK (octet_length(checkpoint_bytes) > 0),
    stamp_vector      bytea NOT NULL,
    stamp_frontier    bytea NOT NULL,
    created_at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, epoch),
    CONSTRAINT collab_genesis_manifest_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id, manifest_digest)
        REFERENCES collab_manifests (tenant_id, workspace_id, doc_id, manifest_digest)
        ON DELETE RESTRICT
);

ALTER TABLE collab_sources ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_sources FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_manifests ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_manifests FORCE ROW LEVEL SECURITY;
ALTER TABLE collab_genesis ENABLE ROW LEVEL SECURITY;
ALTER TABLE collab_genesis FORCE ROW LEVEL SECURITY;

CREATE POLICY collab_sources_scope ON collab_sources TO maktab_collab
    USING (
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
    )
    WITH CHECK (
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
    );

CREATE POLICY collab_manifests_scope ON collab_manifests TO maktab_collab
    USING (
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
    )
    WITH CHECK (
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
    );

CREATE POLICY collab_genesis_scope ON collab_genesis TO maktab_collab
    USING (
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
    )
    WITH CHECK (
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
    );

REVOKE ALL ON collab_sources, collab_manifests, collab_genesis FROM PUBLIC;
GRANT SELECT, INSERT ON collab_sources, collab_manifests, collab_genesis TO maktab_collab;

COMMIT;

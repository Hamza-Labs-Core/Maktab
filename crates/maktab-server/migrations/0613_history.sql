-- S06-05. Labels and ephemeral actor-bound comparisons.
BEGIN;

CREATE TABLE version_labels (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 version_id uuid NOT NULL, label_cipher bytea NOT NULL CHECK (octet_length(label_cipher)>0),
 PRIMARY KEY (tenant_id, workspace_id, item_id, version_id),
 FOREIGN KEY (tenant_id, workspace_id, item_id, version_id) REFERENCES versions ON DELETE CASCADE
);
CREATE TABLE comparisons (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 comparison_id uuid NOT NULL, actor_id uuid NOT NULL, base_id uuid NOT NULL, target_id uuid NOT NULL,
 acl_epoch bigint NOT NULL, doc_epoch bigint NOT NULL, restore_generation uuid NOT NULL,
 policy_revision bigint NOT NULL, algorithm_rev integer NOT NULL,
 state text NOT NULL CHECK (state IN ('queued','ready','failed')),
 result_cipher bytea, expires_at timestamptz NOT NULL DEFAULT (clock_timestamp()+interval '15 minutes'),
 PRIMARY KEY (tenant_id, workspace_id, item_id, comparison_id),
 FOREIGN KEY (tenant_id, workspace_id, item_id, base_id) REFERENCES versions ON DELETE CASCADE,
 FOREIGN KEY (tenant_id, workspace_id, item_id, target_id) REFERENCES versions ON DELETE CASCADE,
 CHECK ((state='ready')=(result_cipher IS NOT NULL))
);
CREATE INDEX comparison_expiry ON comparisons (tenant_id,workspace_id,expires_at);
-- The unique sequence index on versions already supports a backwards history scan.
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

SELECT drive_rls('version_labels'), drive_rls('comparisons');
DROP FUNCTION drive_rls(regclass);
ALTER POLICY drive_only ON version_labels TO maktab_drive_app, maktab_drive_purge;
ALTER POLICY drive_only ON comparisons TO maktab_drive_app, maktab_drive_purge;
GRANT SELECT, INSERT ON version_labels, comparisons TO maktab_drive_app;
GRANT UPDATE (state,result_cipher), DELETE ON comparisons TO maktab_drive_app;
GRANT SELECT, DELETE ON version_labels, comparisons TO maktab_drive_purge;
COMMIT;

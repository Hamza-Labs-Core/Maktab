-- S06-06. Only explicitly shared PDFs have a regional job.

BEGIN;

CREATE TABLE pdf_exports (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, export_id uuid NOT NULL,
 actor_id uuid NOT NULL, source_item uuid NOT NULL, source_version uuid NOT NULL,
 folder_id uuid NOT NULL, destination text NOT NULL
 CHECK (destination IN ('drive','wathaeq','sign')),
 request_mac bytea NOT NULL CHECK (octet_length(request_mac)=32), renderer_rev text NOT NULL, font_pack_rev text NOT NULL,
 options_cipher bytea NOT NULL, acl_epoch bigint NOT NULL, op_id uuid NOT NULL,
 state text NOT NULL CHECK (state IN
 ('queued','rendering','validating','published','handoff','done','failed','cancelled')),
 output_item uuid, output_version uuid, output_sha256 bytea,
 page_count integer CHECK (page_count BETWEEN 1 AND 1000), envelope_id uuid, error_code text,
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,export_id),
 UNIQUE (tenant_id,workspace_id,actor_id,op_id),
 FOREIGN KEY (tenant_id,workspace_id,source_item,source_version) REFERENCES versions ON DELETE CASCADE,
 FOREIGN KEY (tenant_id,workspace_id,folder_id) REFERENCES drive_items ON DELETE CASCADE,
 FOREIGN KEY (tenant_id,workspace_id,output_item,output_version) REFERENCES versions ON DELETE CASCADE,
 CHECK ((output_item IS NULL)=(output_version IS NULL)),
 CHECK ((output_item IS NULL)=(output_sha256 IS NULL)),
 CHECK ((output_item IS NULL)=(page_count IS NULL)),
 CHECK (output_sha256 IS NULL OR octet_length(output_sha256)=32),
 CHECK (state NOT IN ('published','handoff','done') OR output_version IS NOT NULL),
 CHECK (envelope_id IS NULL OR destination='sign'),
 CHECK (destination<>'sign' OR state<>'done' OR envelope_id IS NOT NULL)
);
CREATE INDEX export_source ON pdf_exports
 (tenant_id,workspace_id,source_item,source_version);

ALTER TABLE pdf_exports ENABLE ROW LEVEL SECURITY;
ALTER TABLE pdf_exports FORCE ROW LEVEL SECURITY;
CREATE POLICY drive_only ON pdf_exports TO maktab_drive_app, maktab_drive_purge
 USING (drive_scope(tenant_id, workspace_id) AND EXISTS
   (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))
 WITH CHECK (drive_scope(tenant_id, workspace_id) AND EXISTS
   (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)));
GRANT SELECT, INSERT ON pdf_exports TO maktab_drive_app;
GRANT UPDATE (state, output_item, output_version, output_sha256, page_count, envelope_id, error_code)
 ON pdf_exports TO maktab_drive_app;
GRANT SELECT, DELETE ON pdf_exports TO maktab_drive_purge;

COMMIT;

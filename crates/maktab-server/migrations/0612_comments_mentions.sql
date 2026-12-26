-- 0612_comments_mentions.sql - S06-04 anchored comments, replies, mutes, and mention digest outbox.

BEGIN;

CREATE TABLE comment_threads (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 thread_id uuid NOT NULL, author_id uuid NOT NULL, base_version uuid NOT NULL,
 anchor jsonb NOT NULL CHECK (jsonb_typeof(anchor)='object'),
 anchor_state text NOT NULL CHECK (anchor_state IN ('attached','orphaned')),
 resolved_at timestamptz, resolved_by uuid, revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,thread_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,base_version) REFERENCES versions ON DELETE CASCADE,
 CHECK ((resolved_at IS NULL)=(resolved_by IS NULL))
);
CREATE TABLE comments (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 thread_id uuid NOT NULL, comment_id uuid NOT NULL, author_id uuid NOT NULL,
 op_id uuid NOT NULL, body_cipher bytea NOT NULL, created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,thread_id,comment_id),
 UNIQUE (tenant_id,workspace_id,op_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,thread_id) REFERENCES comment_threads ON DELETE CASCADE
);
CREATE TABLE mentions (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 thread_id uuid NOT NULL, comment_id uuid NOT NULL, recipient_id uuid NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,item_id,thread_id,comment_id,recipient_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,thread_id,comment_id) REFERENCES comments ON DELETE CASCADE
);
CREATE TABLE document_mutes (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 actor_id uuid NOT NULL, muted_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,actor_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items ON DELETE CASCADE
);
CREATE TABLE digest_members (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, event_id uuid NOT NULL,
 item_id uuid NOT NULL, thread_id uuid NOT NULL, comment_id uuid NOT NULL,
 recipient_id uuid NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,event_id,item_id,thread_id,comment_id,recipient_id),
 FOREIGN KEY (tenant_id,workspace_id,event_id) REFERENCES outbox,
 FOREIGN KEY (tenant_id,workspace_id,item_id,thread_id,comment_id,recipient_id) REFERENCES mentions ON DELETE CASCADE
);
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

SELECT drive_rls('comment_threads'), drive_rls('comments'), drive_rls('mentions'),
 drive_rls('document_mutes'), drive_rls('digest_members');
DROP FUNCTION drive_rls(regclass);
ALTER POLICY drive_only ON comment_threads TO maktab_drive_app, maktab_drive_purge;
ALTER POLICY drive_only ON comments TO maktab_drive_app, maktab_drive_purge;
ALTER POLICY drive_only ON mentions TO maktab_drive_app, maktab_drive_purge;
ALTER POLICY drive_only ON document_mutes TO maktab_drive_app, maktab_drive_purge;
ALTER POLICY drive_only ON digest_members TO maktab_drive_app, maktab_drive_purge;

GRANT SELECT, INSERT ON comment_threads, comments, mentions, digest_members TO maktab_drive_app;
GRANT UPDATE (anchor, anchor_state, base_version, resolved_at, resolved_by, revision)
 ON comment_threads TO maktab_drive_app;
GRANT SELECT, INSERT, DELETE ON document_mutes TO maktab_drive_app;
GRANT SELECT, DELETE ON comment_threads, comments, mentions, document_mutes, digest_members TO maktab_drive_purge;
CREATE INDEX thread_replies ON comments (tenant_id,workspace_id,item_id,thread_id,created_at,comment_id);
COMMIT;


-- A deliberately shared browser model has no native upload. Bind its sealed
-- manifest to the digest of that model instead of fabricating a scan verdict.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;
CREATE TABLE public.live_documents (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    doc_id uuid NOT NULL,
    digest bytea NOT NULL CHECK (octet_length(digest)=32),
    policy jsonb NOT NULL DEFAULT '{}',
    notes bytea,
    PRIMARY KEY (tenant_id,workspace_id,doc_id),
    UNIQUE (tenant_id,workspace_id,doc_id,digest),
    FOREIGN KEY (tenant_id,workspace_id,doc_id) REFERENCES drive_items ON DELETE CASCADE
);
ALTER TABLE live_documents ENABLE ROW LEVEL SECURITY;
ALTER TABLE live_documents FORCE ROW LEVEL SECURITY;
REVOKE ALL ON live_documents FROM PUBLIC;
CREATE POLICY live_scope ON live_documents TO maktab_drive_app, maktab_collab_definer
    USING (drive_scope(tenant_id,workspace_id)) WITH CHECK (drive_scope(tenant_id,workspace_id));
GRANT SELECT, INSERT, UPDATE (policy,notes) ON live_documents TO maktab_drive_app;
GRANT SELECT ON live_documents TO maktab_collab_definer;
ALTER TABLE collab_manifests
    ALTER COLUMN source_blob_id DROP NOT NULL,
    ADD COLUMN live_digest bytea,
    ADD CONSTRAINT live_or_native CHECK (
        (source_blob_id IS NOT NULL AND live_digest IS NULL) OR
        (source_blob_id IS NULL AND live_digest IS NOT NULL AND live_digest=manifest_digest)),
    ADD CONSTRAINT live_source_fk FOREIGN KEY (tenant_id,workspace_id,doc_id,live_digest)
        REFERENCES live_documents(tenant_id,workspace_id,doc_id,digest);

-- Stop compares the exported revision under the same workspace lock that
-- serializes WAL commits. No access to payloads or key material.
GRANT SELECT (tenant_id,workspace_id,doc_id,head_lsn) ON collab_rooms TO maktab_drive_app;
CREATE POLICY live_head ON collab_rooms FOR SELECT TO maktab_drive_app
    USING (drive_scope(tenant_id,workspace_id) AND home_region=current_setting('maktab.region',true));

-- Recheck the expiring, direct Drive grant at the actual commit boundary.
CREATE FUNCTION public.live_edit_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM live_documents WHERE (tenant_id,workspace_id,doc_id)=
           (NEW.tenant_id,NEW.workspace_id,NEW.doc_id)) THEN
        IF NOT EXISTS (
            SELECT FROM live_documents d JOIN drive_items i
              ON (i.tenant_id,i.workspace_id,i.item_id)=(d.tenant_id,d.workspace_id,d.doc_id)
            WHERE (d.tenant_id,d.workspace_id,d.doc_id)=(NEW.tenant_id,NEW.workspace_id,NEW.doc_id)
              AND (SELECT enabled FROM sharing_settings)
              AND i.trashed_at IS NULL AND i.boundary='restricted' AND i.encryption_mode='standard'
              AND (i.owner_id=NEW.actor_id OR EXISTS (
                SELECT FROM acl_entries a WHERE (a.tenant_id,a.workspace_id,a.item_id)=
                    (d.tenant_id,d.workspace_id,d.doc_id) AND a.subject_kind='user'
                  AND a.subject_id=NEW.actor_id AND a.role=3
                  AND (d.policy->'expires'->>NEW.actor_id::text)::bigint >
                      extract(epoch FROM clock_timestamp())*1000))
        ) OR EXISTS (SELECT FROM collab_changes c WHERE
            (c.tenant_id,c.workspace_id,c.doc_id,c.peer_id)=(NEW.tenant_id,NEW.workspace_id,NEW.doc_id,NEW.peer_id)
            AND c.actor_id<>NEW.actor_id) THEN
            RAISE EXCEPTION 'live permission changed' USING ERRCODE='MK401';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION live_edit_guard() FROM PUBLIC;
CREATE TRIGGER live_edit BEFORE INSERT ON collab_changes FOR EACH ROW EXECUTE FUNCTION live_edit_guard();
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
        EXECUTE format('GRANT maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',current_user);
        GRANT CREATE ON SCHEMA public TO maktab_collab_definer;
    END IF;
END $$;
ALTER FUNCTION live_edit_guard() OWNER TO maktab_collab_definer;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer;
        EXECUTE format('REVOKE maktab_collab_definer FROM %I GRANTED BY %I',current_user,current_user);
    END IF;
END $$;
COMMIT;

-- 0902_agent_grants.sql - S09-08 agents that people connect to their documents: grants, their
-- documents, and the journal that says who changed what, so an agent's work can be undone.

BEGIN;

CREATE TABLE agent_grants (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    owner_id uuid NOT NULL,
    display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 80),
    client_id text NOT NULL CHECK (length(btrim(client_id)) BETWEEN 1 AND 120),
    -- The digest of a key that was shown once. Null for a program that signs in another way.
    key_sha256 bytea CHECK (key_sha256 IS NULL OR octet_length(key_sha256) = 32),
    mode text NOT NULL DEFAULT 'suggest' CHECK (mode IN ('read', 'comment', 'suggest', 'edit')),
    allow_create boolean NOT NULL DEFAULT false,
    create_folder_id uuid,
    rate_per_minute integer NOT NULL DEFAULT 60 CHECK (rate_per_minute BETWEEN 1 AND 600),
    paused_reason text CHECK (paused_reason IN ('loop_detected', 'owner_paused')),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    -- When the owner last let the agent go on. Earlier turns no longer count as a loop.
    resumed_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, agent_id),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces,
    CHECK (expires_at > created_at AND expires_at - created_at <= interval '90 days')
);
CREATE INDEX agent_grants_of_owner ON agent_grants (tenant_id, workspace_id, owner_id, created_at);

-- A document may be in another workspace that shared it, so there is no foreign key to it. The
-- person's live role there is checked on every call.
CREATE TABLE agent_grant_documents (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    doc_tenant_id uuid NOT NULL,
    doc_workspace_id uuid NOT NULL,
    doc_region text NOT NULL CHECK (doc_region IN ('me-ksa', 'eu', 'us', 'ae')),
    doc_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, agent_id, doc_tenant_id, doc_workspace_id, doc_id),
    FOREIGN KEY (tenant_id, workspace_id, agent_id) REFERENCES agent_grants ON DELETE CASCADE
);

-- Every change of a document that agents work in, in order. `agent_id` is null for a person's own
-- change: undo has to know about it to keep it. `target_key` is a position such as `block/3`.
-- What was written and what was there before are sealed.
CREATE TABLE agent_change_journal (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    lsn bigint NOT NULL CHECK (lsn > 0),
    actor_id uuid NOT NULL,
    agent_id uuid,
    action_group uuid NOT NULL,
    kind text NOT NULL
        CHECK (kind IN ('create', 'content', 'style', 'suggestion', 'comment', 'undo')),
    target_key text NOT NULL CHECK (length(target_key) <= 200),
    caused_by_lsn bigint CHECK (caused_by_lsn < lsn),
    caused_by_agent_id uuid,
    payload_cipher bytea NOT NULL CHECK (octet_length(payload_cipher) > 0),
    before_cipher bytea,
    committed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, item_id, lsn),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items ON DELETE CASCADE,
    CHECK ((caused_by_lsn IS NULL) = (caused_by_agent_id IS NULL))
);

-- Rows only go together with their document. The cascade runs as the owner of the table, after
-- the document itself is gone.
CREATE FUNCTION agent_journal_append_only() RETURNS trigger
LANGUAGE plpgsql SECURITY INVOKER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF TG_OP = 'DELETE' AND (current_user = 'maktab_drive_purge' OR NOT EXISTS (
        SELECT 1 FROM drive_items i
         WHERE i.tenant_id = OLD.tenant_id AND i.workspace_id = OLD.workspace_id
           AND i.item_id = OLD.item_id)) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'the agent journal is append-only' USING ERRCODE = 'insufficient_privilege';
END;
$$;
CREATE TRIGGER agent_journal_append_only BEFORE UPDATE OR DELETE ON agent_change_journal
    FOR EACH ROW EXECUTE FUNCTION agent_journal_append_only();
REVOKE ALL ON FUNCTION agent_journal_append_only() FROM PUBLIC;

CREATE FUNCTION drive_rls(rel regclass) RETURNS void LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', rel);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', rel);
    EXECUTE format('REVOKE ALL ON %s FROM PUBLIC', rel);
    EXECUTE format('CREATE POLICY drive_only ON %s TO maktab_drive_app, maktab_drive_purge USING
        (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))
        WITH CHECK (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))', rel);
END;
$$;
SELECT drive_rls('agent_grants'), drive_rls('agent_grant_documents'),
    drive_rls('agent_change_journal');
DROP FUNCTION drive_rls(regclass);

GRANT SELECT, INSERT ON agent_grants, agent_grant_documents, agent_change_journal
    TO maktab_drive_app;
GRANT UPDATE (mode, paused_reason, expires_at, revoked_at, resumed_at) ON agent_grants
    TO maktab_drive_app;
GRANT SELECT, DELETE ON agent_grants, agent_grant_documents, agent_change_journal
    TO maktab_drive_purge;

-- Every mapping of 0614 stays, with the agent events added. Unknown codes must still return NULL
-- so drive_audit_fold rejects the entire transaction.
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
        -- History retains item permissions. The Drive chain keeps the detailed
        -- action, while the regional chain records recovery or content access.
        WHEN 'version_restore' THEN 'recovery'
        WHEN 'snapshot_seal' THEN 'access'
        WHEN 'diff_queued' THEN 'access'
        WHEN 'diff_cancelled' THEN 'access'
        -- Connected agents (0902).
        WHEN 'agent.grant.approved' THEN 'acl_change'
        WHEN 'agent.grant.changed' THEN 'acl_change'
        WHEN 'agent.grant.revoked' THEN 'revocation'
        WHEN 'agent.loop.paused' THEN 'access_denied'
    END;
$$;

COMMIT;

-- Rights, limits and append-only rules of connected agents, without a populated tenant.
BEGIN;
DO $$
DECLARE
    rel regclass;
BEGIN
    FOREACH rel IN ARRAY ARRAY['agent_grants'::regclass, 'agent_grant_documents'::regclass,
        'agent_change_journal'::regclass]
    LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_class c JOIN pg_policy p ON c.oid = p.polrelid
            WHERE c.oid = rel AND c.relrowsecurity AND c.relforcerowsecurity
              AND p.polname = 'drive_only' AND p.polqual IS NOT NULL AND p.polwithcheck IS NOT NULL
              AND p.polroles @> ARRAY['maktab_drive_app'::regrole::oid,
                                      'maktab_drive_purge'::regrole::oid]
              AND cardinality(p.polroles) = 2) THEN
            RAISE EXCEPTION 'missing restricted read/write policy for %', rel;
        END IF;
        IF (SELECT count(*) FROM pg_policy WHERE polrelid = rel) <> 1 THEN
            RAISE EXCEPTION 'unexpected policies on %', rel;
        END IF;
        IF EXISTS (SELECT 1 FROM pg_class c, aclexplode(c.relacl) a
                    WHERE c.oid = rel AND a.grantee = 0) THEN
            RAISE EXCEPTION '% is open to PUBLIC', rel;
        END IF;
        IF NOT has_table_privilege('maktab_drive_app', rel, 'SELECT')
            OR NOT has_table_privilege('maktab_drive_app', rel, 'INSERT')
            OR has_table_privilege('maktab_drive_app', rel, 'UPDATE')
            OR has_table_privilege('maktab_drive_app', rel, 'DELETE')
            OR has_table_privilege('maktab_drive_app', rel, 'TRUNCATE')
            OR NOT has_table_privilege('maktab_drive_purge', rel, 'DELETE')
            OR has_any_column_privilege('maktab_drive_purge', rel, 'UPDATE')
            OR has_table_privilege('maktab_drive_purge', rel, 'INSERT') THEN
            RAISE EXCEPTION 'unexpected runtime grants for %', rel;
        END IF;
    END LOOP;

    -- History can't be rewritten, and a grant keeps its owner, its key and its start.
    IF has_any_column_privilege('maktab_drive_app', 'agent_change_journal', 'UPDATE')
        OR has_any_column_privilege('maktab_drive_app', 'agent_grant_documents', 'UPDATE')
        OR has_column_privilege('maktab_drive_app', 'agent_grants', 'owner_id', 'UPDATE')
        OR has_column_privilege('maktab_drive_app', 'agent_grants', 'key_sha256', 'UPDATE')
        OR has_column_privilege('maktab_drive_app', 'agent_grants', 'created_at', 'UPDATE')
        OR NOT has_column_privilege('maktab_drive_app', 'agent_grants', 'revoked_at', 'UPDATE') THEN
        RAISE EXCEPTION 'runtime can rewrite who an agent belongs to or what it did';
    END IF;

    -- Nothing here runs with the rights of its owner.
    IF EXISTS (SELECT 1 FROM pg_proc WHERE proname LIKE 'agent\_%' AND prosecdef) THEN
        RAISE EXCEPTION 'an agent function is SECURITY DEFINER';
    END IF;

    -- The regional audit chain knows the agent events and keeps the older ones.
    IF drive_audit_event_code('agent.grant.approved') IS DISTINCT FROM 'acl_change'
        OR drive_audit_event_code('agent.grant.changed') IS DISTINCT FROM 'acl_change'
        OR drive_audit_event_code('agent.grant.revoked') IS DISTINCT FROM 'revocation'
        OR drive_audit_event_code('agent.loop.paused') IS DISTINCT FROM 'access_denied'
        OR drive_audit_event_code('drive.blob_revoke') IS DISTINCT FROM 'revocation'
        OR drive_audit_event_code('share.link.ceiling') IS DISTINCT FROM 'access_denied'
        OR drive_audit_event_code('template.publish') IS DISTINCT FROM 'acl_change'
        OR drive_audit_event_code('version_restore') IS DISTINCT FROM 'recovery'
        OR drive_audit_event_code('diff_cancelled') IS DISTINCT FROM 'access'
        OR drive_audit_event_code('agent.unknown') IS NOT NULL THEN
        RAISE EXCEPTION 'audit codes changed';
    END IF;
END;
$$;

-- The same columns, defaults and checks, without the keys to other tables.
CREATE TEMP TABLE grants_copy (LIKE agent_grants INCLUDING DEFAULTS INCLUDING CONSTRAINTS)
    ON COMMIT DROP;
CREATE TEMP TABLE journal_copy (LIKE agent_change_journal INCLUDING DEFAULTS INCLUDING CONSTRAINTS)
    ON COMMIT DROP;
CREATE TRIGGER append_only BEFORE UPDATE OR DELETE ON journal_copy
    FOR EACH ROW EXECUTE FUNCTION agent_journal_append_only();

DO $$
DECLARE
    id uuid := '00000000-0000-0000-0000-000000000001';
    g record;
    wrong text;
BEGIN
    INSERT INTO grants_copy (tenant_id, workspace_id, agent_id, owner_id, display_name, client_id,
                             expires_at)
        VALUES (id, id, id, id, 'مساعد', 'claude-code', now() + interval '90 days');
    SELECT * INTO g FROM grants_copy;
    IF g.mode <> 'suggest' OR g.allow_create OR g.rate_per_minute <> 60
        OR g.paused_reason IS NOT NULL OR g.revoked_at IS NOT NULL THEN
        RAISE EXCEPTION 'a new grant is not narrow by default';
    END IF;

    FOREACH wrong IN ARRAY ARRAY[
        'expires_at = created_at + interval ''90 days 1 second''',
        'expires_at = created_at',
        'mode = ''admin''',
        'display_name = ''  ''',
        'display_name = repeat(''a'', 81)',
        'client_id = ''''',
        'key_sha256 = ''\x00''',
        'rate_per_minute = 601',
        'paused_reason = ''other''']
    LOOP
        BEGIN
            EXECUTE 'UPDATE grants_copy SET ' || wrong;
            RAISE EXCEPTION 'accepted: %', wrong USING ERRCODE = 'P0004';
        EXCEPTION WHEN check_violation THEN
            NULL;
        END;
    END LOOP;

    INSERT INTO journal_copy (tenant_id, workspace_id, item_id, lsn, actor_id, action_group, kind,
                              target_key, payload_cipher)
        VALUES (id, id, id, 1, id, id, 'content', 'block/1', '\x01');
    BEGIN
        UPDATE journal_copy SET kind = 'style';
        RAISE EXCEPTION 'the journal was rewritten' USING ERRCODE = 'P0004';
    EXCEPTION WHEN insufficient_privilege THEN
        NULL;
    END;
    BEGIN
        INSERT INTO journal_copy (tenant_id, workspace_id, item_id, lsn, actor_id, action_group,
                                  kind, target_key, payload_cipher)
            VALUES (id, id, id, 2, id, id, 'share', 'block/1', '\x01');
        RAISE EXCEPTION 'accepted an unknown kind of change' USING ERRCODE = 'P0004';
    EXCEPTION WHEN check_violation THEN
        NULL;
    END;
END;
$$;
ROLLBACK;

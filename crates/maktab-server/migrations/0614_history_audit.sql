-- S06-05. Fold history mutations into the regional tenant audit chain.
BEGIN;

-- Preserve the exact 0611 mappings, owner and grants. Unknown codes must
-- still return NULL so drive_audit_fold rejects the entire transaction.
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
    END;
$$;

COMMIT;

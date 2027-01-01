-- Offline observation only. Both owners already read their respective
-- tables under RLS. No role receives EXECUTE or new table privileges.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_storage_definer, maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',
                       current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_storage_definer, maktab_collab_definer;

SET LOCAL ROLE maktab_storage_definer;
-- A missing, foreign, fenced or busy workspace cannot be observed. Hold the
-- same lock as the writer until the identity transaction finishes.
CREATE FUNCTION public.auth_lock_drive_workspace(p_tenant uuid, p_workspace uuid, p_region text)
RETURNS bigint
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT w.acl_epoch FROM public.workspaces w
     WHERE w.tenant_id = p_tenant AND w.workspace_id = p_workspace
       AND w.home_region = p_region AND NOT w.reconcile_pending
       AND current_setting('transaction_isolation') = 'read committed'
     FOR UPDATE NOWAIT;
$$;
REVOKE ALL ON FUNCTION public.auth_lock_drive_workspace(uuid, uuid, text) FROM PUBLIC;

-- No ID filter. Even one unknown receipt or audit debt must fail the check.
CREATE FUNCTION public.auth_drive_receipts(p_tenant uuid, p_workspace uuid, p_region text)
RETURNS TABLE(entry_id uuid, audit_pending boolean, membership_after uuid,
              membership_limit bigint, membership_checksum bytea)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT a.entry_id, a.audit_pending, a.membership_after, a.membership_limit, a.membership_checksum
      FROM public.workspaces w JOIN public.drive_ledger_applied a USING (tenant_id, workspace_id)
     WHERE w.tenant_id = p_tenant AND w.workspace_id = p_workspace
       AND w.home_region = p_region AND NOT w.reconcile_pending;
$$;
REVOKE ALL ON FUNCTION public.auth_drive_receipts(uuid, uuid, text) FROM PUBLIC;
RESET ROLE;

SET LOCAL ROLE maktab_collab_definer;
-- A tenure can also be stale on a different principal in this workspace.
CREATE FUNCTION public.auth_drive_members(p_tenant uuid, p_workspace uuid, p_region text)
RETURNS TABLE(principal_id uuid, tenure uuid, active boolean, guest boolean, expires_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT m.principal_id, m.tenure, m.active, m.kind = 'guest', m.expires_at
      FROM public.workspaces w JOIN public.workspace_members m USING (tenant_id, workspace_id)
     WHERE w.tenant_id = p_tenant AND w.workspace_id = p_workspace
       AND w.home_region = p_region AND NOT w.reconcile_pending;
$$;
REVOKE ALL ON FUNCTION public.auth_drive_members(uuid, uuid, text) FROM PUBLIC;
RESET ROLE;

REVOKE CREATE ON SCHEMA public FROM maktab_storage_definer, maktab_collab_definer;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_storage_definer, maktab_collab_definer FROM %I GRANTED BY %I',
                       current_user, current_user);
    END IF;
END $$;
COMMIT;

-- Offline observation only. No new table privileges or runtime entry points.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_collab_definer, maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE',
                       current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_collab_definer, maktab_preauth;

-- Keep workspace reads under the existing Drive policies. The transaction
-- must also bind the exact tenant, workspace and region for RLS.
SET LOCAL ROLE maktab_collab_definer;
CREATE FUNCTION public.auth_workspace_member(
    p_tenant uuid, p_workspace uuid, p_region text, p_actor uuid)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (
        SELECT FROM public.workspaces w
        JOIN public.workspace_members m USING (tenant_id, workspace_id)
        WHERE w.tenant_id = p_tenant AND w.workspace_id = p_workspace
          AND w.home_region = p_region AND NOT w.reconcile_pending
          AND m.principal_id = p_actor AND m.kind = 'member' AND m.active
          AND (m.expires_at IS NULL OR m.expires_at > statement_timestamp())
    );
$$;
REVOKE ALL ON FUNCTION public.auth_workspace_member(uuid, uuid, text, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.auth_workspace_member(uuid, uuid, text, uuid) TO maktab_preauth;
RESET ROLE;

-- Only the private definer can run this. Resolve the actor inside the same
-- statement snapshot as both memberships. No actor or enrollment leaves it.
SET LOCAL ROLE maktab_preauth;
CREATE FUNCTION public.auth_matches_regional_member(
    p_tenant uuid, p_workspace uuid, p_region text, p_environment text,
    p_issuer text, p_client text, p_account text, p_subject text,
    p_version bigint, p_newest bigint, p_removed uuid[])
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT NOT public.auth_restore_pending()
       AND public.auth_matches_binding_scope(p_tenant, p_region, p_environment, p_issuer, p_client)
       AND EXISTS (
           SELECT FROM public.regional_auth_bindings r
           JOIN public.identities i ON (i.id, i.iss, i.sub) = (r.actor_id, r.issuer, r.oidc_sub)
           JOIN public.org_members m ON m.actor_id = i.id AND m.tenant_id = p_tenant
           JOIN public.org_identity_bindings b ON b.tenant_id = m.tenant_id
           LEFT JOIN public.organization_logins o ON o.tenant_id = b.tenant_id
           WHERE r.issuer = p_issuer AND r.client_id = p_client
             AND r.auth_user_id = p_account AND r.oidc_sub = p_subject
             AND r.actor_id <> '00000000-0000-0000-0000-000000000000'::uuid
             AND r.enrollment_id <> '00000000-0000-0000-0000-000000000000'::uuid
             AND r.enrollment_id <> ALL(p_removed)
             AND b.enabled AND b.binding_ver = p_version
             AND o.enabled IS NOT TRUE AND coalesce(o.binding_ver, 0) >= p_newest
             AND (o.tenant_id IS NULL OR o.binding_ver = b.binding_ver)
             AND m.status = 'active' AND m.role IN ('owner', 'admin', 'member')
             AND public.auth_workspace_member(p_tenant, p_workspace, p_region, i.id)
       );
$$;
REVOKE ALL ON FUNCTION public.auth_matches_regional_member(
    uuid, uuid, text, text, text, text, text, text, bigint, bigint, uuid[]) FROM PUBLIC;
RESET ROLE;

REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer, maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_collab_definer, maktab_preauth FROM %I GRANTED BY %I',
                       current_user, current_user);
    END IF;
END $$;
COMMIT;

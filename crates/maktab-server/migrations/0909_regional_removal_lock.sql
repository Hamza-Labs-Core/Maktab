-- Inactive preflight only. No runtime role (including restore) gets EXECUTE.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- PostgreSQL requires UPDATE on at least one column for FOR KEY SHARE.
-- Allow the lock, reject every resulting row despite the permissive 0401 policy.
CREATE POLICY identities_lock_only ON public.identities AS RESTRICTIVE
    FOR UPDATE TO maktab_preauth USING (true) WITH CHECK (false);
GRANT UPDATE (created_at) ON public.identities TO maktab_preauth;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_preauth;
SET LOCAL ROLE maktab_preauth;

CREATE FUNCTION public.auth_lock_regional_removal(
    p_tenant uuid, p_region text, p_environment text, p_enrollment uuid,
    p_issuer text, p_client text, p_account text, p_actor uuid, p_subject text)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    matched boolean;
BEGIN
    -- Lock the fence without moving the checkpoint. Require a fresh snapshot
    -- after taking the locks, including when another writer just committed.
    IF current_setting('transaction_isolation') <> 'read committed'
       OR NOT public.auth_restore_advance(NULL) THEN
        RAISE EXCEPTION 'regional removal unavailable' USING ERRCODE = 'MK503';
    END IF;

    -- Offline only. Freeze the other scope inputs through append and commit.
    -- The migration owner must also keep identity provisioning stopped.
    LOCK TABLE public.org_identity_bindings, public.organization_logins,
        public.login_tx, public.web_sessions, public.devices, public.native_tx,
        public.dpop_replay IN SHARE MODE NOWAIT;
    PERFORM 1 FROM public.identities
     WHERE id = p_actor AND iss = p_issuer AND sub = p_subject FOR KEY SHARE NOWAIT;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'regional removal unavailable' USING ERRCODE = 'MK409';
    END IF;
    -- Serialize with replay and other removals without granting binding UPDATE.
    LOCK TABLE public.regional_auth_bindings IN SHARE ROW EXCLUSIVE MODE NOWAIT;
    IF public.auth_matches_binding_scope(p_tenant, p_region, p_environment, p_issuer, p_client)
       IS NOT TRUE THEN
        RAISE EXCEPTION 'regional removal unavailable' USING ERRCODE = 'MK409';
    END IF;

    SELECT issuer = p_issuer AND client_id = p_client AND auth_user_id = p_account
           AND actor_id = p_actor AND oidc_sub = p_subject INTO matched
      FROM public.regional_auth_bindings WHERE enrollment_id = p_enrollment;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    IF matched IS NOT TRUE THEN
        RAISE EXCEPTION 'regional removal unavailable' USING ERRCODE = 'MK409';
    END IF;
    RETURN true;
END;
$$;
REVOKE ALL ON FUNCTION public.auth_lock_regional_removal(
    uuid, text, text, uuid, text, text, text, uuid, text) FROM PUBLIC;

RESET ROLE;
REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END $$;
COMMIT;

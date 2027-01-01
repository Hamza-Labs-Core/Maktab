-- No enrollment or live removal authority. Each enrollment gets a fresh ID, even
-- when every identifier is identical. Refuse unexpected rows from the closed 0906
-- schema instead of inventing different IDs for them on each restored copy.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

ALTER TABLE public.regional_auth_bindings
    ADD COLUMN enrollment_id uuid NOT NULL UNIQUE;
ALTER TABLE public.regional_auth_bindings
    ALTER COLUMN enrollment_id SET DEFAULT pg_catalog.gen_random_uuid();

-- Only the NOLOGIN, NOBYPASSRLS definer can match and remove rows.
CREATE POLICY regional_binding_match ON public.regional_auth_bindings
    FOR SELECT TO maktab_preauth USING (true);
CREATE POLICY regional_binding_remove ON public.regional_auth_bindings
    FOR DELETE TO maktab_preauth USING (true);
GRANT SELECT (enrollment_id, issuer, client_id, auth_user_id, actor_id, oidc_sub),
      DELETE ON public.regional_auth_bindings TO maktab_preauth;

-- Install the trigger as the owner of the private fence function. As in 0904
-- the managed database owner can temporarily SET ROLE without inheriting it.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_preauth;
GRANT TRIGGER ON public.regional_auth_bindings TO maktab_preauth;
SET LOCAL ROLE maktab_preauth;

CREATE TRIGGER regional_auth_bindings_restore_fence
    BEFORE INSERT ON public.regional_auth_bindings
    FOR EACH ROW EXECUTE FUNCTION public.auth_restore_fence_insert();

-- The organization-only file ledger cannot establish that a restored
-- enrollment is current. Let restore check for this without exposing a row.
CREATE FUNCTION public.auth_has_regional_bindings()
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (SELECT enrollment_id FROM public.regional_auth_bindings);
$$;
REVOKE ALL ON FUNCTION public.auth_has_regional_bindings() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.auth_has_regional_bindings() TO maktab_identity_restore;

-- Only the trusted regional ledger reader calls this, both at startup after a
-- failed commit and during fenced recovery. Claim the entry in this transaction
-- before deleting. A concurrent repeat or an absent enrollment is harmless.
CREATE FUNCTION public.auth_replay_regional_binding(
    p_entry uuid, p_enrollment uuid, p_issuer text, p_client text, p_account text,
    p_actor uuid, p_subject text)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    exact_match boolean;
BEGIN
    IF p_entry IS NULL OR p_enrollment IS NULL OR p_issuer IS NULL OR p_client IS NULL
       OR p_account IS NULL OR p_actor IS NULL OR p_subject IS NULL THEN
        RAISE EXCEPTION 'incomplete regional binding revocation' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO public.auth_ledger_applied (entry_id) VALUES (p_entry)
    ON CONFLICT (entry_id) DO NOTHING;
    IF NOT FOUND THEN
        RETURN;
    END IF;

    -- Check the row actually removed, without a separate lookup that could race.
    -- A missing enrollment is already gone, even if the pair enrolled again.
    -- A conflicting row aborts the delete and the entry claim together.
    DELETE FROM public.regional_auth_bindings
     WHERE enrollment_id = p_enrollment
    RETURNING issuer = p_issuer AND client_id = p_client AND auth_user_id = p_account
              AND actor_id = p_actor AND oidc_sub = p_subject INTO exact_match;
    IF FOUND AND exact_match IS NOT TRUE THEN
        RAISE EXCEPTION 'regional binding replay conflict' USING ERRCODE = 'MK409';
    END IF;
END;
$$;
REVOKE ALL ON FUNCTION public.auth_replay_regional_binding(uuid, uuid, text, text, text, uuid, text)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.auth_replay_regional_binding(uuid, uuid, text, text, text, uuid, text)
    TO maktab_identity_restore;

RESET ROLE;
REVOKE TRIGGER ON public.regional_auth_bindings FROM maktab_preauth;
REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END $$;
COMMIT;

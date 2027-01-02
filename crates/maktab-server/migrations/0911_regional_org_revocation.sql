-- Inactive single-tenant maintenance only. No runtime grants, even to restore.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_preauth;
SET LOCAL ROLE maktab_preauth;

-- The offline reader holds the fence lock through the final history check.
-- Freeze the scope inputs as in 0909. Identity provisioning must remain stopped.
CREATE FUNCTION public.auth_lock_org_history(
    p_tenant uuid, p_region text, p_environment text, p_issuer text, p_client text,
    p_ids uuid[], p_revoked uuid[], p_pending_actors uuid[], p_pending_tenures uuid[],
    p_removed uuid[], p_newest bigint, p_disabled bigint)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed'
       OR p_ids IS NULL OR p_revoked IS NULL OR p_pending_actors IS NULL
       OR p_pending_tenures IS NULL OR p_removed IS NULL OR p_newest IS NULL OR p_disabled IS NULL
       OR cardinality(p_pending_actors) <> cardinality(p_pending_tenures) THEN
        RETURN false;
    END IF;
    LOCK TABLE public.org_identity_bindings, public.organization_logins,
        public.login_tx, public.web_sessions, public.devices, public.native_tx,
        public.dpop_replay, public.regional_auth_bindings IN SHARE MODE NOWAIT;
    LOCK TABLE public.org_members IN SHARE ROW EXCLUSIVE MODE NOWAIT;
    PERFORM 1 FROM public.identities FOR KEY SHARE NOWAIT;

    -- In this restricted deployment every applied ID needs a durable receipt.
    -- A new handle cannot otherwise see a lost file after restart.
    RETURN public.auth_matches_binding_scope(p_tenant, p_region, p_environment, p_issuer, p_client)
       AND NOT EXISTS (SELECT FROM public.auth_ledger_applied a
                        WHERE (a.entry_id = ANY(p_ids)) IS NOT TRUE)
       AND NOT EXISTS (SELECT FROM public.regional_auth_bindings
                        WHERE enrollment_id = ANY(p_removed))
       AND NOT EXISTS (SELECT FROM public.org_identity_bindings
                        WHERE binding_ver < p_newest OR (enabled AND binding_ver <= p_disabled))
       AND NOT EXISTS (SELECT FROM public.org_members m
                        WHERE m.tenure = ANY(p_revoked)
                           OR m.tenure = '00000000-0000-0000-0000-000000000000'::uuid)
       -- No grants are replayed. An active row must be the first outstanding
       -- tenure for this actor. Later receipts can only further restrict it.
       AND NOT EXISTS (
            SELECT FROM public.org_members m
            JOIN (SELECT DISTINCT ON (actor) actor, tenure
                    FROM unnest(p_pending_actors, p_pending_tenures)
                         WITH ORDINALITY AS u(actor, tenure, n)
                   ORDER BY actor, n) first_missing ON first_missing.actor = m.actor_id
            WHERE m.status = 'active' AND m.tenure <> first_missing.tenure
       )
       AND NOT EXISTS (
            SELECT FROM public.org_members m
            JOIN unnest(p_pending_actors, p_pending_tenures) AS u(actor, tenure)
              ON u.tenure = m.tenure WHERE u.actor <> m.actor_id
       );
END;
$$;
REVOKE ALL ON FUNCTION public.auth_lock_org_history(
    uuid, text, text, text, text, uuid[], uuid[], uuid[], uuid[], uuid[], bigint, bigint) FROM PUBLIC;

-- Only the private writer can preflight an exact tenure. Replay also checks
-- the postcondition, including an already absent or more restricted member.
CREATE FUNCTION public.auth_org_transition(
    p_tenant uuid, p_actor uuid, p_tenure uuid, p_status text, p_applied boolean)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    current_member public.org_members%ROWTYPE;
BEGIN
    IF p_status IS NULL OR p_status NOT IN ('suspended', 'removed')
       OR p_actor IS NULL OR p_tenure IS NULL OR p_applied IS NULL THEN
        RETURN false;
    END IF;
    SELECT * INTO current_member FROM public.org_members
     WHERE tenant_id = p_tenant AND actor_id = p_actor FOR UPDATE NOWAIT;
    IF p_applied THEN
        RETURN NOT FOUND OR (current_member.tenure <> p_tenure
            AND current_member.status IN (p_status, 'removed'));
    END IF;
    RETURN FOUND AND current_member.tenure = p_tenure
       AND (current_member.status = 'active'
            OR (current_member.status = 'suspended' AND p_status = 'removed'));
END;
$$;
REVOKE ALL ON FUNCTION public.auth_org_transition(uuid, uuid, uuid, text, boolean) FROM PUBLIC;

RESET ROLE;
REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END $$;
COMMIT;

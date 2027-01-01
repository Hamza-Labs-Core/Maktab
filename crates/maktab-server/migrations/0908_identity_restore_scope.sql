-- The single-tenant composite has one organization history and one registered
-- web client. Only the restore reader supplies that configuration.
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

CREATE FUNCTION public.auth_matches_binding_scope(
    p_tenant uuid, p_region text, p_environment text, p_issuer text, p_client text)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    -- Check disabled and historical rows too. The binding PK and tenant FKs
    -- cover organization_logins, org_members, login_tx and, through membership,
    -- web_sessions and their socket_tickets.
    SELECT nullif(p_issuer, '') IS NOT NULL AND nullif(p_client, '') IS NOT NULL
       AND EXISTS (SELECT FROM public.org_identity_bindings
                    WHERE tenant_id = p_tenant AND region = p_region
                      AND environment = p_environment AND identity_mode = 'default_hamza_sso')
       AND NOT EXISTS (SELECT FROM public.org_identity_bindings WHERE tenant_id <> p_tenant)
       AND NOT EXISTS (SELECT FROM public.organization_logins
                        WHERE issuer <> p_issuer OR client_id <> p_client)
       AND NOT EXISTS (SELECT FROM public.login_tx
                        WHERE region <> p_region OR issuer <> p_issuer OR client_id <> p_client)
       AND NOT EXISTS (SELECT FROM public.web_sessions WHERE issuer <> p_issuer)
       -- Regional bindings reference identities by (actor, issuer, subject).
       AND NOT EXISTS (SELECT FROM public.identities WHERE iss <> p_issuer)
       AND NOT EXISTS (SELECT FROM public.regional_auth_bindings WHERE client_id <> p_client)
       -- Every refresh references a family, and every family a device.
       -- Pending native transactions and DPoP reservations stand alone.
       AND NOT EXISTS (SELECT FROM public.devices)
       AND NOT EXISTS (SELECT FROM public.native_tx)
       AND NOT EXISTS (SELECT FROM public.dpop_replay);
$$;
REVOKE ALL ON FUNCTION public.auth_matches_binding_scope(uuid, text, text, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.auth_matches_binding_scope(uuid, text, text, text, text)
    TO maktab_identity_restore;

RESET ROLE;
REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END $$;
COMMIT;

-- Synthetic rows only. Exercise the same grants under a managed database owner.
BEGIN;
DO $$
DECLARE
    probe constant regprocedure := 'public.auth_matches_binding_scope(uuid,text,text,text,text)';
BEGIN
    IF NOT EXISTS (
        SELECT FROM pg_proc p JOIN pg_roles r ON p.proowner = r.oid
         WHERE p.oid = probe AND p.prosecdef AND p.provolatile = 's'
           AND p.prorettype = 'boolean'::regtype AND NOT p.proretset
           AND 'search_path=pg_catalog, public, pg_temp' = ANY(p.proconfig)
           AND r.rolname = 'maktab_preauth' AND NOT r.rolcanlogin
           AND NOT r.rolsuper AND NOT r.rolbypassrls)
       OR has_schema_privilege('maktab_preauth', 'public', 'CREATE')
       OR NOT has_function_privilege('maktab_identity_restore', probe, 'EXECUTE')
       OR EXISTS (SELECT FROM pg_proc p, aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                   WHERE p.oid = probe AND a.grantee NOT IN (p.proowner, 'maktab_identity_restore'::regrole))
       OR EXISTS (SELECT FROM pg_roles r WHERE starts_with(r.rolname::text, 'maktab_')
                   AND NOT r.rolcanlogin AND r.rolname NOT IN ('maktab_preauth', 'maktab_identity_restore')
                   AND has_function_privilege(r.oid, probe, 'EXECUTE'))
       OR EXISTS (SELECT FROM unnest(ARRAY['org_identity_bindings', 'organization_logins',
                       'identities', 'regional_auth_bindings', 'login_tx', 'web_sessions',
                       'devices', 'native_tx', 'dpop_replay']) AS t(rel)
                   WHERE has_any_column_privilege('maktab_identity_restore', rel, 'SELECT')) THEN
        RAISE EXCEPTION 'unexpected restore scope privileges';
    END IF;
END $$;

GRANT maktab_app, maktab_identity_restore TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
SET LOCAL ROLE maktab_app;
DO $$
BEGIN
    PERFORM public.auth_matches_binding_scope(gen_random_uuid(), 'eu', 'qa', 'issuer', 'client');
    RAISE EXCEPTION 'app could probe restore scope';
EXCEPTION WHEN insufficient_privilege THEN NULL;
END $$;
RESET ROLE;

DO $$
DECLARE
    tenant constant uuid := gen_random_uuid();
    issuer_url constant text := 'https://auth.qa.hamzalabs.dev';
    web_client constant text := 'f1f371d7-6894-41f8-b7b9-5e37d1eaa26a';
    digest constant bytea := decode(repeat('ab', 32), 'hex');
    mismatch text;
BEGIN
    SET LOCAL ROLE maktab_identity_restore;
    IF public.auth_matches_binding_scope(tenant, 'eu', 'qa', issuer_url, web_client) IS NOT FALSE THEN
        RAISE EXCEPTION 'accepted missing organization';
    END IF;
    RESET ROLE;
    INSERT INTO public.org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode)
    VALUES (tenant, 'scope', 'eu', 'qa', 'default_hamza_sso');
    SET LOCAL ROLE maktab_identity_restore;
    IF public.auth_matches_binding_scope(tenant, 'eu', 'qa', issuer_url, web_client) IS NOT TRUE
       OR public.auth_matches_binding_scope(gen_random_uuid(), 'eu', 'qa', issuer_url, web_client) IS NOT FALSE
       OR public.auth_matches_binding_scope(tenant, 'us', 'qa', issuer_url, web_client) IS NOT FALSE
       OR public.auth_matches_binding_scope(tenant, 'eu', 'stage', issuer_url, web_client) IS NOT FALSE
       OR public.auth_matches_binding_scope(tenant, 'eu', 'qa', NULL, web_client) IS NOT FALSE
       OR public.auth_matches_binding_scope(tenant, 'eu', 'qa', issuer_url, NULL) IS NOT FALSE THEN
        RAISE EXCEPTION 'unexpected organization scope result';
    END IF;
    RESET ROLE;

    INSERT INTO public.organization_logins (tenant_id, issuer, client_id, enabled)
    VALUES (tenant, issuer_url, web_client, false);
    INSERT INTO public.login_tx (state_mac, browser_mac, nonce_hash, verifier_box, tenant_id, region,
                                issuer, client_id, redirect_id, binding_ver, return_route, expires_at)
    VALUES (digest, digest, digest, digest, tenant, 'eu', issuer_url, web_client, 1, 1, 1, now());
    SET LOCAL ROLE maktab_identity_restore;
    IF public.auth_matches_binding_scope(tenant, 'eu', 'qa', issuer_url, web_client) IS NOT TRUE THEN
        RAISE EXCEPTION 'refused matching browser records';
    END IF;
    RESET ROLE;

    -- Roll each mismatch back independently, including expired or disabled rows.
    FOREACH mismatch IN ARRAY ARRAY[
        'UPDATE public.org_identity_bindings SET identity_mode = ''ksa_local_only''',
        'INSERT INTO public.org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode)
         VALUES (gen_random_uuid(), ''second'', ''eu'', ''qa'', ''default_hamza_sso'')',
        'UPDATE public.organization_logins SET issuer = ''https://other.example''',
        'UPDATE public.organization_logins SET client_id = ''other''',
        'UPDATE public.login_tx SET region = ''us''',
        'UPDATE public.login_tx SET issuer = ''https://other.example''',
        'UPDATE public.login_tx SET client_id = ''other''',
        'INSERT INTO public.native_tx (id, tenant_id, region, client, client_id, issuer, jkt,
             binding_ver, device_code_box, poll_interval, next_poll, expires_at)
         SELECT gen_random_uuid(), tenant_id, region, 1, client_id, issuer, state_mac,
                binding_ver, verifier_box, 1, now(), expires_at FROM public.login_tx'
    ] LOOP
        BEGIN
            EXECUTE mismatch;
            SET LOCAL ROLE maktab_identity_restore;
            IF public.auth_matches_binding_scope(tenant, 'eu', 'qa', issuer_url, web_client) IS NOT FALSE THEN
                RAISE EXCEPTION 'accepted out-of-scope snapshot: %', mismatch;
            END IF;
            RAISE SQLSTATE 'MK908';
        EXCEPTION WHEN SQLSTATE 'MK908' THEN NULL;
        END;
    END LOOP;
END $$;
ROLLBACK;

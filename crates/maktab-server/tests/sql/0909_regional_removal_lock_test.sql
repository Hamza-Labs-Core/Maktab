-- No active authority. Exercise the definer as its owner on synthetic rows.
BEGIN;
DO $$
DECLARE
    probe constant regprocedure :=
        'public.auth_lock_regional_removal(uuid,text,text,uuid,text,text,text,uuid,text)';
BEGIN
    IF NOT EXISTS (
        SELECT FROM pg_proc p JOIN pg_roles r ON r.oid = p.proowner
         WHERE p.oid = probe AND p.prosecdef AND p.provolatile = 'v'
           AND p.prorettype = 'boolean'::regtype AND NOT p.proretset
           AND 'search_path=pg_catalog, public, pg_temp' = ANY(p.proconfig)
           AND r.rolname = 'maktab_preauth' AND NOT r.rolcanlogin
           AND NOT r.rolsuper AND NOT r.rolbypassrls)
       OR EXISTS (SELECT FROM pg_proc p, aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                   WHERE p.oid = probe AND a.grantee <> p.proowner)
       OR has_schema_privilege('maktab_preauth', 'public', 'CREATE')
       OR EXISTS (SELECT FROM pg_roles r WHERE starts_with(r.rolname::text, 'maktab_')
                   AND NOT r.rolcanlogin AND r.rolname <> 'maktab_preauth'
                   AND (has_function_privilege(r.oid, probe, 'EXECUTE')
                        OR has_any_column_privilege(r.oid, 'public.regional_auth_bindings',
                                                    'SELECT, INSERT, UPDATE, REFERENCES')
                        OR has_table_privilege(r.oid, 'public.regional_auth_bindings',
                                               'DELETE, TRUNCATE, TRIGGER')))
       OR EXISTS (SELECT FROM public.regional_auth_bindings) THEN
        RAISE EXCEPTION 'unexpected regional removal authority or enrollment';
    END IF;
END $$;

INSERT INTO public.org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode)
VALUES ('00000000-0000-0000-0000-0000000909a1', 'lock-test', 'eu', 'qa', 'default_hamza_sso');
INSERT INTO public.identities (id, iss, sub)
VALUES ('00000000-0000-0000-0000-0000000909b1', 'https://auth.qa.hamzalabs.dev', 'Subject');
INSERT INTO public.regional_auth_bindings
    (enrollment_id, issuer, client_id, auth_user_id, actor_id, oidc_sub)
VALUES ('00000000-0000-0000-0000-0000000909c1', 'https://auth.qa.hamzalabs.dev',
        'f1f371d7-6894-41f8-b7b9-5e37d1eaa26a', 'Account',
        '00000000-0000-0000-0000-0000000909b1', 'Subject');

GRANT maktab_preauth TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
SET LOCAL ROLE maktab_preauth;
DO $$
DECLARE
    tenant constant uuid := '00000000-0000-0000-0000-0000000909a1';
    actor constant uuid := '00000000-0000-0000-0000-0000000909b1';
    enrollment constant uuid := '00000000-0000-0000-0000-0000000909c1';
    issuer constant text := 'https://auth.qa.hamzalabs.dev';
    client constant text := 'f1f371d7-6894-41f8-b7b9-5e37d1eaa26a';
BEGIN
    BEGIN
        UPDATE public.identities SET created_at = now() WHERE id = actor;
        RAISE EXCEPTION 'lock privilege allowed an identity write';
    EXCEPTION WHEN insufficient_privilege THEN NULL;
    END;
    IF public.auth_lock_regional_removal(tenant, 'eu', 'qa', enrollment,
            issuer, client, 'Account', actor, 'Subject') IS NOT TRUE
       OR public.auth_lock_regional_removal(tenant, 'eu', 'qa', gen_random_uuid(),
            issuer, client, 'Account', actor, 'Subject') IS NOT FALSE THEN
        RAISE EXCEPTION 'wrong enrollment match';
    END IF;
    BEGIN
        PERFORM public.auth_lock_regional_removal(tenant, 'eu', 'qa', enrollment,
            issuer, client, 'account', actor, 'Subject');
        RAISE EXCEPTION 'conflicting enrollment accepted';
    EXCEPTION WHEN SQLSTATE 'MK409' THEN NULL;
    END;
    PERFORM public.auth_restore_fence();
    BEGIN
        PERFORM public.auth_lock_regional_removal(tenant, 'eu', 'qa', enrollment,
            issuer, client, 'Account', actor, 'Subject');
        RAISE EXCEPTION 'fenced removal accepted';
    EXCEPTION WHEN SQLSTATE 'MK503' THEN NULL;
    END;
    IF NOT public.auth_has_regional_bindings() OR EXISTS (SELECT FROM public.auth_ledger_applied)
       OR NOT public.auth_restore_pending() THEN
        RAISE EXCEPTION 'preflight changed identity state';
    END IF;
END $$;
RESET ROLE;
ROLLBACK;

-- The managed migration owner installs both helpers without inheriting
-- the definer. No serving role or restore login has an entry point.
BEGIN;
DO $$
DECLARE
    history constant regprocedure :=
        'public.auth_lock_org_history(uuid,text,text,text,text,uuid[],uuid[],uuid[],uuid[],uuid[],bigint,bigint)';
    transition constant regprocedure :=
        'public.auth_org_transition(uuid,uuid,uuid,text,boolean)';
BEGIN
    IF (SELECT count(*) FROM pg_proc p JOIN pg_roles r ON r.oid = p.proowner
         WHERE p.oid IN (history, transition) AND p.prosecdef AND p.provolatile = 'v'
           AND p.prorettype = 'boolean'::regtype AND NOT p.proretset
           AND 'search_path=pg_catalog, public, pg_temp' = ANY(p.proconfig)
           AND r.rolname = 'maktab_preauth' AND NOT r.rolcanlogin
           AND NOT r.rolsuper AND NOT r.rolbypassrls) <> 2
       OR EXISTS (SELECT FROM pg_proc p, aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                   WHERE p.oid IN (history, transition) AND a.grantee <> p.proowner)
       OR has_schema_privilege('maktab_preauth', 'public', 'CREATE')
       OR has_any_column_privilege('maktab_identity_restore', 'public.org_members', 'SELECT, UPDATE')
       OR has_any_column_privilege('maktab_preauth', 'public.workspace_members', 'SELECT, UPDATE')
       OR has_any_column_privilege('maktab_preauth', 'public.drive_ledger_applied', 'SELECT, INSERT')
       OR EXISTS (SELECT FROM pg_roles r WHERE starts_with(r.rolname::text, 'maktab_')
                   AND NOT r.rolcanlogin AND r.rolname <> 'maktab_preauth'
                   AND (has_function_privilege(r.oid, history, 'EXECUTE')
                        OR has_function_privilege(r.oid, transition, 'EXECUTE'))) THEN
        RAISE EXCEPTION 'unexpected organization revocation privileges';
    END IF;
END $$;

INSERT INTO public.org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode)
VALUES ('00000000-0000-0000-0000-0000000911a1', 'org-lock', 'eu', 'qa', 'default_hamza_sso');
INSERT INTO public.identities (id, iss, sub)
VALUES ('00000000-0000-0000-0000-0000000911b1', 'https://auth.qa.hamzalabs.dev', 'Subject');
INSERT INTO public.org_members (tenant_id, actor_id, role, status)
VALUES ('00000000-0000-0000-0000-0000000911a1', '00000000-0000-0000-0000-0000000911b1',
        'member', 'active');

GRANT maktab_preauth TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
SET LOCAL ROLE maktab_preauth;
DO $$
DECLARE
    tenant constant uuid := '00000000-0000-0000-0000-0000000911a1';
    actor constant uuid := '00000000-0000-0000-0000-0000000911b1';
    issuer constant text := 'https://auth.qa.hamzalabs.dev';
    client constant text := 'f1f371d7-6894-41f8-b7b9-5e37d1eaa26a';
    expected uuid;
BEGIN
    SELECT tenure INTO STRICT expected FROM public.org_members WHERE actor_id = actor;
    IF public.auth_lock_org_history(tenant,'eu','qa',issuer,client,'{}','{}','{}','{}','{}',0,0) IS NOT TRUE
       OR public.auth_lock_org_history(tenant,'us','qa',issuer,client,'{}','{}','{}','{}','{}',0,0) IS NOT FALSE
       OR public.auth_lock_org_history(tenant,'eu','qa',issuer,client,'{}',ARRAY[expected],'{}','{}','{}',0,0) IS NOT FALSE
       OR public.auth_org_transition(tenant,actor,expected,'suspended',false) IS NOT TRUE
       OR public.auth_org_transition(tenant,actor,gen_random_uuid(),'removed',false) IS NOT FALSE
       OR public.auth_org_transition(tenant,actor,expected,'active',false) IS NOT FALSE
       OR EXISTS (SELECT FROM public.auth_ledger_applied)
       OR NOT EXISTS (SELECT FROM public.org_members WHERE tenure = expected AND status = 'active') THEN
        RAISE EXCEPTION 'organization preflight accepted stale state or changed the member';
    END IF;
END $$;
RESET ROLE;
ROLLBACK;

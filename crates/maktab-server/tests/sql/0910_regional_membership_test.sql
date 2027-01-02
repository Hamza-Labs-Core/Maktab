-- Both entry points stay private even on a managed installation.
BEGIN;
DO $$
DECLARE
    observation constant regprocedure :=
        'public.auth_matches_regional_member(uuid,uuid,text,text,text,text,text,text,bigint,bigint,uuid[])';
    workspace constant regprocedure := 'public.auth_workspace_member(uuid,uuid,text,uuid)';
BEGIN
    IF (SELECT count(*) FROM pg_proc p JOIN pg_roles r ON r.oid = p.proowner
         WHERE ((p.oid = observation AND r.rolname = 'maktab_preauth')
             OR (p.oid = workspace AND r.rolname = 'maktab_collab_definer'))
           AND p.prosecdef AND p.provolatile = 's'
           AND p.prorettype = 'boolean'::regtype AND NOT p.proretset
           AND 'search_path=pg_catalog, public, pg_temp' = ANY(p.proconfig)
           AND NOT r.rolcanlogin AND NOT r.rolsuper AND NOT r.rolbypassrls
           AND NOT has_schema_privilege(r.oid, 'public', 'CREATE')) <> 2
       OR EXISTS (
           SELECT FROM pg_proc p, aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
           WHERE p.oid IN (observation, workspace) AND a.grantee <> p.proowner
             AND NOT (p.oid = workspace AND a.grantee = 'maktab_preauth'::regrole
                      AND NOT a.is_grantable))
       OR NOT has_function_privilege('maktab_preauth', workspace, 'EXECUTE')
       OR has_any_column_privilege('maktab_preauth', 'public.workspace_members', 'SELECT')
       OR has_any_column_privilege('maktab_collab_definer', 'public.regional_auth_bindings', 'SELECT')
       OR EXISTS (SELECT FROM pg_roles r WHERE starts_with(r.rolname::text, 'maktab_')
                   AND NOT r.rolcanlogin AND r.rolname NOT IN ('maktab_preauth', 'maktab_collab_definer')
                   AND (has_function_privilege(r.oid, observation, 'EXECUTE')
                        OR has_function_privilege(r.oid, workspace, 'EXECUTE'))) THEN
        RAISE EXCEPTION 'unexpected regional membership authority';
    END IF;
END $$;
ROLLBACK;

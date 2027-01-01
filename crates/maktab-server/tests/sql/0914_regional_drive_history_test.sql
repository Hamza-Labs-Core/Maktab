-- The private observation has no runtime caller, including identity restore.
BEGIN;
DO $$
DECLARE
    workspace constant regprocedure := 'public.auth_lock_drive_workspace(uuid,uuid,text)';
    receipts constant regprocedure := 'public.auth_drive_receipts(uuid,uuid,text)';
    members constant regprocedure := 'public.auth_drive_members(uuid,uuid,text)';
BEGIN
    IF (SELECT count(*) FROM pg_proc p JOIN pg_roles r ON r.oid = p.proowner
         WHERE ((p.oid IN (workspace, receipts) AND r.rolname = 'maktab_storage_definer')
             OR (p.oid = members AND r.rolname = 'maktab_collab_definer'))
           AND p.prosecdef AND 'search_path=pg_catalog, public, pg_temp' = ANY(p.proconfig)
           AND NOT r.rolcanlogin AND NOT r.rolsuper AND NOT r.rolbypassrls
           AND NOT has_schema_privilege(r.oid, 'public', 'CREATE')) <> 3
       OR EXISTS (
           SELECT FROM pg_proc p, aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
           WHERE p.oid IN (workspace, receipts, members) AND a.grantee <> p.proowner)
       OR EXISTS (
           SELECT FROM pg_roles r, pg_proc p
            WHERE p.oid IN (workspace, receipts, members) AND r.oid <> p.proowner
              AND starts_with(r.rolname::text, 'maktab_') AND NOT r.rolcanlogin
              AND has_function_privilege(r.oid, p.oid, 'EXECUTE'))
       OR has_any_column_privilege('maktab_identity_restore','public.workspace_members','SELECT')
       OR has_any_column_privilege('maktab_identity_restore','public.drive_ledger_applied','SELECT')
       OR has_any_column_privilege('maktab_collab_definer','public.drive_ledger_applied','SELECT')
       OR has_any_column_privilege('maktab_storage_definer','public.workspace_members','SELECT') THEN
        RAISE EXCEPTION 'unexpected regional Drive authority';
    END IF;
END $$;
ROLLBACK;

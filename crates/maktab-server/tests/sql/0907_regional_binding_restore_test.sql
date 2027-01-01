-- Synthetic enrollments only. Also runs as the managed non-superuser owner.
BEGIN;
DO $$
DECLARE
    rel constant regclass := 'public.regional_auth_bindings';
    replay constant regprocedure :=
        'public.auth_replay_regional_binding(uuid,uuid,text,text,text,uuid,text)';
    presence constant regprocedure := 'public.auth_has_regional_bindings()';
    r record;
BEGIN
    IF NOT (SELECT relrowsecurity AND relforcerowsecurity FROM pg_class WHERE oid = rel)
       OR EXISTS (SELECT 1 FROM public.regional_auth_bindings)
       OR EXISTS (SELECT 1 FROM pg_proc p, aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                   WHERE p.oid IN (replay, presence) AND a.grantee NOT IN (p.proowner, 'maktab_identity_restore'::regrole))
       OR NOT (SELECT prosecdef AND proowner = 'maktab_preauth'::regrole FROM pg_proc WHERE oid = replay)
       OR has_schema_privilege('maktab_preauth', 'public', 'CREATE')
       OR NOT has_function_privilege('maktab_identity_restore', presence, 'EXECUTE')
       OR NOT has_function_privilege('maktab_identity_restore', replay, 'EXECUTE') THEN
        RAISE EXCEPTION 'unexpected regional restore privileges or enrollments';
    END IF;
    FOR r IN SELECT rolname, oid FROM pg_roles
              WHERE starts_with(rolname::text, 'maktab_') AND NOT rolcanlogin LOOP
        IF has_any_column_privilege(r.oid, rel, 'INSERT, UPDATE, REFERENCES')
           OR has_table_privilege(r.oid, rel, 'TRUNCATE, TRIGGER')
           OR (r.rolname <> 'maktab_preauth' AND
               (has_any_column_privilege(r.oid, rel, 'SELECT') OR has_table_privilege(r.oid, rel, 'DELETE')))
           OR (r.rolname NOT IN ('maktab_preauth', 'maktab_identity_restore')
               AND (has_function_privilege(r.oid, replay, 'EXECUTE')
                    OR has_function_privilege(r.oid, presence, 'EXECUTE'))) THEN
            RAISE EXCEPTION 'unexpected regional binding access';
        END IF;
    END LOOP;
END $$;

INSERT INTO public.identities (id, iss, sub)
VALUES ('00000000-0000-0000-0000-0000000907a1', 'https://auth.example', 'Subject');
INSERT INTO public.regional_auth_bindings
    (enrollment_id, issuer, client_id, auth_user_id, actor_id, oidc_sub)
VALUES ('00000000-0000-0000-0000-0000000907b1', 'https://auth.example', 'App', 'Account',
        '00000000-0000-0000-0000-0000000907a1', 'Subject');

GRANT maktab_app, maktab_identity_restore TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
SET LOCAL ROLE maktab_app;
DO $$
BEGIN
    PERFORM public.auth_replay_regional_binding(gen_random_uuid(),
        '00000000-0000-0000-0000-0000000907b1', 'https://auth.example', 'App', 'Account',
        '00000000-0000-0000-0000-0000000907a1', 'Subject');
    RAISE EXCEPTION 'app could replay a fabricated entry';
EXCEPTION WHEN insufficient_privilege THEN NULL;
END $$;
SET LOCAL ROLE maktab_identity_restore;
SELECT public.auth_restore_fence();
RESET ROLE;

DO $$
BEGIN
    INSERT INTO public.regional_auth_bindings
        (issuer, client_id, auth_user_id, actor_id, oidc_sub)
    VALUES ('https://auth.example', 'Other', 'Account',
            '00000000-0000-0000-0000-0000000907a1', 'Subject');
    RAISE EXCEPTION 'enrollment while fenced';
EXCEPTION WHEN SQLSTATE 'MK503' THEN NULL;
END $$;

SET LOCAL ROLE maktab_identity_restore;
DO $$
DECLARE
    actor constant uuid := '00000000-0000-0000-0000-0000000907a1';
    enrollment constant uuid := '00000000-0000-0000-0000-0000000907b1';
    issuer constant text := 'https://auth.example';
    seen constant uuid := '00000000-0000-0000-0000-0000000907c1';
BEGIN
    BEGIN
        PERFORM public.auth_replay_regional_binding(NULL, enrollment, issuer, 'App', 'Account', actor, 'Subject');
        RAISE EXCEPTION 'missing entry accepted';
    EXCEPTION WHEN SQLSTATE 'MK409' THEN NULL;
    END;
    -- Vary one coordinate at a time. Even a new payload under a spent ID does nothing.
    PERFORM public.auth_replay_regional_binding(seen, gen_random_uuid(), issuer, 'App', 'Account', actor, 'Subject');
    PERFORM public.auth_replay_regional_binding(seen, enrollment, issuer, 'App', 'Account', actor, 'Subject');
    PERFORM public.auth_replay_regional_binding(gen_random_uuid(), enrollment, upper(issuer), 'App', 'Account', actor, 'Subject');
    PERFORM public.auth_replay_regional_binding(gen_random_uuid(), enrollment, issuer, 'app', 'Account', actor, 'Subject');
    PERFORM public.auth_replay_regional_binding(gen_random_uuid(), enrollment, issuer, 'App', 'account', actor, 'Subject');
    PERFORM public.auth_replay_regional_binding(gen_random_uuid(), enrollment, issuer, 'App', 'Account', gen_random_uuid(), 'Subject');
    PERFORM public.auth_replay_regional_binding(gen_random_uuid(), enrollment, issuer, 'App', 'Account', actor, 'subject');
END $$;
RESET ROLE;
DO $$
BEGIN
    IF (SELECT count(*) FROM public.regional_auth_bindings) <> 1
       OR NOT EXISTS (SELECT 1 FROM public.auth_ledger_applied
                       WHERE entry_id = '00000000-0000-0000-0000-0000000907c1') THEN
        RAISE EXCEPTION 'inexact or repeated removal';
    END IF;
END $$;
ROLLBACK;

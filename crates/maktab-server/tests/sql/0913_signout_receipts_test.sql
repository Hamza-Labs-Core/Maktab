-- Synthetic receipts only. Also runs as the managed non-superuser owner.
BEGIN;
DO $$
DECLARE
    rel constant regclass := 'public.auth_signout_applied';
    recorder constant regprocedure := 'public.auth_record_signout(uuid,text)';
    lookup constant regprocedure := 'public.auth_signout_applied_ids(uuid[],text[])';
    rotate constant regprocedure := 'public.auth_rotate_refresh(bytea,bytea,bytea,uuid)';
    signouts constant oid[] := ARRAY[
        'public.auth_revoke_session(bytea,uuid)'::regprocedure::oid,
        'public.auth_revoke_sessions_for_sid(text,bytea,uuid)'::regprocedure::oid,
        'public.auth_revoke_family(uuid,uuid,uuid)'::regprocedure::oid,
        'public.auth_revoke_families_for_sid(bytea,uuid)'::regprocedure::oid];
    r record;
BEGIN
    IF NOT (SELECT relrowsecurity AND relforcerowsecurity FROM pg_class WHERE oid = rel)
       OR EXISTS (SELECT FROM public.auth_signout_applied)
       OR has_schema_privilege('maktab_preauth', 'public', 'CREATE')
       OR NOT has_table_privilege('maktab_preauth', rel, 'SELECT')
       OR NOT has_table_privilege('maktab_preauth', rel, 'INSERT') THEN
        RAISE EXCEPTION 'unexpected sign-out receipt table';
    END IF;
    FOR r IN SELECT rolname, oid FROM pg_roles
              WHERE starts_with(rolname::text, 'maktab_') AND NOT rolcanlogin LOOP
        IF has_any_column_privilege(r.oid, rel, 'UPDATE, REFERENCES')
           OR has_table_privilege(r.oid, rel, 'DELETE, TRUNCATE, TRIGGER')
           OR (r.rolname <> 'maktab_preauth'
               AND (has_any_column_privilege(r.oid, rel, 'SELECT, INSERT')
                    OR has_function_privilege(r.oid, recorder, 'EXECUTE')))
           OR (r.rolname NOT IN ('maktab_preauth', 'maktab_identity_restore')
               AND has_function_privilege(r.oid, lookup, 'EXECUTE')) THEN
            RAISE EXCEPTION 'unexpected sign-out receipt access for %', r.rolname;
        END IF;
    END LOOP;
    -- One version of each, still the private definer's, with the grants it had.
    IF (SELECT count(*) FROM pg_proc p JOIN pg_roles o ON o.oid = p.proowner
         WHERE p.pronamespace = 'public'::regnamespace
           AND p.proname IN ('auth_record_signout', 'auth_signout_applied_ids',
               'auth_rotate_refresh', 'auth_revoke_session', 'auth_revoke_sessions_for_sid',
               'auth_revoke_family', 'auth_revoke_families_for_sid')
           AND (p.oid = ANY (signouts) OR p.oid IN (rotate, recorder, lookup))
           AND p.prosecdef AND 'search_path=pg_catalog, public, pg_temp' = ANY (p.proconfig)
           AND o.rolname = 'maktab_preauth' AND NOT o.rolcanlogin
           AND NOT o.rolsuper AND NOT o.rolbypassrls) <> 7
       OR (SELECT count(*) FROM pg_proc p
            WHERE p.pronamespace = 'public'::regnamespace
              AND p.proname IN ('auth_record_signout', 'auth_signout_applied_ids',
                  'auth_rotate_refresh', 'auth_revoke_session', 'auth_revoke_sessions_for_sid',
                  'auth_revoke_family', 'auth_revoke_families_for_sid')) <> 7
       OR EXISTS (SELECT FROM pg_proc p,
                         aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                   WHERE a.grantee <> p.proowner
                     AND ((p.oid = recorder)
                       OR (p.oid = lookup AND a.grantee <> 'maktab_identity_restore'::regrole)
                       OR (p.oid = rotate AND a.grantee <> 'maktab_app'::regrole)
                       OR (p.oid = ANY (signouts) AND a.grantee NOT IN
                           ('maktab_app'::regrole, 'maktab_identity_restore'::regrole))))
       OR NOT has_function_privilege('maktab_identity_restore', lookup, 'EXECUTE')
       OR NOT has_function_privilege('maktab_app', rotate, 'EXECUTE')
       OR NOT (SELECT bool_and(has_function_privilege('maktab_app', f, 'EXECUTE')
                           AND has_function_privilege('maktab_identity_restore', f, 'EXECUTE'))
                 FROM unnest(signouts) AS f) THEN
        RAISE EXCEPTION 'unexpected sign-out function privileges';
    END IF;
END $$;

INSERT INTO public.org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode, enabled)
VALUES ('00000000-0000-0000-0000-0000000913a1', 'signout', 'eu', 'qa', 'default_hamza_sso', true);

GRANT maktab_app, maktab_identity_restore TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
SELECT set_config('maktab.tenant_id', '00000000-0000-0000-0000-0000000913a1', true);

SET LOCAL ROLE maktab_app;
DO $$
DECLARE
    tenant constant uuid := '00000000-0000-0000-0000-0000000913a1';
    entry constant uuid := '00000000-0000-0000-0000-0000000913e1';
    mac constant bytea := decode(repeat('13', 32), 'hex');
BEGIN
    -- Repeats, and one ID for every kind, never refuse a sign-out.
    FOR i IN 1..2 LOOP
        PERFORM public.auth_revoke_session(mac, entry);
        PERFORM public.auth_revoke_sessions_for_sid('https://auth.example', mac, entry);
        PERFORM public.auth_revoke_family(tenant, gen_random_uuid(), entry);
        PERFORM public.auth_revoke_families_for_sid(mac, entry);
    END LOOP;
    BEGIN
        PERFORM public.auth_revoke_session(mac, NULL);
        RAISE EXCEPTION 'sign-out without an entry accepted';
    EXCEPTION WHEN SQLSTATE 'MK409' THEN NULL;
    END;
    BEGIN
        PERFORM public.auth_signout_applied_ids(ARRAY[entry], ARRAY['session']);
        RAISE EXCEPTION 'app read a receipt';
    EXCEPTION WHEN insufficient_privilege THEN NULL;
    END;
END $$;

SET LOCAL ROLE maktab_identity_restore;
DO $$
DECLARE
    tenant constant uuid := '00000000-0000-0000-0000-0000000913a1';
    entry constant uuid := '00000000-0000-0000-0000-0000000913e1';
    other constant uuid := '00000000-0000-0000-0000-0000000913e2';
    kinds constant text[] := ARRAY['families_for_sid', 'family', 'session', 'sessions_for_sid'];
    changed boolean;
    ids uuid[];
    found_kinds text[];
BEGIN
    SELECT array_agg(a.id) INTO ids
      FROM public.auth_ledger_applied_ids(ARRAY[entry, other]) AS a(id);
    IF ids IS NOT NULL THEN
        RAISE EXCEPTION 'a sign-out left the receipt of a lasting change: %', ids;
    END IF;
    SELECT array_agg(s.entry_kind ORDER BY s.entry_kind COLLATE "C") INTO found_kinds
      FROM public.auth_signout_applied_ids(ARRAY[entry, entry, entry, entry], kinds) AS s;
    IF found_kinds IS DISTINCT FROM kinds THEN
        RAISE EXCEPTION 'expected one sign-out receipt of each kind, found %', found_kinds;
    END IF;
    IF EXISTS (SELECT FROM public.auth_signout_applied_ids(ARRAY[entry, other, entry],
                   ARRAY['binding', 'session'])) THEN
        RAISE EXCEPTION 'a sign-out receipt matched another ID, another kind or no kind';
    END IF;
    IF EXISTS (SELECT FROM public.auth_signout_applied_ids(NULL, NULL)) THEN
        RAISE EXCEPTION 'a sign-out receipt matched nothing at all';
    END IF;

    -- The same ID still has to make its lasting change. Each change is a statement of its
    -- own: the lookups are STABLE and read the snapshot their statement started with, so
    -- in one expression with a change they would not see its receipt.
    changed := public.auth_lower_binding(tenant, 2, false, entry);
    IF changed IS NOT TRUE THEN
        RAISE EXCEPTION 'the change that shares an ID with sign-outs returned %', changed;
    END IF;
    SELECT array_agg(a.id) INTO ids
      FROM public.auth_ledger_applied_ids(ARRAY[entry, other]) AS a(id);
    IF ids IS DISTINCT FROM ARRAY[entry] THEN
        RAISE EXCEPTION 'expected the receipt of the first change only, found %', ids;
    END IF;
    changed := public.auth_lower_binding(tenant, 3, false, other);
    IF changed IS NOT TRUE THEN
        RAISE EXCEPTION 'the change with an ID of its own returned %', changed;
    END IF;
    SELECT array_agg(a.id ORDER BY a.id) INTO ids
      FROM public.auth_ledger_applied_ids(ARRAY[entry, other]) AS a(id);
    IF ids IS DISTINCT FROM ARRAY[entry, other] THEN
        RAISE EXCEPTION 'expected the receipts of both changes, found %', ids;
    END IF;
    SELECT array_agg(s.entry_kind) INTO found_kinds
      FROM public.auth_signout_applied_ids(ARRAY[other, other, other, other], kinds) AS s;
    IF found_kinds IS NOT NULL THEN
        RAISE EXCEPTION 'a lasting change left sign-out receipts: %', found_kinds;
    END IF;
END $$;
RESET ROLE;

-- What the tables hold, without the lookups.
DO $$
DECLARE
    entry constant uuid := '00000000-0000-0000-0000-0000000913e1';
    other constant uuid := '00000000-0000-0000-0000-0000000913e2';
    lasting uuid[];
    signouts text[];
    version bigint;
    open_binding boolean;
BEGIN
    SELECT array_agg(entry_id ORDER BY entry_id) INTO lasting
      FROM public.auth_ledger_applied WHERE entry_id IN (entry, other);
    SELECT array_agg(entry_id || ' ' || entry_kind ORDER BY entry_kind COLLATE "C") INTO signouts
      FROM public.auth_signout_applied;
    SELECT binding_ver, enabled INTO STRICT version, open_binding
      FROM public.org_identity_bindings
     WHERE tenant_id = '00000000-0000-0000-0000-0000000913a1';
    IF lasting IS DISTINCT FROM ARRAY[entry, other] THEN
        RAISE EXCEPTION 'unexpected receipts of lasting changes: %', lasting;
    END IF;
    IF signouts IS DISTINCT FROM ARRAY[entry || ' families_for_sid', entry || ' family',
                                       entry || ' session', entry || ' sessions_for_sid'] THEN
        RAISE EXCEPTION 'unexpected receipts of sign-outs: %', signouts;
    END IF;
    IF version <> 3 OR open_binding THEN
        RAISE EXCEPTION 'unexpected binding: version %, enabled %', version, open_binding;
    END IF;
END $$;
ROLLBACK;

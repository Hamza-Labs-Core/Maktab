-- Regional sign-in bindings: closed to every runtime role, exact pairs only, and no effect
-- on memberships. Synthetic rows, rolled back.
BEGIN;
DO $$
DECLARE
    rel constant regclass := 'public.regional_auth_bindings';
    iss1 constant text := 'https://auth.qa.hamzalabs.dev';
    iss2 constant text := 'https://auth.stage.example';
    t1 constant uuid := '00000000-0000-0000-0000-0000000906a1';
    t2 constant uuid := '00000000-0000-0000-0000-0000000906a2';
    a1 constant uuid := '00000000-0000-0000-0000-0000000906b1';
    a2 constant uuid := '00000000-0000-0000-0000-0000000906b2';
    a3 constant uuid := '00000000-0000-0000-0000-0000000906b3';
    a4 constant uuid := '00000000-0000-0000-0000-0000000906b4';
    a5 constant uuid := '00000000-0000-0000-0000-0000000906b5';
    a6 constant uuid := '00000000-0000-0000-0000-0000000906b6';
    nobody constant uuid := '00000000-0000-0000-0000-0000000906bf';
    members text;
    state text;
    broke text;
    stmt text;
    r record;
BEGIN
    IF EXISTS (SELECT 1 FROM public.regional_auth_bindings) THEN
        RAISE EXCEPTION 'the migration enrolled somebody';
    END IF;

    -- Forced RLS, no policy, no grant to anybody but the owner, and no trigger of ours.
    IF NOT (SELECT relrowsecurity AND relforcerowsecurity FROM pg_class WHERE oid = rel)
       OR EXISTS (SELECT 1 FROM pg_policy WHERE polrelid = rel)
       OR EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid = rel AND NOT tgisinternal) THEN
        RAISE EXCEPTION 'unexpected row security or triggers';
    END IF;
    IF EXISTS (SELECT 1 FROM pg_class c,
                      aclexplode(coalesce(c.relacl, acldefault('r', c.relowner))) a
                WHERE c.oid = rel AND a.grantee <> c.relowner)
       OR EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = rel AND attacl IS NOT NULL) THEN
        RAISE EXCEPTION 'somebody besides the owner has a grant';
    END IF;
    FOR r IN SELECT rolname, oid FROM pg_roles
              WHERE starts_with(rolname::text, 'maktab_') AND NOT rolcanlogin LOOP
        IF has_any_column_privilege(r.oid, rel, 'SELECT, INSERT, UPDATE, REFERENCES')
           OR has_table_privilege(r.oid, rel, 'DELETE, TRUNCATE, TRIGGER') THEN
            RAISE EXCEPTION '% has a privilege on the bindings', r.rolname;
        END IF;
    END LOOP;

    -- The exact keys. The actor and subject keys always break together, because identities
    -- pairs them one to one, so the cases below cannot tell them apart.
    FOR r IN SELECT * FROM (VALUES
        ('regional_auth_bindings_pkey', 'PRIMARY KEY (issuer, client_id, auth_user_id)'),
        ('regional_auth_bindings_actor_key', 'UNIQUE (issuer, client_id, actor_id)'),
        ('regional_auth_bindings_sub_key', 'UNIQUE (issuer, client_id, oidc_sub)')
    ) AS t(name, def) LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = rel AND convalidated
                        AND conname = r.name AND pg_get_constraintdef(oid) = r.def) THEN
            RAISE EXCEPTION 'missing key %', r.name;
        END IF;
    END LOOP;
    IF EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = rel AND attnum > 0
                AND (NOT attnotnull
                     OR (atttypid = 'text'::regtype AND attcollation <> '"C"'::regcollation))) THEN
        RAISE EXCEPTION 'a column is nullable or not compared byte for byte';
    END IF;

    INSERT INTO public.org_identity_bindings
           (tenant_id, org_handle, region, environment, identity_mode, enabled)
    VALUES (t1, 'bindings-one', 'eu', 'qa', 'default_hamza_sso', true),
           (t2, 'bindings-two', 'eu', 'qa', 'default_hamza_sso', true);
    INSERT INTO public.identities (id, iss, sub) VALUES
        (a1, iss1, 'Subject-A'), (a2, iss1, 'subject-a'), (a3, iss1, 'subject-c'),
        (a4, iss1, 'person@example.test'), (a5, iss2, 'Subject-A'),
        (a6, iss1, repeat('s', 255));
    -- One actor in two tenants, with a role in each.
    INSERT INTO public.org_members (tenant_id, actor_id, role, status) VALUES
        (t1, a1, 'owner', 'active'), (t2, a1, 'guest', 'active'), (t2, a2, 'member', 'suspended');
    SELECT jsonb_agg(to_jsonb(m) ORDER BY tenant_id, actor_id)::text INTO members
      FROM public.org_members m;

    INSERT INTO public.regional_auth_bindings
           (issuer, client_id, auth_user_id, actor_id, oidc_sub) VALUES
        (iss1, 'client-1', 'User-A', a1, 'Subject-A'),
        -- Another case is another account and another subject.
        (iss1, 'client-1', 'user-a', a2, 'subject-a'),
        -- The same account at another client, and the same IDs at another issuer.
        (iss1, 'client-2', 'User-A', a1, 'Subject-A'),
        (iss2, 'client-1', 'User-A', a5, 'Subject-A'),
        -- The shortest and the longest ID, and both ends of what is allowed.
        (iss1, 'client-2', '~', a2, 'subject-a'),
        (iss1, 'client-1', repeat('!', 255), a6, repeat('s', 255));

    -- Nothing is bound at client-3, so each case there breaks one rule only.
    FOR r IN SELECT * FROM (VALUES
        ('account of another actor', iss1, 'client-1', 'User-A', a3, 'subject-c', '23505', 'pkey'),
        ('second account of an actor', iss1, 'client-1', 'User-B', a1, 'Subject-A', '23505', NULL),
        ('subject of another actor', iss1, 'client-3', 'User-C', a3, 'Subject-A', '23503', 'identity_fk'),
        ('subject in another case', iss1, 'client-3', 'User-C', a3, 'Subject-C', '23503', 'identity_fk'),
        ('another issuer', iss2, 'client-3', 'User-C', a3, 'subject-c', '23503', 'identity_fk'),
        ('no such actor', iss1, 'client-3', 'User-C', nobody, 'subject-c', '23503', 'identity_fk'),
        ('the two IDs are one', iss1, 'client-3', 'subject-c', a3, 'subject-c', '23514', 'distinct_ids'),
        ('an address as subject', iss1, 'client-3', 'User-C', a4, 'person@example.test', '23514', 'oidc_sub_check'),
        ('empty subject', iss1, 'client-3', 'User-C', a3, '', '23514', 'oidc_sub_check'),
        ('long subject', iss1, 'client-3', 'User-C', a3, repeat('s', 256), '23514', 'oidc_sub_check'),
        ('empty ID', iss1, 'client-3', '', a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('long ID', iss1, 'client-3', repeat('u', 256), a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('an address as ID', iss1, 'client-3', 'user@example.test', a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('space', iss1, 'client-3', 'User C', a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('line break at the end', iss1, 'client-3', 'User-C' || chr(10), a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('control character', iss1, 'client-3', 'User-C' || chr(127), a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('not ASCII', iss1, 'client-3', 'User-' || chr(233), a3, 'subject-c', '23514', 'auth_user_id_check'),
        ('empty client', iss1, '', 'User-C', a3, 'subject-c', '23514', 'client_id_check'),
        ('long client', iss1, repeat('c', 129), 'User-C', a3, 'subject-c', '23514', 'client_id_check'),
        ('long issuer', 'https://' || repeat('i', 248), 'client-3', 'User-C', a3, 'subject-c', '23514', 'issuer_check')
    ) AS t(name, iss, client, account, actor, sub, want, rule) LOOP
        state := NULL;
        BEGIN
            INSERT INTO public.regional_auth_bindings
                   (issuer, client_id, auth_user_id, actor_id, oidc_sub)
            VALUES (r.iss, r.client, r.account, r.actor, r.sub);
        -- Every error of class 23.
        EXCEPTION WHEN integrity_constraint_violation THEN
            GET STACKED DIAGNOSTICS state = RETURNED_SQLSTATE, broke = CONSTRAINT_NAME;
        END;
        IF state IS DISTINCT FROM r.want
           OR broke <> coalesce('regional_auth_bindings_' || r.rule, broke) THEN
            RAISE EXCEPTION '%: got % (%)', r.name, state, broke;
        END IF;
    END LOOP;

    -- A bound identity stays as it is. PostgreSQL 18 reports RESTRICT as 23001, 16 as 23503.
    FOREACH stmt IN ARRAY ARRAY[
        'DELETE FROM public.identities WHERE id = $1',
        'UPDATE public.identities SET sub = ''subject-z'' WHERE id = $1',
        'UPDATE public.identities SET iss = ''https://other.example'' WHERE id = $1',
        'UPDATE public.identities SET id = gen_random_uuid() WHERE id = $1'] LOOP
        state := NULL;
        BEGIN
            EXECUTE stmt USING a5;
        EXCEPTION WHEN integrity_constraint_violation THEN
            GET STACKED DIAGNOSTICS state = RETURNED_SQLSTATE, broke = CONSTRAINT_NAME;
        END;
        IF state IS NULL OR broke <> 'regional_auth_bindings_identity_fk' THEN
            RAISE EXCEPTION 'a bound identity changed: %', stmt;
        END IF;
    END LOOP;

    -- Binding changed no membership, and the actor is the same one in both tenants.
    IF (SELECT jsonb_agg(to_jsonb(m) ORDER BY tenant_id, actor_id)::text
          FROM public.org_members m) IS DISTINCT FROM members THEN
        RAISE EXCEPTION 'a binding changed a membership';
    END IF;
    IF (SELECT array_agg(m.tenant_id || ' ' || m.role ORDER BY m.tenant_id)
          FROM public.regional_auth_bindings b JOIN public.org_members m USING (actor_id)
         WHERE b.issuer = iss1 AND b.client_id = 'client-1' AND b.auth_user_id = 'User-A')
       IS DISTINCT FROM ARRAY[t1 || ' owner', t2 || ' guest'] THEN
        RAISE EXCEPTION 'the actor lost a tenant or a role';
    END IF;
    -- Ending one membership leaves the other one and the binding.
    UPDATE public.org_members SET status = 'removed' WHERE tenant_id = t1 AND actor_id = a1;
    IF (SELECT status FROM public.org_members WHERE tenant_id = t2 AND actor_id = a1) <> 'active'
       OR (SELECT count(*) FROM public.regional_auth_bindings WHERE actor_id = a1) <> 2 THEN
        RAISE EXCEPTION 'ending one membership reached further';
    END IF;

    -- Once its binding is gone, an identity without memberships can be deleted.
    DELETE FROM public.regional_auth_bindings WHERE actor_id = a5;
    DELETE FROM public.identities WHERE id = a5;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the identity was not deleted';
    END IF;
END $$;
ROLLBACK;

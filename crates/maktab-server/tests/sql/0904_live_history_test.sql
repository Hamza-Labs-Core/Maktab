BEGIN;
DO $$
DECLARE
    who constant uuid := '00000000-0000-0000-0000-00000000000b';
    ms constant bigint := (extract(epoch FROM clock_timestamp())*1000)::bigint;
    later constant bigint := ms+3600000;
    gone constant bigint := ms-1;
    r record;
BEGIN
    FOR r IN SELECT * FROM (VALUES
        ('a grant from before there were two kinds', 3, 3,
            jsonb_build_object('expires',jsonb_build_object(who,later))),
        ('one that ran out', 3, NULL,
            jsonb_build_object('expires',jsonb_build_object(who,gone))),
        ('nothing given', 3, NULL, '{}'::jsonb),
        ('no row, whatever the policy says', NULL, NULL,
            jsonb_build_object('direct',jsonb_build_object(who,jsonb_build_object('rank',3,'expires',later)))),
        ('the row bounds it', 1, 1,
            jsonb_build_object('direct',jsonb_build_object(who,jsonb_build_object('rank',3,'expires',later)))),
        ('the higher of a name and a link', 3, 3,
            jsonb_build_object('direct',jsonb_build_object(who,jsonb_build_object('rank',1,'expires',later)),
                'joined',jsonb_build_object(who,jsonb_build_array('k')),
                'links',jsonb_build_object('k',jsonb_build_object('rank',3,'expires',later)))),
        ('the name is left when the link ran out', 3, 1,
            jsonb_build_object('direct',jsonb_build_object(who,jsonb_build_object('rank',1,'expires',later)),
                'joined',jsonb_build_object(who,jsonb_build_array('k')),
                'links',jsonb_build_object('k',jsonb_build_object('rank',3,'expires',gone)))),
        ('the name is left when the link is revoked', 3, 2,
            jsonb_build_object('direct',jsonb_build_object(who,jsonb_build_object('rank',2,'expires',later)),
                'joined',jsonb_build_object(who,jsonb_build_array('k')),'links','{}'::jsonb)),
        ('only a link that is gone', 3, NULL,
            jsonb_build_object('expires',jsonb_build_object(who,later),
                'joined',jsonb_build_object(who,jsonb_build_array('k')),'links','{}'::jsonb))
    ) AS t(name,held,expected,policy) LOOP
        IF live_rank(r.policy,who,r.held) IS DISTINCT FROM r.expected THEN
            RAISE EXCEPTION 'live_rank: %, got %', r.name, live_rank(r.policy,who,r.held);
        END IF;
    END LOOP;
    IF has_table_privilege('maktab_app','public.organization_logins','INSERT')
       OR has_table_privilege('maktab_app','public.organization_logins','UPDATE')
       OR has_function_privilege('maktab_drive_app','public.organization_login_set(text,text,jsonb,boolean,jsonb,uuid,uuid)','EXECUTE')
       OR has_function_privilege('maktab_app','public.audit_append(uuid,uuid,text,uuid,text,integer,uuid)','EXECUTE')
       OR has_function_privilege('maktab_collab','public.live_rank(jsonb,uuid,integer)','EXECUTE')
       OR has_table_privilege('maktab_collab','public.live_documents','UPDATE')
       OR has_schema_privilege('maktab_preauth','public','CREATE')
       OR has_schema_privilege('maktab_collab_definer','public','CREATE')
       OR NOT EXISTS (SELECT FROM pg_class WHERE oid='public.organization_logins'::regclass
                      AND relrowsecurity AND relforcerowsecurity)
       OR (SELECT proowner::regrole::text FROM pg_proc WHERE proname='live_edit_guard')<>'maktab_collab_definer' THEN
        RAISE EXCEPTION 'the grants of 0904 are too broad';
    END IF;
END $$;

GRANT maktab_app, maktab_preauth, maktab_audit_definer TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
ALTER TABLE org_identity_bindings NO FORCE ROW LEVEL SECURITY;
INSERT INTO org_identity_bindings(tenant_id,org_handle,region,environment,identity_mode,enabled) VALUES
    ('00000000-0000-0000-0000-0000000904a1','t0904-one','eu','qa','default_hamza_sso',true),
    ('00000000-0000-0000-0000-0000000904a2','t0904-two','eu','qa','default_hamza_sso',true);
ALTER TABLE org_identity_bindings FORCE ROW LEVEL SECURITY;

SET LOCAL ROLE maktab_app;
DO $$
DECLARE
    idp constant text := 'https://login.example';
    who constant uuid := '00000000-0000-0000-0000-0000000904b1';
    said constant text := 'binding success 00000000-0000-0000-0000-000000000000 ' || who;
    r record;
    entry uuid;
    done bigint;
    ver bigint;
    noted text;
BEGIN
    IF organization_login_set(idp,'app','[]',true,NULL,gen_random_uuid(),who) IS NOT NULL THEN
        RAISE EXCEPTION 'a sign-in without a tenant';
    END IF;
    PERFORM set_config('maktab.tenant_id','00000000-0000-0000-0000-0000000904a1',true);
    -- What nobody can record is not changed either.
    BEGIN
        PERFORM organization_login_set(idp,'app','[]',true,NULL,gen_random_uuid(),who);
        RAISE EXCEPTION 'a sign-in without a region for its record';
    EXCEPTION WHEN SQLSTATE 'MK401' THEN NULL;
    END;
    PERFORM set_config('maktab.region','eu',true);
    FOR r IN SELECT * FROM (VALUES
        (1,'the first ends the sessions of the shared sign-in',idp,'app',true,NULL::jsonb,2,2),
        (2,'a change without a look at what is there',idp,'other',true,NULL,NULL,2),
        (3,'another client is no other account',idp,'other',true,jsonb_build_array(idp,'app','[]'::jsonb,true),0,2),
        (4,'another provider',idp||'/two','other',true,jsonb_build_array(idp,'other','[]'::jsonb,true),3,3),
        (5,'none any more',idp||'/two','other',false,jsonb_build_array(idp||'/two','other','[]'::jsonb,true),4,4),
        (6,'a change while it is off',idp,'app',false,jsonb_build_array(idp||'/two','other','[]'::jsonb,false),0,4)
    ) AS t(n,name,issuer,client,enabled,was,expected,ver) ORDER BY n LOOP
        -- Without the entry of the ledger no session of before may end, and none does. And
        -- whoever changes anything has a name in the audit log.
        IF r.expected IS NOT NULL THEN
            BEGIN
                PERFORM organization_login_set(r.issuer,r.client,'[]',r.enabled,r.was,NULL,who);
                RAISE EXCEPTION 'organization_login_set: %, without an entry', r.name;
            EXCEPTION WHEN SQLSTATE 'MK409' THEN NULL;
            END;
            BEGIN
                PERFORM organization_login_set(r.issuer,r.client,'[]',r.enabled,r.was,gen_random_uuid(),NULL);
                RAISE EXCEPTION 'organization_login_set: %, by nobody', r.name;
            EXCEPTION WHEN SQLSTATE 'MK409' THEN NULL;
            END;
        END IF;
        entry := gen_random_uuid();
        done := organization_login_set(r.issuer,r.client,'[]',r.enabled,r.was,entry,who);
        SELECT binding_ver INTO ver FROM org_identity_bindings;
        IF done IS DISTINCT FROM r.expected OR ver<>r.ver THEN
            RAISE EXCEPTION 'organization_login_set: %, got % and %', r.name, done, ver;
        END IF;
        IF r.expected IS NOT NULL
           AND (SELECT binding_ver FROM organization_logins) IS DISTINCT FROM ver THEN
            RAISE EXCEPTION 'organization_login_set: %, saved with another version', r.name;
        END IF;
        RESET ROLE;
        SET LOCAL ROLE maktab_preauth;
        IF EXISTS (SELECT FROM auth_ledger_applied WHERE entry_id=entry)
           IS DISTINCT FROM (coalesce(r.expected,0)>0) THEN
            RAISE EXCEPTION 'organization_login_set: %, its entry', r.name;
        END IF;
        -- The record is there with the change, once, and there is none without it.
        RESET ROLE;
        SET LOCAL ROLE maktab_audit_definer;
        SELECT string_agg(concat_ws(' ',event_code,outcome,target_id,actor_id),',') INTO noted
          FROM audit_entries WHERE region='eu' AND op_id=entry
           AND tenant_id='00000000-0000-0000-0000-0000000904a1';
        IF noted IS DISTINCT FROM (CASE WHEN r.expected IS NOT NULL THEN said END) THEN
            RAISE EXCEPTION 'organization_login_set: %, recorded as %', r.name, noted;
        END IF;
        RESET ROLE;
        SET LOCAL ROLE maktab_app;
    END LOOP;
    IF (SELECT client_id FROM organization_logins)<>'app' THEN
        RAISE EXCEPTION 'the last change is not there';
    END IF;
    PERFORM set_config('maktab.tenant_id','00000000-0000-0000-0000-0000000904a2',true);
    IF EXISTS (SELECT FROM organization_logins)
       OR (SELECT binding_ver FROM org_identity_bindings)<>1 THEN
        RAISE EXCEPTION 'the sign-in of another tenant';
    END IF;
    BEGIN
        PERFORM organization_login_set('http://login.example','app','[]',true,NULL,gen_random_uuid(),who);
        RAISE EXCEPTION 'an address without TLS';
    EXCEPTION WHEN check_violation THEN NULL;
    END;
END $$;
ROLLBACK;

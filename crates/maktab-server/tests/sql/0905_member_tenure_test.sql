-- Copies of the two tables, so that nothing else has to be set up. The last part checks that
-- the real ones have the triggers.
BEGIN;
CREATE TEMP TABLE members (LIKE public.workspace_members INCLUDING DEFAULTS);
CREATE TRIGGER tenure BEFORE UPDATE ON members
    FOR EACH ROW EXECUTE FUNCTION public.workspace_member_tenure();
CREATE TEMP TABLE accounts (LIKE public.org_members INCLUDING DEFAULTS);
CREATE TRIGGER tenure BEFORE UPDATE ON accounts
    FOR EACH ROW EXECUTE FUNCTION public.org_member_tenure();
DO $$
DECLARE
    who constant uuid := '00000000-0000-0000-0000-0000000905b1';
    was uuid;
    got uuid;
    r record;
BEGIN
    FOR r IN SELECT * FROM (VALUES
        ('a longer time', true, '1 hour', true, '2 hours', true),
        ('a shorter time', true, '2 hours', true, '1 hour', true),
        ('no end any more', true, '1 hour', true, NULL, true),
        ('an end for the first time', true, NULL, true, '1 hour', true),
        ('suspended', true, NULL, false, NULL, false),
        ('active again', false, NULL, true, NULL, false),
        ('ended now', true, NULL, true, '-1 second', false),
        ('renewed after the end', true, '-1 second', true, '1 hour', false),
        ('no end any more, after the end', true, '-1 second', true, NULL, false)
    ) AS t(name,active,ends,then_active,then_ends,same) LOOP
        DELETE FROM members;
        INSERT INTO members(tenant_id,workspace_id,principal_id,kind,active,expires_at)
            VALUES (who,who,who,'member',r.active,clock_timestamp()+r.ends::interval)
            RETURNING tenure INTO was;
        UPDATE members SET active=r.then_active,expires_at=clock_timestamp()+r.then_ends::interval
            RETURNING tenure INTO got;
        IF was IS NULL OR got IS NULL OR (was=got) IS DISTINCT FROM r.same THEN
            RAISE EXCEPTION 'workspace membership: %', r.name;
        END IF;
    END LOOP;

    INSERT INTO accounts(tenant_id,actor_id,role,status) VALUES (who,who,'member','active')
        RETURNING tenure INTO was;
    UPDATE accounts SET role='admin' RETURNING tenure INTO got;
    IF got IS DISTINCT FROM was THEN
        RAISE EXCEPTION 'another role is the same membership';
    END IF;
    UPDATE accounts SET status='suspended';
    UPDATE accounts SET status='active' RETURNING tenure INTO got;
    IF got IS NOT DISTINCT FROM was THEN
        RAISE EXCEPTION 'a suspended account came back with its old membership';
    END IF;

    IF (SELECT count(*) FROM pg_trigger WHERE tgenabled='O' AND (tgrelid,tgfoid) IN (
            ('public.workspace_members'::regclass,'public.workspace_member_tenure()'::regprocedure),
            ('public.org_members'::regclass,'public.org_member_tenure()'::regprocedure)))<>2 THEN
        RAISE EXCEPTION 'a membership table has no trigger';
    END IF;
    IF has_column_privilege('maktab_drive_app','public.workspace_members','tenure','UPDATE')
       OR has_column_privilege('maktab_drive_admin','public.workspace_members','tenure','UPDATE')
       OR has_column_privilege('maktab_app','public.org_members','tenure','UPDATE') THEN
        RAISE EXCEPTION 'the grants of 0905 are too broad';
    END IF;
END $$;
ROLLBACK;

-- Both kind transitions end the live draft generation. An unbroken renewal
-- without a membership receipt still retains its generation (0905).
BEGIN;
CREATE TEMP TABLE members (LIKE public.workspace_members INCLUDING DEFAULTS);
CREATE TRIGGER tenure BEFORE UPDATE ON members
    FOR EACH ROW EXECUTE FUNCTION public.workspace_member_tenure();

DO $$
DECLARE
    who constant uuid := '00000000-0000-0000-0000-0000000912a1';
    original uuid;
    guest uuid;
    promoted uuid;
    renewed uuid;
BEGIN
    INSERT INTO members(tenant_id,workspace_id,principal_id,kind,expires_at)
        VALUES (who,who,who,'member',now()+interval '1 hour') RETURNING tenure INTO original;
    UPDATE members SET kind='guest' RETURNING tenure INTO guest;
    UPDATE members SET kind='member' RETURNING tenure INTO promoted;
    IF guest=original OR promoted IN (guest,original) THEN
        RAISE EXCEPTION 'a member/guest transition retained an old tenure';
    END IF;
    UPDATE members SET expires_at=now()+interval '2 hours' RETURNING tenure INTO renewed;
    IF renewed IS DISTINCT FROM promoted THEN
        RAISE EXCEPTION 'a longer membership invalidated live draft recovery';
    END IF;
    UPDATE members SET expires_at=NULL RETURNING tenure INTO renewed;
    IF renewed IS DISTINCT FROM promoted THEN
        RAISE EXCEPTION 'removing an ordinary future end invalidated live draft recovery';
    END IF;
    IF has_column_privilege('maktab_drive_admin','public.workspace_members','tenure','UPDATE')
       OR has_column_privilege('maktab_drive_admin','public.drive_ledger_applied','membership_after','UPDATE')
       OR has_column_privilege('maktab_drive_app','public.drive_ledger_applied','membership_limit','UPDATE') THEN
        RAISE EXCEPTION 'membership evidence can be rewritten';
    END IF;
END $$;
ROLLBACK;

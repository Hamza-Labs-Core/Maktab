-- 0905_member_tenure.sql - a name for each unbroken membership.
--
-- What an editor of a live document has not sent yet is kept for as long as they may edit
-- without a break. A membership that was suspended and is active again, or that ran out and
-- was renewed, looks the same as one that never ended, unless somebody asked in between. Its
-- `tenure` does not: every change out of, or back into, a membership that counts makes a new
-- one. A row that is removed and added again has a new one by default. Another role, or
-- another end before the present one is reached, changes nothing.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

ALTER TABLE public.workspace_members ADD COLUMN tenure uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE public.org_members ADD COLUMN tenure uuid NOT NULL DEFAULT gen_random_uuid();

CREATE FUNCTION public.workspace_member_tenure() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF NOT (OLD.active AND NEW.active)
       OR coalesce(least(OLD.expires_at, NEW.expires_at) <= clock_timestamp(), false) THEN
        NEW.tenure := gen_random_uuid();
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.workspace_member_tenure() FROM PUBLIC;
CREATE TRIGGER workspace_member_tenure BEFORE UPDATE ON public.workspace_members
    FOR EACH ROW EXECUTE FUNCTION public.workspace_member_tenure();

CREATE FUNCTION public.org_member_tenure() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.status <> 'active' OR NEW.status <> 'active' THEN
        NEW.tenure := gen_random_uuid();
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.org_member_tenure() FROM PUBLIC;
CREATE TRIGGER org_member_tenure BEFORE UPDATE ON public.org_members
    FOR EACH ROW EXECUTE FUNCTION public.org_member_tenure();
COMMIT;

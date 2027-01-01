-- A member who became a guest and later returned has a new tenure.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE OR REPLACE FUNCTION public.workspace_member_tenure() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.kind IS DISTINCT FROM NEW.kind
       OR NOT (OLD.active AND NEW.active)
       OR coalesce(least(OLD.expires_at, NEW.expires_at) <= clock_timestamp(), false) THEN
        NEW.tenure := gen_random_uuid();
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.workspace_member_tenure() FROM PUBLIC;
COMMIT;

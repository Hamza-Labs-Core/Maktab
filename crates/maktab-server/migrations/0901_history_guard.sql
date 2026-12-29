-- A published snapshot is not an archive. Only a later, pack-aware routine
-- may remove log entries. Keep the old function for upgrade compatibility.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;
ALTER TABLE sharing_settings ADD COLUMN trash_days integer NOT NULL DEFAULT 30
    CHECK (trash_days BETWEEN 1 AND 36500);

-- The original unnamed constraint has a generated name. Preserve the
-- null-pair constraint and all deadlines already issued.
DO $$
DECLARE old_check name;
BEGIN
    SELECT conname INTO STRICT old_check FROM pg_constraint
     WHERE conrelid='public.drive_items'::regclass AND contype='c'
       AND pg_get_constraintdef(oid) LIKE '%purge_after%trashed_at%interval%';
    EXECUTE format('ALTER TABLE drive_items DROP CONSTRAINT %I', old_check);
END $$;
ALTER TABLE drive_items ADD CONSTRAINT positive_trash_window
    CHECK (purge_after IS NULL OR purge_after > trashed_at);

-- Runs after fixed_drive_item sets the server timestamp. That trigger
-- continues to prevent altering either timestamp once trashed.
CREATE FUNCTION public.sharing_deadline() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE days integer;
BEGIN
    SELECT trash_days INTO STRICT days FROM public.sharing_settings;
    NEW.purge_after := NEW.trashed_at + days * interval '24 hours';
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION sharing_deadline() FROM PUBLIC;
CREATE TRIGGER sharing_deadline BEFORE UPDATE ON drive_items
    FOR EACH ROW WHEN (OLD.trashed_at IS NULL AND NEW.trashed_at IS NOT NULL)
    EXECUTE FUNCTION sharing_deadline();

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
        EXECUTE format('GRANT maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',current_user);
        GRANT CREATE ON SCHEMA public TO maktab_collab_definer;
    END IF;
END $$;
ALTER FUNCTION sharing_deadline() OWNER TO maktab_collab_definer;
SET LOCAL ROLE maktab_collab_definer;
REVOKE EXECUTE ON FUNCTION public.collab_prune_covered_changes(uuid,bigint,bigint)
    FROM PUBLIC, maktab_collab;
RESET ROLE;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer;
        EXECUTE format('REVOKE maktab_collab_definer FROM %I GRANTED BY %I',current_user,current_user);
    END IF;
END $$;
COMMIT;

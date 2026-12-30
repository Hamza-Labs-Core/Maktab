BEGIN;
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_class WHERE oid='public.live_documents'::regclass
                   AND relrowsecurity AND relforcerowsecurity)
       OR has_table_privilege('maktab_collab','public.live_documents','UPDATE')
       OR has_column_privilege('maktab_drive_app','public.live_documents','digest','UPDATE')
       OR has_table_privilege('maktab_drive_app','public.collab_changes','SELECT')
       OR has_function_privilege('maktab_drive_app','public.live_edit_guard()','EXECUTE') THEN
        RAISE EXCEPTION 'regional sharing grants are too broad';
    END IF;
END $$;
GRANT maktab_drive_app TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
SET LOCAL ROLE maktab_drive_app;
DO $$ BEGIN
    IF EXISTS (SELECT FROM public.live_documents) THEN RAISE EXCEPTION 'unscoped read'; END IF;
END $$;
ROLLBACK;

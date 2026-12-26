-- Verify scoped visibility and least privilege without depending on a populated tenant.
BEGIN;
DO $$
DECLARE
    rel regclass;
BEGIN
    FOREACH rel IN ARRAY ARRAY['comment_threads'::regclass, 'comments'::regclass,
        'mentions'::regclass, 'document_mutes'::regclass, 'digest_members'::regclass]
    LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_class c JOIN pg_policy p ON c.oid=p.polrelid
            WHERE c.oid=rel AND c.relrowsecurity AND c.relforcerowsecurity
            AND p.polname='drive_only' AND p.polqual IS NOT NULL AND p.polwithcheck IS NOT NULL
            AND NOT (0::oid=ANY(p.polroles))) THEN
            RAISE EXCEPTION 'Missing restricted read/write policy for %', rel;
        END IF;
        IF NOT has_table_privilege('maktab_drive_app',rel,'INSERT')
            OR has_table_privilege('maktab_drive_app',rel,'TRUNCATE') THEN
            RAISE EXCEPTION 'Unexpected runtime grants for %', rel;
        END IF;
    END LOOP;
    IF has_column_privilege('maktab_drive_app','comment_threads','author_id','UPDATE')
        OR has_table_privilege('maktab_drive_app','comments','UPDATE,DELETE')
        OR has_table_privilege('maktab_drive_app','mentions','UPDATE,DELETE') THEN
        RAISE EXCEPTION 'Runtime can rewrite discussion authors or content';
    END IF;
END;
$$;
ROLLBACK;

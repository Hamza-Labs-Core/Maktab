-- Assertions for 0611_search_templates.sql, run by the `migrations-postgres` CI job
-- against a throwaway PostgreSQL right after that migration was applied (every earlier
-- migration of MIGRATIONS is in place). Everything runs in one transaction that is rolled
-- back. All rows are synthetic.

\set ON_ERROR_STOP on

BEGIN;

-- The audit chain knows the three template codes, still knows the codes of 0606, and
-- still refuses any other.
DO $$
DECLARE
    r record;
BEGIN
    FOR r IN
        SELECT * FROM (VALUES
            ('template.publish', 'acl_change'),
            ('template.clone', 'access'),
            ('template.retire', 'revocation'),
            ('drive.blob_grant', 'access'),
            ('drive.blob_authorize', 'access'),
            ('drive.blob_finalize', 'access'),
            ('drive.blob_commit', 'access'),
            ('drive.blob_reconcile', 'access'),
            ('drive.blob_revoke', 'revocation'),
            ('drive.epoch_reconcile', 'revocation'),
            ('share.grant.put', 'acl_change'),
            ('share.grant.delete', 'acl_change'),
            ('share.boundary.set', 'acl_change'),
            ('share.transfer.offer', 'acl_change'),
            ('share.transfer.accept', 'acl_change'),
            ('share.transfer.cancel', 'acl_change'),
            ('share.link.create', 'acl_change'),
            ('share.link.patch', 'acl_change'),
            ('share.invite.accept', 'acl_change'),
            ('share.invite.cancel', 'acl_change'),
            ('share.link.revoke', 'revocation'),
            ('share.passcode.lockout', 'access_denied'),
            ('share.otp.lockout', 'access_denied'),
            ('share.link.ceiling', 'access_denied'),
            ('template.unknown', NULL),
            ('template.clone ', NULL)
        ) AS expected (code, event)
    LOOP
        IF public.drive_audit_event_code(r.code) IS DISTINCT FROM r.event THEN
            RAISE EXCEPTION 'code % maps to %', r.code, public.drive_audit_event_code(r.code);
        END IF;
    END LOOP;
    IF has_function_privilege('public', 'drive_audit_event_code(text)', 'EXECUTE')
       OR has_function_privilege('maktab_drive_app', 'drive_audit_event_code(text)', 'EXECUTE') THEN
        RAISE EXCEPTION 'the replaced function gained a grant';
    END IF;
    IF NOT has_function_privilege('maktab_audit_definer', 'drive_audit_event_code(text)',
                                  'EXECUTE') THEN
        RAISE EXCEPTION 'the audit chain lost the function';
    END IF;
END
$$;

-- The text lookups belong to the application role alone, and take the permitted items.
DO $$
DECLARE
    f regprocedure;
    r text;
BEGIN
    FOREACH f IN ARRAY ARRAY[
        'search_chunks_match(uuid[],text,text,integer,boolean,text,text)'::regprocedure,
        'search_chunks_suggest(uuid[],text,integer)'::regprocedure
    ] LOOP
        IF NOT has_function_privilege('maktab_drive_app', f, 'EXECUTE') THEN
            RAISE EXCEPTION '% is not available to the application', f;
        END IF;
        FOREACH r IN ARRAY ARRAY['public', 'maktab_drive_locator', 'maktab_drive_purge',
                                 'maktab_drive_admin', 'maktab_scanner'] LOOP
            IF has_function_privilege(r, f, 'EXECUTE') THEN
                RAISE EXCEPTION '% may run %', r, f;
            END IF;
        END LOOP;
    END LOOP;
END
$$;

-- Nothing of 0611 opens the upload gate: the application role still cannot take any step
-- of the scanner, nor write an upload.
DO $$
DECLARE
    f record;
BEGIN
    FOR f IN
        SELECT p.oid::regprocedure AS name FROM pg_proc p
          JOIN pg_namespace n ON n.oid = p.pronamespace
         WHERE n.nspname = 'public'
           AND p.proname IN ('quarantine_lease', 'quarantine_complete', 'quarantine_publish')
    LOOP
        IF has_function_privilege('maktab_drive_app', f.name, 'EXECUTE') THEN
            RAISE EXCEPTION 'the application role may run %', f.name;
        END IF;
    END LOOP;
    IF has_table_privilege('maktab_drive_app', 'quarantine_uploads', 'INSERT')
       OR has_table_privilege('maktab_drive_app', 'quarantine_uploads', 'UPDATE') THEN
        RAISE EXCEPTION 'the application role may write uploads';
    END IF;
END
$$;

ROLLBACK;

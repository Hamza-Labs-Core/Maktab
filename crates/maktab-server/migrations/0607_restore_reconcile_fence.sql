-- 0607_restore_reconcile_fence.sql - S06-02 follow-up: revocations survive a restore.
--
-- Applied independently on each EU and US regional primary after 0605_storage.sql.
-- Nothing here is replicated across regions.
--
-- Every revocation made through Drive sharing or the identity fence appends an entry to
-- the object-locked revocation ledger before it commits, and records the entry's id in
-- `drive_ledger_applied` in the same transaction. A database restored from a backup
-- holds exactly the ids of the changes the backup has, so the restore reconcile makes
-- every other ledgered change again, entry by entry, without comparing epochs.
--
-- Between the restore and the reconcile the workspace is fenced: `reconcile_pending` is
-- set by the restore path (or at startup, when the ledger names an entry the database
-- has not applied), and while it is set no statement may move the workspace ACL epoch,
-- which every access, sharing, link and membership change does. The application refuses
-- reads in a fenced workspace too. The reconcile clears the mark in the statement that
-- raises the epoch for the last time.

BEGIN;

ALTER TABLE workspaces
    ADD COLUMN reconcile_pending boolean NOT NULL DEFAULT false;

CREATE FUNCTION workspaces_reconcile_fence()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF OLD.reconcile_pending AND NEW.reconcile_pending
       AND NEW.acl_epoch IS DISTINCT FROM OLD.acl_epoch THEN
        RAISE EXCEPTION 'workspace restore reconcile pending' USING ERRCODE = 'MK503';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER workspaces_reconcile_fence BEFORE UPDATE OF acl_epoch ON workspaces
    FOR EACH ROW EXECUTE FUNCTION workspaces_reconcile_fence();
REVOKE ALL ON FUNCTION workspaces_reconcile_fence() FROM PUBLIC;

GRANT UPDATE (reconcile_pending) ON workspaces TO maktab_drive_app;

CREATE TABLE drive_ledger_applied (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    entry_id     uuid NOT NULL DEFAULT pg_catalog.gen_random_uuid(),
    applied_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, entry_id),
    CONSTRAINT drive_ledger_applied_workspace_fk
        FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id)
        ON DELETE CASCADE
);

ALTER TABLE drive_ledger_applied ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_ledger_applied FORCE ROW LEVEL SECURITY;

CREATE POLICY drive_ledger_applied_rls ON drive_ledger_applied
    TO maktab_drive_app, maktab_drive_admin
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

REVOKE ALL ON drive_ledger_applied FROM PUBLIC;

-- Append-only: a record is never changed or removed by the application.
GRANT SELECT, INSERT ON drive_ledger_applied TO maktab_drive_app, maktab_drive_admin;

COMMIT;

-- 0607_restore_reconcile_fence.sql - S06-02 follow-up: revocations survive a restore.
--
-- Applied independently on each EU and US regional primary after
-- 0606_quarantine_audit.sql.
-- Nothing here is replicated across regions.
--
-- Every revocation (Drive sharing, the identity fence, the organization ceiling, a move, the
-- Trash, a permanent deletion) appends an entry to
-- the object-locked revocation ledger before it commits, and records the entry's id in
-- `drive_ledger_applied` in the same transaction. A database restored from a backup
-- holds exactly the ids of the changes the backup has, so the restore reconcile makes
-- every other ledgered change again, entry by entry, without comparing epochs.
--
-- Between the restore and the reconcile the workspace is fenced: `reconcile_pending` is
-- set by the restore path (or at startup, when the ledger names an entry the database
-- has not applied), and while it is set no statement may move the workspace ACL epoch,
-- which every access, sharing, link and membership change does. The application refuses
-- reads in a fenced workspace too.
--
-- No runtime role may write `reconcile_pending` itself. `drive_reconcile_fence` sets it
-- and `drive_reconcile_lift` clears it, in the one statement that raises the epoch past
-- every decision made on the restored state, and only once every ledger entry it is given
-- is recorded as applied.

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

-- The reconcile narrows the organization ceiling again while the workspace is fenced, when
-- the epoch may not move. Nothing is decided in a fenced workspace, and the fence is lifted
-- only by a newer epoch, so no decision made under the wider ceiling survives.
CREATE OR REPLACE FUNCTION workspaces_ceiling_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.ceiling_bits IS DISTINCT FROM OLD.ceiling_bits
       AND NEW.acl_epoch <= OLD.acl_epoch
       AND NOT (OLD.reconcile_pending AND NEW.reconcile_pending
                AND NEW.ceiling_bits & OLD.ceiling_bits = NEW.ceiling_bits) THEN
        RAISE EXCEPTION 'a ceiling change must move acl_epoch' USING ERRCODE = 'MK409';
    END IF;
    RETURN NEW;
END
$$;

CREATE TABLE drive_ledger_applied (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    entry_id     uuid NOT NULL DEFAULT pg_catalog.gen_random_uuid(),
    applied_at   timestamptz NOT NULL DEFAULT now(),
    -- The reconcile corrected something for this entry and has not written its audit
    -- record yet. The identity corrections commit before the ones that end with the audit
    -- records, so a retry after a crash in between finds here which records are owed.
    audit_pending boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, workspace_id, entry_id),
    CONSTRAINT drive_ledger_applied_workspace_fk
        FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id)
        ON DELETE CASCADE
);

ALTER TABLE drive_ledger_applied ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_ledger_applied FORCE ROW LEVEL SECURITY;

CREATE POLICY drive_ledger_applied_rls ON drive_ledger_applied
    TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin, maktab_storage_definer
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

REVOKE ALL ON drive_ledger_applied FROM PUBLIC;

-- Append-only: a record is never changed or removed by the application. Only
-- drive_reconcile_lift settles `audit_pending`.
GRANT SELECT, INSERT ON drive_ledger_applied
    TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

-- Fence the bound workspace. True when it was not fenced yet.
CREATE FUNCTION drive_reconcile_fence(p_tenant uuid, p_workspace uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    UPDATE public.workspaces
       SET reconcile_pending = true
     WHERE tenant_id = p_tenant AND workspace_id = p_workspace AND NOT reconcile_pending;
    RETURN FOUND;
END
$$;

-- Lift the fence of the bound workspace at ACL epoch `p_epoch`, which must be newer than
-- every decision made on the restored state. `p_entries` are the ids of the workspace's
-- ledger entries: one that is not recorded as applied keeps the fence up.
CREATE FUNCTION drive_reconcile_lift(
    p_tenant uuid, p_workspace uuid, p_epoch bigint, p_entries uuid[])
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    -- The workspace row first, as in every sharing change.
    UPDATE public.workspaces
       SET acl_epoch = p_epoch, reconcile_pending = false
     WHERE tenant_id = p_tenant AND workspace_id = p_workspace
       AND reconcile_pending AND acl_epoch < p_epoch;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'workspace is not fenced below this epoch' USING ERRCODE = 'MK409';
    END IF;
    IF p_entries IS NULL OR pg_catalog.cardinality(p_entries) = 0 OR EXISTS (
        SELECT 1 FROM pg_catalog.unnest(p_entries) AS e(entry_id)
         WHERE NOT EXISTS (
            SELECT 1 FROM public.drive_ledger_applied a
             WHERE a.tenant_id = p_tenant AND a.workspace_id = p_workspace
               AND a.entry_id = e.entry_id)
    ) THEN
        RAISE EXCEPTION 'a ledger entry is not applied' USING ERRCODE = 'MK409';
    END IF;
    UPDATE public.drive_ledger_applied
       SET audit_pending = false
     WHERE tenant_id = p_tenant AND workspace_id = p_workspace AND audit_pending
       AND entry_id = ANY (p_entries);
END
$$;

REVOKE ALL ON FUNCTION
    drive_reconcile_fence(uuid, uuid),
    drive_reconcile_lift(uuid, uuid, bigint, uuid[])
FROM PUBLIC;
GRANT EXECUTE ON FUNCTION
    drive_reconcile_fence(uuid, uuid),
    drive_reconcile_lift(uuid, uuid, bigint, uuid[])
TO maktab_drive_app;

-- Both run as the storage definer role of 0605_storage.sql (no login, no members, owns no
-- table), so the scope policies of the bound workspace still apply.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_storage_definer TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_storage_definer;
    END IF;
END
$$;

ALTER FUNCTION drive_reconcile_fence(uuid, uuid) OWNER TO maktab_storage_definer;
ALTER FUNCTION drive_reconcile_lift(uuid, uuid, bigint, uuid[]) OWNER TO maktab_storage_definer;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_storage_definer;
        EXECUTE format('REVOKE maktab_storage_definer FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END
$$;
GRANT UPDATE (acl_epoch, reconcile_pending) ON workspaces TO maktab_storage_definer;
GRANT SELECT ON drive_ledger_applied TO maktab_storage_definer;
GRANT UPDATE (audit_pending) ON drive_ledger_applied TO maktab_storage_definer;

COMMIT;

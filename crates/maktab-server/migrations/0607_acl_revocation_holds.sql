-- 0607_acl_revocation_holds.sql - S06-02 follow-up: account revocations survive a restore.
--
-- Applied independently on each EU and US regional primary after 0301_drive_blob_grants.sql
-- (and 0604_share_audit_regions.sql). Nothing here is replicated across regions.
--
-- The Drive permissions service and the identity fence append every account revocation
-- (a removed or lowered grant, a restricted boundary, a removed member, group or group
-- membership, a deactivated member) to the object-locked revocation ledger before they
-- commit. A database restored from before such a revocation still grants what it took
-- away. The blob gateway's reconcile reads the ledger and writes one hold per entry here:
-- while the workspace ACL epoch is at most `held_epoch`, the blob projection refuses the
-- accounts the hold covers on `root_item` and below (the nil id: the whole workspace).
-- Any ACL change in the workspace after the restore raises the epoch past the hold, and
-- the ACL decides again.
--
-- A hold is only ever added or raised. The application role cannot delete one or lower
-- its epoch.

BEGIN;

CREATE TABLE drive_access_holds (
    tenant_id    uuid NOT NULL,
    workspace_id uuid NOT NULL,
    subject_kind text COLLATE "C" NOT NULL
        CHECK (subject_kind IN ('user', 'member', 'group', 'workspace')),
    subject_id   uuid NOT NULL,
    -- The item the revocation was made on; the nil id for the whole workspace.
    root_item    uuid NOT NULL,
    held_epoch   bigint NOT NULL CHECK (held_epoch >= 1),
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, subject_kind, subject_id, root_item),
    CONSTRAINT drive_access_holds_workspace_fk
        FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id)
        ON DELETE CASCADE
);

CREATE INDEX drive_access_holds_epoch
    ON drive_access_holds (tenant_id, workspace_id, held_epoch);

CREATE FUNCTION guard_drive_access_hold() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.subject_kind, NEW.subject_id, NEW.root_item,
        NEW.created_at)
       IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.subject_kind, OLD.subject_id, OLD.root_item,
        OLD.created_at) THEN
        RAISE EXCEPTION 'immutable access hold binding';
    END IF;
    IF NEW.held_epoch < OLD.held_epoch THEN
        RAISE EXCEPTION 'an access hold is never lowered';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER drive_access_holds_guard
    BEFORE UPDATE ON drive_access_holds
    FOR EACH ROW
    EXECUTE FUNCTION guard_drive_access_hold();

ALTER TABLE drive_access_holds ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_access_holds FORCE ROW LEVEL SECURITY;

CREATE POLICY drive_access_holds_rls ON drive_access_holds TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

REVOKE ALL ON drive_access_holds FROM PUBLIC;
REVOKE ALL ON FUNCTION guard_drive_access_hold() FROM PUBLIC;

GRANT SELECT, INSERT ON drive_access_holds TO maktab_drive_app;
GRANT UPDATE (held_epoch, updated_at) ON drive_access_holds TO maktab_drive_app;

COMMIT;

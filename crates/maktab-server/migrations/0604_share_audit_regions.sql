-- 0604_share_audit_regions.sql - S06-02 review round 4: every region chains its audit.
--
-- Applied independently on each regional primary after 0301_drive_blob_grants.sql, which
-- created `drive_audit_events` for the EU and US blob gateway only. Sharing records are
-- written in every home region, ME-KSA (the primary region) and AE included, so the
-- tenant hash chain must accept them there too. The chain itself is unchanged: the region
-- is already part of every entry hash, and rows stay append-only.

--
-- The new check is added NOT VALID, which takes the table lock only briefly and scans
-- nothing, and is validated after that commit under a lock that lets the chain keep
-- growing. The EU and US chains already hold rows; every one of them passes the wider
-- check. New rows are checked from the first commit on.

BEGIN;

ALTER TABLE drive_audit_events DROP CONSTRAINT drive_audit_events_region_check;
ALTER TABLE drive_audit_events ADD CONSTRAINT drive_audit_events_region_check
    CHECK (region IN ('me-ksa', 'eu', 'us', 'ae')) NOT VALID;

COMMIT;

ALTER TABLE drive_audit_events VALIDATE CONSTRAINT drive_audit_events_region_check;

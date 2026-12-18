-- 0802_sign_report.sql - S08-02 verification report cache with explicit invalidation.
--
-- Applied independently in every regional database. Nothing here is replicated across
-- regions.
--
-- * A row is only a hint. The service still requires workspace authorization and the
--   exact artifact version on every cache hit, and treats a row as stale once
--   `valid_until` (the earliest evidence expiry) passes, the trust list or policy is
--   replaced, or a revocation alert arrives.
-- * `report_ref` points at the stored report payload; certificate names, serial numbers
--   and document bytes are never written here.
-- * The table ENABLEs and FORCEs row-level security. The application binds
--   `SET LOCAL maktab.workspace_id = '<uuid>'` inside each transaction, so pooled
--   connections start every transaction without workspace scope. Missing scope matches
--   no rows.

BEGIN;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_app') THEN
        CREATE ROLE maktab_app NOLOGIN NOBYPASSRLS;
    END IF;
END
$$;

CREATE TABLE sign_report (
    workspace_id     uuid NOT NULL,
    artifact_id      uuid NOT NULL,
    artifact_version bigint NOT NULL CHECK (artifact_version >= 1),
    digest           bytea NOT NULL CHECK (octet_length(digest) = 32),
    policy_version   bigint NOT NULL CHECK (policy_version >= 0),
    trust_version    bigint NOT NULL CHECK (trust_version >= 1),
    checked_at       timestamptz NOT NULL,
    valid_until      timestamptz NOT NULL,
    report_ref       uuid NOT NULL,
    CONSTRAINT sign_report_window CHECK (valid_until > checked_at),
    PRIMARY KEY (workspace_id, artifact_id, digest, policy_version, trust_version)
);

-- Explicit invalidation by artifact and by expiry sweep.
CREATE INDEX sign_report_artifact ON sign_report (workspace_id, artifact_id);
CREATE INDEX sign_report_valid_until ON sign_report (valid_until);

ALTER TABLE sign_report ENABLE ROW LEVEL SECURITY;
ALTER TABLE sign_report FORCE ROW LEVEL SECURITY;

CREATE POLICY sign_report_workspace ON sign_report TO maktab_app
    USING (workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid)
    WITH CHECK (workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid);

REVOKE ALL ON sign_report FROM PUBLIC;
GRANT SELECT, INSERT, UPDATE, DELETE ON sign_report TO maktab_app;

COMMIT;

-- S08-03. Regional envelope storage. The host binds all three maktab.* GUCs
-- transaction-locally and locks the parent before advancing any child.
BEGIN;

CREATE UNIQUE INDEX sign_workspace_home ON workspaces (tenant_id, workspace_id, home_region);

CREATE TABLE sign_envelope (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, id uuid NOT NULL,
    sender_id uuid NOT NULL, policy_ref uuid NOT NULL, expires_at timestamptz NOT NULL,
    state text NOT NULL CHECK (state IN ('Draft','Sent','Delivered','Finalizing','Completed','Declined','Voided','Expired')),
    version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    head_seq bigint NOT NULL DEFAULT 0 CHECK (head_seq >= 0),
    fence bigint NOT NULL DEFAULT 0 CHECK (fence >= 0),
    lease_until timestamptz, lease_op uuid, lease_slot uuid, lease_generation bigint,
    original_sha bytea NOT NULL CHECK (octet_length(original_sha) = 32),
    agreement_ref uuid, certificate_ref uuid,
    CHECK ((state = 'Completed' AND agreement_ref IS NOT NULL AND certificate_ref IS NOT NULL)
        OR (state <> 'Completed' AND agreement_ref IS NULL AND certificate_ref IS NULL)),
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region)
);
CREATE INDEX sign_due ON sign_envelope (tenant_id, workspace_id, expires_at)
    WHERE state IN ('Sent','Delivered');

CREATE TABLE sign_slot (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
    id uuid NOT NULL, group_no int NOT NULL CHECK (group_no > 0),
    role text NOT NULL CHECK (role IN ('Sign','Approve','Copy','InPerson','Witness','Notary')),
    identity_ref uuid NOT NULL, generation bigint NOT NULL CHECK (generation >= 0),
    assurance int NOT NULL CHECK (assurance > 0), status text NOT NULL,
    token_digest bytea CHECK (octet_length(token_digest) = 32), consent_ref uuid,
    PRIMARY KEY (tenant_id, workspace_id, region, envelope_id, id),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id) REFERENCES sign_envelope
);

CREATE TABLE sign_event (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
    seq bigint NOT NULL CHECK (seq > 0), id uuid NOT NULL, at_utc timestamptz NOT NULL,
    kind text NOT NULL, event_ref uuid NOT NULL,
    prev bytea NOT NULL CHECK (octet_length(prev) = 32),
    digest bytea NOT NULL CHECK (octet_length(digest) = 32),
    PRIMARY KEY (tenant_id, workspace_id, region, envelope_id, seq),
    UNIQUE (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id) REFERENCES sign_envelope
);

CREATE TABLE sign_revision (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
    seq bigint NOT NULL CHECK (seq > 0), op_id uuid NOT NULL, blob_ref uuid NOT NULL,
    sha bytea NOT NULL CHECK (octet_length(sha) = 32),
    parent_sha bytea NOT NULL CHECK (octet_length(parent_sha) = 32),
    PRIMARY KEY (tenant_id, workspace_id, region, envelope_id, seq),
    UNIQUE (tenant_id, workspace_id, region, op_id),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id) REFERENCES sign_envelope
);

CREATE TABLE sign_receipt (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
    actor uuid NOT NULL, route text NOT NULL, command_key uuid NOT NULL,
    body_digest bytea NOT NULL CHECK (octet_length(body_digest) = 32), response_ref uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, actor, route, command_key),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id) REFERENCES sign_envelope
);

CREATE TABLE sign_outbox (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
    seq bigint NOT NULL, job_id uuid NOT NULL, payload_ref uuid NOT NULL,
    due_at timestamptz NOT NULL, dispatched_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, region, job_id),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, seq) REFERENCES sign_event
);
CREATE INDEX sign_jobs_due ON sign_outbox (tenant_id, workspace_id, due_at) WHERE dispatched_at IS NULL;

DO $$
DECLARE
    relation_name text;
    scope_sql constant text := $scope$
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
        AND region = current_setting('maktab.region', true)
    $scope$;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY['sign_envelope','sign_slot','sign_event','sign_revision','sign_receipt','sign_outbox']
    LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', relation_name);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', relation_name);
        EXECUTE format('CREATE POLICY isolate ON %I TO maktab_app USING (%s) WITH CHECK (%s)',
                       relation_name, scope_sql, scope_sql);
        EXECUTE format('REVOKE ALL ON %I FROM PUBLIC', relation_name);
        EXECUTE format('GRANT SELECT, INSERT ON %I TO maktab_app', relation_name);
    END LOOP;
END
$$;
GRANT UPDATE ON sign_envelope, sign_slot, sign_outbox TO maktab_app;
REVOKE UPDATE, DELETE ON sign_event, sign_revision, sign_receipt FROM maktab_app;

COMMIT;

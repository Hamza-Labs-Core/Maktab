-- S08-07. The regional host locks the envelope before child rows.
BEGIN;

CREATE TABLE sign_external_op (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    envelope_id uuid NOT NULL, slot_id uuid NOT NULL, id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('delivery', 'idv', 'payment')),
    adapter uuid NOT NULL, merchant_scope uuid NOT NULL, external_ref uuid,
    generation bigint NOT NULL CHECK (generation >= 0),
    terms_sha bytea NOT NULL CHECK (octet_length(terms_sha) = 32),
    nonce_sha bytea CHECK (octet_length(nonce_sha) = 32),
    amount_minor bigint, currency char(3), state text NOT NULL,
    evidence_ref uuid, expires_at timestamptz NOT NULL, delete_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    UNIQUE (tenant_id, workspace_id, region, adapter, merchant_scope, external_ref),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, slot_id) REFERENCES sign_slot,
    CHECK (kind <> 'payment' OR (amount_minor IS NOT NULL AND amount_minor > 0
        AND currency IS NOT NULL AND currency ~ '^[A-Z]{3}$')),
    CHECK (kind <> 'idv' OR (nonce_sha IS NOT NULL AND (evidence_ref IS NULL OR delete_at IS NOT NULL)))
);

CREATE TABLE sign_callback (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    adapter uuid NOT NULL, event_id uuid NOT NULL, op_id uuid NOT NULL, received_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, adapter, event_id),
    FOREIGN KEY (tenant_id, workspace_id, region, op_id) REFERENCES sign_external_op
);

CREATE TABLE sign_attestation (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    envelope_id uuid NOT NULL, witness_slot uuid NOT NULL, subject_seq bigint NOT NULL,
    subject_digest bytea NOT NULL CHECK (octet_length(subject_digest) = 32),
    revision_sha bytea NOT NULL CHECK (octet_length(revision_sha) = 32), evidence_ref uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, envelope_id, witness_slot, subject_seq),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, witness_slot) REFERENCES sign_slot,
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, subject_seq) REFERENCES sign_event
);

DO $$
DECLARE
    relation_name text;
    scope_sql constant text := $scope$
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
        AND region = current_setting('maktab.region', true)
    $scope$;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY['sign_external_op','sign_callback','sign_attestation']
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
GRANT UPDATE ON sign_external_op TO maktab_app;

COMMIT;

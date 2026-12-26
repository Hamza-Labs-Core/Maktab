-- S08-05. Store opaque evidence references only. Never persist activation data.
BEGIN;

CREATE TABLE sign_provider_op (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    envelope_id uuid NOT NULL, slot_id uuid NOT NULL, id uuid NOT NULL,
    provider uuid NOT NULL, policy_version bigint NOT NULL CHECK (policy_version > 0),
    intent_sha bytea NOT NULL CHECK (octet_length(intent_sha) = 32),
    subject_kind text NOT NULL CHECK (subject_kind IN ('organization','individual')),
    generation bigint NOT NULL CHECK (generation >= 0), fence bigint NOT NULL CHECK (fence > 0),
    state text NOT NULL CHECK (state IN ('pending','dispatched','verified','void')),
    expires_at timestamptz NOT NULL, receipt_ref uuid,
    CHECK ((state = 'verified') = (receipt_ref IS NOT NULL)),
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    UNIQUE (tenant_id, workspace_id, region, provider, id),
    UNIQUE (tenant_id, workspace_id, region, provider, intent_sha),
    UNIQUE (tenant_id, workspace_id, region, envelope_id, fence),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, slot_id) REFERENCES sign_slot
);

CREATE TABLE sign_provider_inbox (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    provider uuid NOT NULL, event_id uuid NOT NULL, op_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, provider, event_id),
    FOREIGN KEY (tenant_id, workspace_id, region, provider, op_id)
        REFERENCES sign_provider_op (tenant_id, workspace_id, region, provider, id)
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
    FOREACH relation_name IN ARRAY ARRAY['sign_provider_op','sign_provider_inbox']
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
GRANT UPDATE (state, receipt_ref) ON sign_provider_op TO maktab_app;

COMMIT;

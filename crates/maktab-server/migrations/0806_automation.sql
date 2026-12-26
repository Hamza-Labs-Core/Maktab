-- Regional automation. All sensitive inputs and bodies are encrypted object references.
BEGIN;

CREATE TABLE sign_template (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    id uuid NOT NULL, owner_id uuid NOT NULL, draft_version bigint NOT NULL CHECK (draft_version > 0), draft_ref uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region)
);

CREATE TABLE sign_template_version (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    template_id uuid NOT NULL, version bigint NOT NULL, manifest_ref uuid NOT NULL, sha bytea NOT NULL CHECK (octet_length(sha)=32),
    PRIMARY KEY (tenant_id, workspace_id, region, template_id, version),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, template_id) REFERENCES sign_template
);

CREATE TABLE sign_powerform (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    template_id uuid NOT NULL, version bigint NOT NULL, expires_at timestamptz NOT NULL, id uuid NOT NULL, slug uuid NOT NULL, policy_ref uuid NOT NULL, remaining integer NOT NULL CHECK (remaining>=0), revoked boolean NOT NULL DEFAULT false, UNIQUE (tenant_id, workspace_id, region, slug),
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, template_id, version) REFERENCES sign_template_version
);

CREATE TABLE sign_form_start (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    form_id uuid NOT NULL, contact_mac bytea NOT NULL, client_mac bytea NOT NULL, envelope_id uuid NOT NULL, started_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, region, form_id, contact_mac),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, form_id) REFERENCES sign_powerform,
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id) REFERENCES sign_envelope
);

CREATE TABLE sign_launch (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    code_sha bytea NOT NULL, envelope_id uuid NOT NULL, slot_id uuid NOT NULL, binding_ref uuid NOT NULL, expires_at timestamptz NOT NULL, used boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, workspace_id, region, code_sha),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, slot_id) REFERENCES sign_slot
);

CREATE TABLE sign_bulk_job (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    template_id uuid NOT NULL, version bigint NOT NULL, expires_at timestamptz NOT NULL, id uuid NOT NULL, owner_id uuid NOT NULL, policy_ref uuid NOT NULL, preview_sha bytea NOT NULL CHECK (octet_length(preview_sha)=32), selection_sha bytea, paused boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, template_id, version) REFERENCES sign_template_version
);

CREATE TABLE sign_bulk_row (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    job_id uuid NOT NULL, row_no integer NOT NULL CHECK (row_no BETWEEN 2 AND 5001),
    state text NOT NULL CHECK (state IN ('valid','invalid','queued','failed','sent')),
    input_ref uuid NOT NULL, envelope_id uuid, attempts integer NOT NULL DEFAULT 0,
    CHECK ((state='sent')=(envelope_id IS NOT NULL)), UNIQUE (tenant_id, workspace_id, region, envelope_id),
    PRIMARY KEY (tenant_id, workspace_id, region, job_id, row_no),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, job_id) REFERENCES sign_bulk_job,
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id) REFERENCES sign_envelope
);

CREATE TABLE sign_subscription (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    id uuid NOT NULL, destination_ref uuid NOT NULL, filters_ref uuid NOT NULL, key_ref uuid NOT NULL, previous_ref uuid, rotated_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region)
);

CREATE TABLE sign_delivery (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    id uuid NOT NULL, subscription_id uuid NOT NULL, event_id uuid NOT NULL, envelope_id uuid NOT NULL, seq bigint NOT NULL,
    body_ref uuid NOT NULL, fence bigint NOT NULL DEFAULT 0, attempts integer NOT NULL DEFAULT 0, due_at timestamptz NOT NULL DEFAULT now(),
    state text NOT NULL CHECK (state IN ('queued','delivered','dead')), UNIQUE (tenant_id, workspace_id, region, subscription_id, event_id), UNIQUE (tenant_id, workspace_id, region, subscription_id, envelope_id, seq),
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, subscription_id) REFERENCES sign_subscription,
    FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, seq) REFERENCES sign_event
);

CREATE TABLE sign_received (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    subscription_id uuid NOT NULL, event_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, subscription_id, event_id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, subscription_id) REFERENCES sign_subscription
);

CREATE TABLE sign_replay (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    id uuid NOT NULL, delivery_id uuid NOT NULL, actor uuid NOT NULL, reason_ref uuid NOT NULL, at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, region, id),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region),
    FOREIGN KEY (tenant_id, workspace_id, region, delivery_id) REFERENCES sign_delivery
);

CREATE TABLE sign_automation_receipt (
    tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL,
    actor uuid NOT NULL, route text NOT NULL, command_key uuid NOT NULL, digest bytea NOT NULL, response_ref uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, region, actor, route, command_key),
    FOREIGN KEY (tenant_id, workspace_id, region) REFERENCES workspaces (tenant_id, workspace_id, home_region)
);

CREATE INDEX sign_bulk_ready ON sign_bulk_row (workspace_id, job_id, row_no) WHERE state='queued';
CREATE INDEX sign_delivery_ready ON sign_delivery (workspace_id, due_at) WHERE state='queued';

DO $$
DECLARE
    relation_name text;
    scope_sql constant text := $scope$
        tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        AND workspace_id = nullif(current_setting('maktab.workspace_id', true), '')::uuid
        AND region = current_setting('maktab.region', true)
    $scope$;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY['sign_template','sign_template_version','sign_powerform','sign_form_start','sign_launch','sign_bulk_job','sign_bulk_row','sign_subscription','sign_delivery','sign_received','sign_replay','sign_automation_receipt']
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
GRANT UPDATE (draft_ref, draft_version) ON sign_template TO maktab_app;
GRANT UPDATE (remaining, revoked) ON sign_powerform TO maktab_app;
GRANT UPDATE (used) ON sign_launch TO maktab_app;
GRANT UPDATE (selection_sha, paused) ON sign_bulk_job TO maktab_app;
GRANT UPDATE (state, envelope_id, attempts) ON sign_bulk_row TO maktab_app;
GRANT UPDATE (attempts, due_at, state, fence) ON sign_delivery TO maktab_app;
GRANT UPDATE (key_ref, previous_ref, rotated_at) ON sign_subscription TO maktab_app;

COMMIT;

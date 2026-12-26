-- S08-04. Field specs are encrypted regional object references.
BEGIN;

CREATE TABLE sign_field (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
 id uuid NOT NULL, slot_id uuid NOT NULL, page_slot uuid NOT NULL,
 version bigint NOT NULL CHECK (version > 0), ordinal int NOT NULL CHECK (ordinal >= 0),
 x int NOT NULL, y int NOT NULL, w int NOT NULL, h int NOT NULL, spec_ref uuid NOT NULL,
 PRIMARY KEY (tenant_id, workspace_id, region, envelope_id, version, id),
 UNIQUE (tenant_id, workspace_id, region, envelope_id, version, ordinal),
 FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, slot_id) REFERENCES sign_slot,
 CHECK (x >= 0 AND y >= 0 AND w > 0 AND h > 0 AND x::bigint+w <= 1000000 AND y::bigint+h <= 1000000)
);
CREATE TABLE sign_grant (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, region text NOT NULL, envelope_id uuid NOT NULL,
 slot_id uuid NOT NULL, digest bytea NOT NULL CHECK (octet_length(digest)=32),
 generation bigint NOT NULL CHECK (generation >= 0), expires_at timestamptz NOT NULL,
 consumed_at timestamptz,
 PRIMARY KEY (tenant_id, workspace_id, region, digest),
 FOREIGN KEY (tenant_id, workspace_id, region, envelope_id, slot_id) REFERENCES sign_slot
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
    FOREACH relation_name IN ARRAY ARRAY['sign_field','sign_grant']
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
GRANT UPDATE (consumed_at) ON sign_grant TO maktab_app;

COMMIT;

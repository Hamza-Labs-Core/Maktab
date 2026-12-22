-- 0301_drive_blob_grants.sql - S03-01 revocable EU/US R2 blob authorization, per-share
-- access grants, issued grant bindings, single-use nonces, two-phase staged uploads, and
-- tamper-evident per-tenant hash-chained audit events.
--
-- Applied independently per regional PostgreSQL plane AFTER `0601_drive.sql` via the
-- explicit `maktab_server::MIGRATIONS` list (never lexical filename order).
-- * Reuses `0601_drive.sql`'s `maktab_drive_app` non-owner service role and `drive_scope()`
--   RLS predicate under the unified `maktab.*` GUC namespace (`maktab.tenant_id`,
--   `maktab.workspace_id`, `maktab.region`).
-- * Carries composite FKs `(tenant_id, workspace_id, doc_id) -> drive_items` and stores
--   workspace-private HMAC `blob_id` / `storage_mac` (never plain SHA-256 or raw handles).
-- * `me-ksa` rows are prevented from binding R2 gateway metadata by CHECK constraint
--   (`region IN ('eu', 'us')`).
-- * Per-share/per-actor `drive_access_grants` rows are locked via `SELECT ... FOR UPDATE`
--   so revoking a share link bumps ONLY that link's generation without locking out the owner.
-- * The authoritative revocation ledger lives OUTSIDE PostgreSQL in an object-locked
--   append-only regional WORM store so restoring an older DB snapshot cannot roll it back.
-- * `drive_audit_events` maintains an independent, fork-proof hash chain per tenant with
--   `UNIQUE (tenant_id, prev_hash)`, `BEFORE INSERT` SHA-256 verification, and `BEFORE
--   UPDATE OR DELETE` immutability enforcement.
-- * `drive_grant_epochs` enforces monotonic epoch increments via trigger, and
--   `maktab_drive_app` cannot DELETE from `drive_blob_nonces` directly (prune-only
--   SECURITY DEFINER function `drive_prune_expired_nonces`).

BEGIN;

DO $$
DECLARE
    v_oid         oid;
    v_super       boolean;
    v_bypass      boolean;
    v_login       boolean;
    v_createrole  boolean;
    v_createdb    boolean;
    v_replication boolean;
    r             text;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = 'maktab_drive_app') THEN
        RAISE EXCEPTION '0301_drive_blob_grants.sql requires 0601_drive.sql (maktab_drive_app missing)';
    END IF;
    FOREACH r IN ARRAY ARRAY['maktab_preauth', 'maktab_drive_gc'] LOOP
        BEGIN
            EXECUTE format(
                'CREATE ROLE %I NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION',
                r
            );
        EXCEPTION WHEN duplicate_object OR unique_violation THEN
            NULL;
        END;

        SELECT oid, rolsuper, rolbypassrls, rolcanlogin, rolcreaterole, rolcreatedb, rolreplication
          INTO v_oid, v_super, v_bypass, v_login, v_createrole, v_createdb, v_replication
          FROM pg_catalog.pg_roles
         WHERE rolname = r;

        IF v_oid IS NULL OR v_super OR v_bypass OR v_login
           OR v_createrole OR v_createdb OR v_replication THEN
            RAISE EXCEPTION 'service role % must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
             WHERE m.member = v_oid
        ) THEN
            RAISE EXCEPTION 'service role % must not belong to other roles', r;
        END IF;

        IF EXISTS (
            SELECT 1
              FROM pg_catalog.pg_auth_members m
              JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
             WHERE m.roleid = v_oid
               AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                        AND mr.rolcreaterole)
        ) THEN
            RAISE EXCEPTION 'service role % must not have any members', r;
        END IF;
    END LOOP;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_preauth, maktab_drive_gc;
GRANT EXECUTE ON FUNCTION drive_scope(uuid, uuid) TO maktab_drive_gc;

CREATE TABLE drive_grant_epochs (
    region            text PRIMARY KEY CHECK (region IN ('eu', 'us')),
    epoch             bigint NOT NULL DEFAULT 1 CHECK (epoch >= 1),
    rollout_mode      text NOT NULL DEFAULT 'deny_first'
                      CHECK (rollout_mode IN ('deny_first', 'canary', 'enabled')),
    issuance_enabled  boolean NOT NULL DEFAULT false,
    updated_at        timestamptz NOT NULL DEFAULT now()
);

-- Monotonic epoch guard: neither maktab_drive_app nor accidental rollbacks may lower the grant epoch.
CREATE FUNCTION drive_enforce_monotonic_epoch()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.epoch < OLD.epoch THEN
        RAISE EXCEPTION 'drive_grant_epochs.epoch is strictly monotonic (old=%, new=%)', OLD.epoch, NEW.epoch;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER drive_grant_epochs_monotonic_trg
    BEFORE UPDATE ON drive_grant_epochs
    FOR EACH ROW
    EXECUTE FUNCTION drive_enforce_monotonic_epoch();

-- Document-level immutable version metadata bound to S06-01 `drive_items` via composite FK
-- and addressed strictly via workspace-private `blob_id` and `storage_mac` (never plain SHA-256).
CREATE TABLE drive_blob_authorizations (
    tenant_id                    uuid NOT NULL,
    workspace_id                 uuid NOT NULL,
    doc_id                       uuid NOT NULL,
    home_region                  text NOT NULL CHECK (home_region IN ('eu', 'us')),
    object_version               text COLLATE "C" NOT NULL,
    blob_id                      bytea NOT NULL CHECK (octet_length(blob_id) = 32),
    storage_mac                  bytea NOT NULL CHECK (octet_length(storage_mac) = 32),
    total_bytes                  bigint NOT NULL CHECK (total_bytes >= 0),
    watermarked_tile_blob_id     bytea CHECK (
                                     watermarked_tile_blob_id IS NULL
                                     OR octet_length(watermarked_tile_blob_id) = 32
                                 ),
    watermarked_tile_storage_mac bytea CHECK (
                                     watermarked_tile_storage_mac IS NULL
                                     OR octet_length(watermarked_tile_storage_mac) = 32
                                 ),
    watermarked_tile_bytes       bigint CHECK (
                                     watermarked_tile_bytes IS NULL
                                     OR watermarked_tile_bytes >= 0
                                 ),
    updated_at                   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id),
    CONSTRAINT drive_blob_auth_item_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES drive_items (tenant_id, workspace_id, item_id)
        ON DELETE CASCADE
);

-- Per-share / per-actor access grant & revocation generation.
-- Revoking a share link locks and revokes ONLY that subject_id without revoking owner access.
CREATE TABLE drive_access_grants (
    tenant_id        uuid NOT NULL,
    workspace_id     uuid NOT NULL,
    doc_id           uuid NOT NULL,
    subject_id       text COLLATE "C" NOT NULL CHECK (octet_length(subject_id) BETWEEN 1 AND 128),
    actor_id         uuid NOT NULL,
    role             text NOT NULL CHECK (role IN ('owner', 'editor', 'commenter', 'viewer')),
    view_only        boolean NOT NULL DEFAULT false,
    generation       bigint NOT NULL DEFAULT 1 CHECK (generation >= 1),
    revoked          boolean NOT NULL DEFAULT false,
    share_expires_at timestamptz,
    updated_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, doc_id, subject_id),
    CONSTRAINT drive_access_grants_doc_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES drive_blob_authorizations (tenant_id, workspace_id, doc_id)
        ON DELETE CASCADE
);

-- Issued grant jti -> RLS scope binding (resolved before tenant/workspace GUCs are bound via
-- the restricted maktab_preauth SECURITY DEFINER lookup function).
CREATE TABLE drive_issued_grants (
    grant_jti          text COLLATE "C" PRIMARY KEY,
    region             text NOT NULL CHECK (region IN ('eu', 'us')),
    tenant_id          uuid NOT NULL,
    workspace_id       uuid NOT NULL,
    doc_id             uuid NOT NULL,
    subject_id         text COLLATE "C" NOT NULL,
    actor_id           uuid NOT NULL,
    upload_id          text COLLATE "C",
    staged_part_index  integer,
    target_version     text COLLATE "C",
    expires_at         timestamptz NOT NULL,
    CONSTRAINT drive_issued_grants_item_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES drive_items (tenant_id, workspace_id, item_id)
        ON DELETE CASCADE
);

CREATE INDEX drive_issued_grants_expires_idx ON drive_issued_grants (expires_at);

-- Single-use consumed nonces (`grant` and `proof`).
-- `maktab_drive_app` has SELECT, INSERT only (NO DELETE); expired rows are pruned exclusively
-- via `drive_prune_expired_nonces(p_now)`.
CREATE TABLE drive_blob_nonces (
    region       text NOT NULL CHECK (region IN ('eu', 'us')),
    nonce_kind   text NOT NULL CHECK (nonce_kind IN ('grant', 'proof')),
    nonce_id     text COLLATE "C" NOT NULL,
    consumed_at  timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    PRIMARY KEY (region, nonce_kind, nonce_id)
);

CREATE INDEX drive_blob_nonces_expires_idx ON drive_blob_nonces (expires_at);

-- Staged upload parts. Committed parts (`committed = true`) are NEVER expired as abandoned.
CREATE TABLE drive_staged_parts (
    tenant_id        uuid NOT NULL,
    workspace_id     uuid NOT NULL,
    upload_id        text COLLATE "C" NOT NULL,
    doc_id           uuid NOT NULL,
    target_version   text COLLATE "C" NOT NULL,
    part_index       integer NOT NULL CHECK (part_index >= 0),
    range_start      bigint NOT NULL CHECK (range_start >= 0 AND range_start % 4194304 = 0),
    range_end        bigint NOT NULL CHECK (range_end >= range_start AND (range_end - range_start + 1) <= 4194304),
    storage_key      text COLLATE "C" NOT NULL UNIQUE,
    expected_sha256  text COLLATE "C" NOT NULL CHECK (octet_length(expected_sha256) = 64),
    size_bytes       bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 4194304),
    uploaded         boolean NOT NULL DEFAULT false,
    committed        boolean NOT NULL DEFAULT false,
    expires_at       timestamptz NOT NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, workspace_id, upload_id, part_index),
    CONSTRAINT drive_staged_parts_item_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES drive_items (tenant_id, workspace_id, item_id)
        ON DELETE CASCADE
);

CREATE INDEX drive_staged_parts_expires_idx
    ON drive_staged_parts (expires_at)
    WHERE committed = false;

-- Two-phase finalize state: created on `POST /internal/blob/authorize` (prepare) and consumed
-- on `POST /internal/blob/commit` ONLY after the Worker confirms R2 published-key write.
CREATE TABLE drive_pending_finalizes (
    decision_id         text COLLATE "C" PRIMARY KEY,
    region              text NOT NULL CHECK (region IN ('eu', 'us')),
    tenant_id           uuid NOT NULL,
    workspace_id        uuid NOT NULL,
    doc_id              uuid NOT NULL,
    subject_id          text COLLATE "C" NOT NULL,
    actor_id            uuid NOT NULL,
    upload_id           text COLLATE "C" NOT NULL,
    target_version      text COLLATE "C" NOT NULL,
    manifest_sha256     text COLLATE "C" NOT NULL CHECK (octet_length(manifest_sha256) = 64),
    blob_id             bytea NOT NULL CHECK (octet_length(blob_id) = 32),
    storage_mac         bytea NOT NULL CHECK (octet_length(storage_mac) = 32),
    published_key       text COLLATE "C" NOT NULL,
    total_bytes         bigint NOT NULL CHECK (total_bytes > 0),
    expected_generation bigint NOT NULL CHECK (expected_generation >= 1),
    expected_epoch      bigint NOT NULL CHECK (expected_epoch >= 1),
    expires_at          timestamptz NOT NULL,
    CONSTRAINT drive_pending_finalizes_item_fk
        FOREIGN KEY (tenant_id, workspace_id, doc_id)
        REFERENCES drive_items (tenant_id, workspace_id, item_id)
        ON DELETE CASCADE
);

CREATE INDEX drive_pending_finalizes_expires_idx ON drive_pending_finalizes (expires_at);

-- Content-derived published R2 object keys tracked across Phase-1 finalize prepare so that
-- if Phase-2 commit fails (or an older version is superseded), a two-stage GC sweep marks
-- unreferenced rows (`pending_delete_at`) and deletes them ONLY after the Worker confirms
-- the R2 DELETE succeeded (`drive_confirm_published_object_deleted`).
CREATE TABLE drive_published_objects (
    tenant_id         uuid NOT NULL,
    workspace_id      uuid NOT NULL,
    storage_mac       bytea NOT NULL CHECK (octet_length(storage_mac) = 32),
    storage_key       text COLLATE "C" NOT NULL,
    created_at        timestamptz NOT NULL DEFAULT now(),
    pending_delete_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, storage_mac),
    CONSTRAINT drive_published_objects_ws_fk
        FOREIGN KEY (tenant_id, workspace_id)
        REFERENCES workspaces (tenant_id, workspace_id)
        ON DELETE CASCADE
);

CREATE INDEX drive_published_objects_created_idx
    ON drive_published_objects (tenant_id, workspace_id, created_at);

CREATE INDEX drive_published_objects_pending_delete_idx
    ON drive_published_objects (tenant_id, workspace_id, pending_delete_at)
    WHERE pending_delete_at IS NOT NULL;

-- Per-tenant immutable hash-chained security audit trail (retained >= 12 months domestically).
-- `UNIQUE (tenant_id, seq)` and `UNIQUE (tenant_id, prev_hash)` make chain forks impossible.
CREATE TABLE drive_audit_events (
    tenant_id    uuid NOT NULL,
    seq          bigint NOT NULL CHECK (seq >= 1),
    occurred_at  bigint NOT NULL,
    region       text NOT NULL CHECK (region IN ('eu', 'us')),
    workspace_id uuid NOT NULL,
    doc_id       uuid NOT NULL,
    actor_id     uuid NOT NULL,
    event_code   text COLLATE "C" NOT NULL,
    generation   bigint NOT NULL,
    epoch        bigint NOT NULL,
    prev_hash    text COLLATE "C" NOT NULL CHECK (octet_length(prev_hash) = 64),
    entry_hash   text COLLATE "C" NOT NULL CHECK (octet_length(entry_hash) = 64),
    PRIMARY KEY (tenant_id, seq),
    CONSTRAINT drive_audit_no_fork UNIQUE (tenant_id, prev_hash)
);

CREATE FUNCTION drive_audit_verify_insert()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_last_seq  bigint;
    v_last_hash text;
    v_payload   text;
    v_expected  text;
BEGIN
    SELECT seq, entry_hash
      INTO v_last_seq, v_last_hash
      FROM public.drive_audit_events
     WHERE tenant_id = NEW.tenant_id
     ORDER BY seq DESC
     LIMIT 1;

    IF v_last_seq IS NULL THEN
        IF NEW.seq <> 1 OR NEW.prev_hash <> repeat('0', 64) THEN
            RAISE EXCEPTION 'invalid genesis audit entry for tenant %', NEW.tenant_id;
        END IF;
    ELSE
        IF NEW.seq <> v_last_seq + 1 OR NEW.prev_hash <> v_last_hash THEN
            RAISE EXCEPTION 'broken audit hash chain for tenant % (expected seq=%, prev=%)',
                NEW.tenant_id, v_last_seq + 1, v_last_hash;
        END IF;
    END IF;

    v_payload := format(
        '%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s',
        NEW.seq,
        NEW.occurred_at,
        NEW.region,
        NEW.tenant_id,
        NEW.workspace_id,
        NEW.doc_id,
        NEW.actor_id,
        NEW.event_code,
        NEW.generation,
        NEW.epoch,
        NEW.prev_hash
    );
    v_expected := encode(sha256(convert_to(v_payload, 'UTF8')), 'hex');
    IF NEW.entry_hash <> v_expected THEN
        RAISE EXCEPTION 'audit entry_hash mismatch for tenant % seq %', NEW.tenant_id, NEW.seq;
    END IF;

    RETURN NEW;
END;
$$;

CREATE FUNCTION drive_audit_immutable()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION 'drive_audit_events is append-only; UPDATE and DELETE are forbidden';
END;
$$;

CREATE TRIGGER drive_audit_verify_insert_trg
    BEFORE INSERT ON drive_audit_events
    FOR EACH ROW
    EXECUTE FUNCTION drive_audit_verify_insert();

CREATE TRIGGER drive_audit_immutable_trg
    BEFORE UPDATE OR DELETE ON drive_audit_events
    FOR EACH ROW
    EXECUTE FUNCTION drive_audit_immutable();

-- Protect immutable identity/timestamp columns and role-bind `pending_delete_at` transitions:
-- - INSERT: `pending_delete_at` MUST be NULL (no caller can pre-mark a row on insert).
-- - UPDATE clearing `pending_delete_at` back to NULL: allowed ONLY for `maktab_drive_admin`
--   (via `drive_admin_clear_pending_delete` after operator confirms R2 HEAD).
-- - UPDATE stamping `pending_delete_at`: allowed ONLY for `maktab_drive_gc` (via the
--   SECURITY DEFINER `drive_sweep_orphaned_published_objects`, never by GUC or app role).
CREATE FUNCTION drive_published_objects_protect_immutable()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.pending_delete_at IS NOT NULL THEN
            RAISE EXCEPTION 'drive_published_objects.pending_delete_at must be NULL on INSERT';
        END IF;
        RETURN NEW;
    END IF;

    IF NEW.tenant_id IS DISTINCT FROM OLD.tenant_id
       OR NEW.workspace_id IS DISTINCT FROM OLD.workspace_id
       OR NEW.storage_mac IS DISTINCT FROM OLD.storage_mac
       OR NEW.storage_key IS DISTINCT FROM OLD.storage_key
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
    THEN
        RAISE EXCEPTION 'drive_published_objects immutable columns cannot be modified';
    END IF;

    IF NEW.pending_delete_at IS NULL THEN
        IF current_user <> 'maktab_drive_admin' THEN
            RAISE EXCEPTION 'clearing drive_published_objects.pending_delete_at requires maktab_drive_admin';
        END IF;
        RETURN NEW;
    END IF;

    IF current_user <> 'maktab_drive_gc' THEN
        RAISE EXCEPTION 'marking drive_published_objects.pending_delete_at requires maktab_drive_gc';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER drive_published_objects_protect_immutable_trg
    BEFORE INSERT OR UPDATE ON drive_published_objects
    FOR EACH ROW
    EXECUTE FUNCTION drive_published_objects_protect_immutable();

-- Forced row-level security on all tenant/workspace tables reusing `drive_scope()` from 0601_drive.sql.
ALTER TABLE drive_blob_authorizations ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_blob_authorizations FORCE ROW LEVEL SECURITY;
ALTER TABLE drive_access_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_access_grants FORCE ROW LEVEL SECURITY;
ALTER TABLE drive_issued_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_issued_grants FORCE ROW LEVEL SECURITY;
ALTER TABLE drive_staged_parts ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_staged_parts FORCE ROW LEVEL SECURITY;
ALTER TABLE drive_pending_finalizes ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_pending_finalizes FORCE ROW LEVEL SECURITY;
ALTER TABLE drive_published_objects ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_published_objects FORCE ROW LEVEL SECURITY;
ALTER TABLE drive_audit_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE drive_audit_events FORCE ROW LEVEL SECURITY;

CREATE POLICY drive_blob_auth_rls ON drive_blob_authorizations TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY drive_access_grants_rls ON drive_access_grants TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY drive_issued_grants_rls ON drive_issued_grants TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY drive_staged_parts_rls ON drive_staged_parts TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY drive_pending_finalizes_rls ON drive_pending_finalizes TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY drive_published_objects_rls ON drive_published_objects TO maktab_drive_app
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

-- Scoped GC policies for `maktab_drive_gc` (NOLOGIN NOBYPASSRLS) under FORCE RLS.
CREATE POLICY drive_blob_auth_gc_sel ON drive_blob_authorizations FOR SELECT TO maktab_drive_gc
    USING (drive_scope(tenant_id, workspace_id));
CREATE POLICY drive_pending_finalizes_gc_sel ON drive_pending_finalizes FOR SELECT TO maktab_drive_gc
    USING (drive_scope(tenant_id, workspace_id));
CREATE POLICY drive_published_objects_gc_rls ON drive_published_objects TO maktab_drive_gc
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

-- Narrow cross-tenant SELECT-only policies for `drive_list_gc_candidate_scopes` (owned by
-- `maktab_drive_gc`): active ONLY when tenant/workspace scope GUCs are unset and
-- `maktab.gc_scope_scan = 'on'`. Never grants UPDATE or DELETE across tenants.
CREATE POLICY drive_blob_auth_gc_scan_sel ON drive_blob_authorizations FOR SELECT TO maktab_drive_gc
    USING (
        nullif(pg_catalog.current_setting('maktab.tenant_id', true), '') IS NULL
        AND nullif(pg_catalog.current_setting('maktab.workspace_id', true), '') IS NULL
        AND pg_catalog.current_setting('maktab.gc_scope_scan', true) = 'on'
    );
CREATE POLICY drive_pending_finalizes_gc_scan_sel ON drive_pending_finalizes FOR SELECT TO maktab_drive_gc
    USING (
        nullif(pg_catalog.current_setting('maktab.tenant_id', true), '') IS NULL
        AND nullif(pg_catalog.current_setting('maktab.workspace_id', true), '') IS NULL
        AND pg_catalog.current_setting('maktab.gc_scope_scan', true) = 'on'
    );
CREATE POLICY drive_published_objects_gc_scan_sel ON drive_published_objects FOR SELECT TO maktab_drive_gc
    USING (
        nullif(pg_catalog.current_setting('maktab.tenant_id', true), '') IS NULL
        AND nullif(pg_catalog.current_setting('maktab.workspace_id', true), '') IS NULL
        AND pg_catalog.current_setting('maktab.gc_scope_scan', true) = 'on'
    );

-- Scoped admin RLS policies for `drive_admin_clear_pending_delete` (`maktab_drive_admin` ONLY).
CREATE POLICY drive_blob_auth_admin_sel ON drive_blob_authorizations FOR SELECT TO maktab_drive_admin
    USING (drive_scope(tenant_id, workspace_id));
CREATE POLICY drive_pending_finalizes_admin_sel ON drive_pending_finalizes FOR SELECT TO maktab_drive_admin
    USING (drive_scope(tenant_id, workspace_id));
CREATE POLICY drive_published_objects_admin_rls ON drive_published_objects TO maktab_drive_admin
    USING (drive_scope(tenant_id, workspace_id))
    WITH CHECK (drive_scope(tenant_id, workspace_id));

CREATE POLICY drive_audit_events_rls ON drive_audit_events TO maktab_drive_app
    USING (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid)
    WITH CHECK (tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid);

-- Pre-auth policies for narrow SECURITY DEFINER lookup/prune functions owned by maktab_preauth.
CREATE POLICY drive_issued_grants_preauth ON drive_issued_grants TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY drive_pending_finalizes_preauth ON drive_pending_finalizes TO maktab_preauth
    USING (true) WITH CHECK (true);

REVOKE ALL ON drive_grant_epochs, drive_blob_authorizations, drive_access_grants,
    drive_issued_grants, drive_blob_nonces, drive_staged_parts, drive_pending_finalizes,
    drive_published_objects, drive_audit_events FROM PUBLIC;

GRANT SELECT, INSERT, UPDATE ON drive_grant_epochs TO maktab_drive_app;
GRANT SELECT, INSERT, UPDATE ON drive_blob_authorizations TO maktab_drive_app;
GRANT SELECT, INSERT, UPDATE ON drive_access_grants TO maktab_drive_app;
GRANT SELECT, INSERT ON drive_issued_grants TO maktab_drive_app;
-- maktab_drive_app may NEVER DELETE nonces directly (prune only via drive_prune_expired_nonces).
GRANT SELECT, INSERT ON drive_blob_nonces TO maktab_drive_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON drive_staged_parts TO maktab_drive_app;
GRANT SELECT, INSERT, DELETE ON drive_pending_finalizes TO maktab_drive_app;
-- `maktab_drive_app` holds NO UPDATE on `pending_delete_at` and NO DELETE on
-- `drive_published_objects`: only `UPDATE (created_at)` (immutable in trigger) to satisfy
-- PostgreSQL `SELECT ... FOR KEY SHARE` locking during finalize. Marking and deleting rows
-- belong strictly to `maktab_drive_gc` via SECURITY DEFINER functions under FORCE RLS.
GRANT SELECT, INSERT ON drive_published_objects TO maktab_drive_app;
GRANT UPDATE (created_at) ON drive_published_objects TO maktab_drive_app;
GRANT SELECT, INSERT ON drive_audit_events TO maktab_drive_app;

GRANT SELECT ON drive_blob_authorizations, drive_pending_finalizes TO maktab_drive_gc;
GRANT SELECT, DELETE ON drive_published_objects TO maktab_drive_gc;
GRANT UPDATE (pending_delete_at) ON drive_published_objects TO maktab_drive_gc;

GRANT SELECT ON drive_blob_authorizations, drive_pending_finalizes TO maktab_drive_admin;
GRANT SELECT ON drive_published_objects TO maktab_drive_admin;
GRANT UPDATE (pending_delete_at) ON drive_published_objects TO maktab_drive_admin;

GRANT SELECT, DELETE ON drive_issued_grants TO maktab_preauth;
GRANT SELECT, DELETE ON drive_pending_finalizes TO maktab_preauth;
GRANT SELECT, DELETE ON drive_blob_nonces TO maktab_preauth;

-- Narrow pre-auth lookup: resolve `grant_jti` -> RLS scope so caller binds `SET LOCAL`.
CREATE FUNCTION drive_lookup_issued_grant(p_region text, p_grant_jti text)
RETURNS SETOF drive_issued_grants
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT *
      FROM public.drive_issued_grants
     WHERE region = p_region
       AND grant_jti = p_grant_jti COLLATE "C";
$$;

-- Narrow pre-auth lookup: resolve `decision_id` -> RLS scope for Phase-2 finalize commit.
CREATE FUNCTION drive_lookup_pending_finalize(p_region text, p_decision_id text)
RETURNS SETOF drive_pending_finalizes
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT *
      FROM public.drive_pending_finalizes
     WHERE region = p_region
       AND decision_id = p_decision_id COLLATE "C";
$$;

-- Prune-only nonce/binding cleanup: clamps caller cutoff with LEAST(p_now, now()) so the
-- app role can NEVER pass a future timestamp to wipe live nonces, grants, or pending finalizes.
CREATE FUNCTION drive_prune_expired_nonces(p_now timestamptz)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_cutoff  timestamptz := LEAST(p_now, pg_catalog.now());
    v_deleted bigint;
BEGIN
    DELETE FROM public.drive_blob_nonces
     WHERE expires_at < v_cutoff;
    GET DIAGNOSTICS v_deleted = ROW_COUNT;

    DELETE FROM public.drive_issued_grants
     WHERE expires_at < v_cutoff;

    DELETE FROM public.drive_pending_finalizes
     WHERE expires_at < v_cutoff;

    RETURN v_deleted;
END;
$$;

-- Narrow scope discovery for regional Worker cron sweeps (owned by `maktab_drive_gc`,
-- executable strictly by `maktab_drive_purge` — NEVER `maktab_drive_app` or `maktab_preauth`):
-- applies the exact same unreferenced `NOT EXISTS` filters as the sweep and orders by
-- `min(o.created_at) ASC` so workspaces with the oldest true orphans are never starved.
CREATE FUNCTION drive_list_gc_candidate_scopes(
    p_older_than timestamptz,
    p_limit      integer DEFAULT 32
)
RETURNS TABLE (tenant_id uuid, workspace_id uuid)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_cutoff timestamptz := LEAST(p_older_than, pg_catalog.now() - interval '905 seconds');
    v_limit  integer     := LEAST(GREATEST(COALESCE(p_limit, 32), 1), 100);
BEGIN
    BEGIN
        PERFORM pg_catalog.set_config('maktab.tenant_id', '', true);
        PERFORM pg_catalog.set_config('maktab.workspace_id', '', true);
        PERFORM pg_catalog.set_config('maktab.gc_scope_scan', 'on', true);
        RETURN QUERY
        SELECT o.tenant_id, o.workspace_id
          FROM public.drive_published_objects o
         WHERE o.created_at < v_cutoff
           AND (o.pending_delete_at IS NULL OR o.pending_delete_at < v_cutoff)
           AND NOT EXISTS (
               SELECT 1
                 FROM public.drive_blob_authorizations a
                WHERE a.tenant_id = o.tenant_id
                  AND a.workspace_id = o.workspace_id
                  AND (a.storage_mac = o.storage_mac
                       OR a.watermarked_tile_storage_mac = o.storage_mac)
           )
           AND NOT EXISTS (
               SELECT 1
                 FROM public.drive_pending_finalizes p
                WHERE p.tenant_id = o.tenant_id
                  AND p.workspace_id = o.workspace_id
                  AND p.storage_mac = o.storage_mac
                  AND p.expires_at >= pg_catalog.now()
           )
         GROUP BY o.tenant_id, o.workspace_id
         ORDER BY min(GREATEST(o.created_at, COALESCE(o.pending_delete_at, '-infinity'::timestamptz))) ASC,
                  o.tenant_id ASC,
                  o.workspace_id ASC
         LIMIT v_limit;
        PERFORM pg_catalog.set_config('maktab.gc_scope_scan', '', true);
    EXCEPTION WHEN OTHERS THEN
        PERFORM pg_catalog.set_config('maktab.gc_scope_scan', '', true);
        RAISE;
    END;
END;
$$;

-- Stage-1 scoped GC sweep for orphaned published R2 keys (e.g. multipart completed before a
-- failed Phase-2 commit, or superseded versions). Runs as `SECURITY DEFINER` owned by
-- `maktab_drive_gc` (NOLOGIN NOBYPASSRLS) under FORCE RLS (`drive_scope`), enforces minimum
-- grace floor `905 seconds`, stamps `pending_delete_at` truncated to whole seconds for exact
-- ticket verification, and splits candidate locking and marking into TWO separate statements
-- so Statement 2 takes a fresh READ COMMITTED snapshot AFTER `FOR UPDATE` row locks are held.
CREATE FUNCTION drive_sweep_orphaned_published_objects(
    p_older_than timestamptz,
    p_limit      integer DEFAULT 100
)
RETURNS TABLE (storage_key text, pending_delete_at_secs bigint)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_cutoff timestamptz := LEAST(p_older_than, pg_catalog.now() - interval '905 seconds');
    v_limit  integer     := LEAST(GREATEST(COALESCE(p_limit, 100), 1), 1000);
    v_stamp  timestamptz := pg_catalog.date_trunc('second', pg_catalog.now());
    v_macs   bytea[];
BEGIN
    PERFORM pg_catalog.set_config('maktab.gc_scope_scan', '', true);
    -- Statement 1: acquire `FOR UPDATE OF o SKIP LOCKED` on candidate rows first.
    SELECT pg_catalog.array_agg(c.storage_mac)
      INTO v_macs
      FROM (
          SELECT o.storage_mac
            FROM public.drive_published_objects o
           WHERE o.created_at < v_cutoff
             AND (o.pending_delete_at IS NULL OR o.pending_delete_at < v_cutoff)
             AND NOT EXISTS (
                 SELECT 1
                   FROM public.drive_blob_authorizations a
                  WHERE a.tenant_id = o.tenant_id
                    AND a.workspace_id = o.workspace_id
                    AND (a.storage_mac = o.storage_mac
                         OR a.watermarked_tile_storage_mac = o.storage_mac)
             )
             AND NOT EXISTS (
                 SELECT 1
                   FROM public.drive_pending_finalizes p
                  WHERE p.tenant_id = o.tenant_id
                    AND p.workspace_id = o.workspace_id
                    AND p.storage_mac = o.storage_mac
                    AND p.expires_at >= pg_catalog.now()
             )
           ORDER BY GREATEST(o.created_at, COALESCE(o.pending_delete_at, '-infinity'::timestamptz)) ASC,
                    o.storage_mac ASC
           LIMIT v_limit
           FOR UPDATE OF o SKIP LOCKED
      ) c;

    IF v_macs IS NULL THEN
        RETURN;
    END IF;

    -- Statement 2: runs with a fresh READ COMMITTED snapshot AFTER the `FOR UPDATE` locks are
    -- held; `current_user = 'maktab_drive_gc'` satisfies the BEFORE INSERT OR UPDATE trigger.
    RETURN QUERY
    UPDATE public.drive_published_objects o
       SET pending_delete_at = v_stamp
     WHERE o.tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid
       AND o.workspace_id = nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::pg_catalog.uuid
       AND o.storage_mac = ANY(v_macs)
       AND (o.pending_delete_at IS NULL OR o.pending_delete_at < v_cutoff)
       AND NOT EXISTS (
           SELECT 1
             FROM public.drive_blob_authorizations a
            WHERE a.tenant_id = o.tenant_id
              AND a.workspace_id = o.workspace_id
              AND (a.storage_mac = o.storage_mac
                   OR a.watermarked_tile_storage_mac = o.storage_mac)
       )
       AND NOT EXISTS (
           SELECT 1
             FROM public.drive_pending_finalizes p
            WHERE p.tenant_id = o.tenant_id
              AND p.workspace_id = o.workspace_id
              AND p.storage_mac = o.storage_mac
              AND p.expires_at >= pg_catalog.now()
       )
    RETURNING o.storage_key, EXTRACT(EPOCH FROM o.pending_delete_at)::bigint;
END;
$$;

-- Stage-2 GC confirmation: deletes a `drive_published_objects` row ONLY AFTER the Worker
-- confirms the R2 DELETE succeeded AND `pending_delete_at` equals the exact ticketed timestamp.
-- Runs as `SECURITY DEFINER` owned by `maktab_drive_gc` under FORCE RLS, split into two statements.
CREATE FUNCTION drive_confirm_published_object_deleted(
    p_storage_key               text,
    p_expected_pending_delete_at timestamptz
)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_mac     bytea;
    v_deleted integer := 0;
BEGIN
    PERFORM pg_catalog.set_config('maktab.gc_scope_scan', '', true);
    SELECT o.storage_mac
      INTO v_mac
      FROM public.drive_published_objects o
     WHERE o.storage_key = p_storage_key COLLATE "C"
       AND o.pending_delete_at = p_expected_pending_delete_at
     FOR UPDATE OF o;

    IF v_mac IS NULL THEN
        RETURN false;
    END IF;

    DELETE FROM public.drive_published_objects o
     WHERE o.tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid
       AND o.workspace_id = nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::pg_catalog.uuid
       AND o.storage_mac = v_mac
       AND o.pending_delete_at = p_expected_pending_delete_at
       AND NOT EXISTS (
           SELECT 1
             FROM public.drive_blob_authorizations a
            WHERE a.tenant_id = o.tenant_id
              AND a.workspace_id = o.workspace_id
              AND (a.storage_mac = o.storage_mac
                   OR a.watermarked_tile_storage_mac = o.storage_mac)
       )
       AND NOT EXISTS (
           SELECT 1
             FROM public.drive_pending_finalizes p
            WHERE p.tenant_id = o.tenant_id
              AND p.workspace_id = o.workspace_id
              AND p.storage_mac = o.storage_mac
              AND p.expires_at >= pg_catalog.now()
       );
    GET DIAGNOSTICS v_deleted = ROW_COUNT;
    RETURN v_deleted > 0;
END;
$$;

-- Admin-only recovery helper (`maktab_drive_admin`): clears `pending_delete_at` on a row ONLY
-- when:
--   1. The operator passes `p_r2_head_verified = true` after confirming R2 HEAD still exists
--      (see `docs/runbooks/r2-blob-gateway-dr-restore.md`),
--   2. No GC deletion ticket can still be live (`pending_delete_at <= now() - interval '307 seconds'`,
--      where 307s = GC_TICKET_TTL_SECS (300) + MAX_GRANT_CLOCK_SKEW_SECS (5) + confirm deadline (2)),
--   3. The row is still referenced by a live authorization or unexpired pending finalize.
CREATE FUNCTION drive_admin_clear_pending_delete(
    p_storage_key      text,
    p_r2_head_verified boolean DEFAULT false
)
RETURNS boolean
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_mac       bytea;
    v_marked_at timestamptz;
    v_updated   integer := 0;
BEGIN
    IF current_user <> 'maktab_drive_admin' THEN
        RAISE EXCEPTION 'drive_admin_clear_pending_delete requires maktab_drive_admin';
    END IF;
    IF p_r2_head_verified IS DISTINCT FROM true THEN
        RAISE EXCEPTION 'operator must HEAD the R2 object first and pass p_r2_head_verified = true';
    END IF;

    SELECT o.storage_mac, o.pending_delete_at
      INTO v_mac, v_marked_at
      FROM public.drive_published_objects o
     WHERE o.storage_key = p_storage_key COLLATE "C"
       AND o.pending_delete_at IS NOT NULL
     FOR UPDATE OF o;

    IF v_mac IS NULL THEN
        RETURN false;
    END IF;

    -- Refuse clearing while a GC ticket issued at `v_marked_at` could still be live.
    IF v_marked_at > pg_catalog.now() - interval '307 seconds' THEN
        RAISE EXCEPTION 'cannot clear pending_delete_at while a GC ticket may still be live (wait >= 307 seconds)';
    END IF;

    UPDATE public.drive_published_objects o
       SET pending_delete_at = NULL
     WHERE o.tenant_id = nullif(pg_catalog.current_setting('maktab.tenant_id', true), '')::pg_catalog.uuid
       AND o.workspace_id = nullif(pg_catalog.current_setting('maktab.workspace_id', true), '')::pg_catalog.uuid
       AND o.storage_mac = v_mac
       AND o.pending_delete_at IS NOT NULL
       AND o.pending_delete_at <= pg_catalog.now() - interval '307 seconds'
       AND (
           EXISTS (
               SELECT 1
                 FROM public.drive_blob_authorizations a
                WHERE a.tenant_id = o.tenant_id
                  AND a.workspace_id = o.workspace_id
                  AND (a.storage_mac = o.storage_mac
                       OR a.watermarked_tile_storage_mac = o.storage_mac)
           )
           OR EXISTS (
               SELECT 1
                 FROM public.drive_pending_finalizes p
                WHERE p.tenant_id = o.tenant_id
                  AND p.workspace_id = o.workspace_id
                  AND p.storage_mac = o.storage_mac
                  AND p.expires_at >= pg_catalog.now()
           )
       );
    GET DIAGNOSTICS v_updated = ROW_COUNT;
    RETURN v_updated > 0;
END;
$$;

REVOKE ALL ON FUNCTION
    drive_enforce_monotonic_epoch(),
    drive_audit_verify_insert(),
    drive_audit_immutable(),
    drive_published_objects_protect_immutable(),
    drive_lookup_issued_grant(text, text),
    drive_lookup_pending_finalize(text, text),
    drive_prune_expired_nonces(timestamptz),
    drive_list_gc_candidate_scopes(timestamptz, integer),
    drive_sweep_orphaned_published_objects(timestamptz, integer),
    drive_confirm_published_object_deleted(text, timestamptz),
    drive_admin_clear_pending_delete(text, boolean)
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION
    drive_lookup_issued_grant(text, text),
    drive_lookup_pending_finalize(text, text),
    drive_prune_expired_nonces(timestamptz)
TO maktab_drive_app;

-- Restrict GC scope discovery, sweep, and confirm exclusively to `maktab_drive_purge`
-- (never exposed to `maktab_drive_app` so user-facing connections have zero cross-tenant oracle).
GRANT EXECUTE ON FUNCTION
    drive_list_gc_candidate_scopes(timestamptz, integer),
    drive_sweep_orphaned_published_objects(timestamptz, integer),
    drive_confirm_published_object_deleted(text, timestamptz)
TO maktab_drive_purge;

GRANT EXECUTE ON FUNCTION
    drive_admin_clear_pending_delete(text, boolean)
TO maktab_drive_admin;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth, maktab_drive_gc TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_preauth, maktab_drive_gc;
    END IF;
END
$$;

ALTER FUNCTION drive_lookup_issued_grant(text, text) OWNER TO maktab_preauth;
ALTER FUNCTION drive_lookup_pending_finalize(text, text) OWNER TO maktab_preauth;
ALTER FUNCTION drive_prune_expired_nonces(timestamptz) OWNER TO maktab_preauth;
ALTER FUNCTION drive_list_gc_candidate_scopes(timestamptz, integer) OWNER TO maktab_drive_gc;
ALTER FUNCTION drive_sweep_orphaned_published_objects(timestamptz, integer) OWNER TO maktab_drive_gc;
ALTER FUNCTION drive_confirm_published_object_deleted(text, timestamptz) OWNER TO maktab_drive_gc;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_preauth, maktab_drive_gc;
        EXECUTE format('REVOKE maktab_preauth, maktab_drive_gc FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END
$$;

COMMIT;

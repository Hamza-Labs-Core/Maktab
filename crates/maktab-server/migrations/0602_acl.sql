-- 0602_acl.sql - S06-02 effective permissions, invitations, share links and the
-- regional share gateway.
--
-- Applied independently on each regional primary after 0601_drive.sql. Nothing here is
-- replicated across regions.
--
-- * Must run as the database owner with CREATEROLE (or a superuser), never a runtime login
--   role: it provisions and verifies the isolated `maktab_drive_locator` service role.
-- * Every table carries composite (tenant_id, workspace_id) keys, ENABLEs and FORCEs
--   row-level security and is scoped by the transaction-local `maktab.tenant_id`,
--   `maktab.workspace_id` and `maktab.region` settings bound with parameterized
--   `pg_catalog.set_config(..., true)` right after `SET LOCAL ROLE`.
-- * Share-link, invite, session and one-time-code secrets are stored only as 32-byte keyed
--   digests. Mailbox addresses are stored as a keyed digest plus an AES-256-GCM box.
-- * `maktab_drive_locator` is NOLOGIN, NOINHERIT-only-reachable, NOBYPASSRLS and owns
--   nothing. Its transactions bind only `maktab.lookup_hex` (never a tenant or workspace
--   scope) and may read only the routing columns of the single row whose digest equals
--   that setting. No other service role is a member of it, and no login may hold it
--   together with another Drive role.
-- * Items removed by the purge sweeper take their grants, invites, links, challenges and
--   sessions with them (ON DELETE CASCADE).

BEGIN;

DO $$
DECLARE
    r constant text := 'maktab_drive_locator';
    v_oid oid;
    v_super boolean;
    v_bypass boolean;
    v_login boolean;
    v_createrole boolean;
    v_createdb boolean;
    v_replication boolean;
BEGIN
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
        RAISE EXCEPTION 'drive service role % must be NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION', r;
    END IF;

    IF EXISTS (
        SELECT 1
          FROM pg_catalog.pg_auth_members m
         WHERE m.member = v_oid
    ) THEN
        RAISE EXCEPTION 'drive service role % must not belong to other roles', r;
    END IF;

    IF EXISTS (
        SELECT 1
          FROM pg_catalog.pg_auth_members m
          JOIN pg_catalog.pg_roles mr ON mr.oid = m.member
         WHERE m.roleid = v_oid
           AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option
                    AND mr.rolcreaterole)
           AND (mr.rolsuper OR mr.rolbypassrls OR mr.rolinherit OR m.inherit_option
                OR NOT mr.rolcanlogin)
    ) THEN
        RAISE EXCEPTION 'drive service role % has unexpected privileged, inheriting or service-role member', r;
    END IF;

    IF EXISTS (
        SELECT 1
          FROM pg_catalog.pg_auth_members m1
          JOIN pg_catalog.pg_auth_members m2
            ON m2.member = m1.member AND m2.roleid <> m1.roleid
          JOIN pg_catalog.pg_roles mr ON mr.oid = m1.member
         WHERE m1.roleid = v_oid
           AND NOT (m1.admin_option AND NOT m1.inherit_option AND NOT m1.set_option
                    AND mr.rolcreaterole)
    ) THEN
        RAISE EXCEPTION 'drive service role % shares a login member with another role', r;
    END IF;

    IF EXISTS (
        SELECT 1
          FROM pg_catalog.pg_database d
         WHERE d.datname = pg_catalog.current_database()
           AND (
               d.datdba = v_oid
               OR EXISTS (
                   SELECT 1
                     FROM pg_catalog.pg_shdepend sd
                    WHERE sd.refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass
                      AND sd.refobjid = v_oid
                      AND sd.deptype = 'o'
                      AND sd.dbid IN (0::pg_catalog.oid, d.oid)
               )
           )
    ) THEN
        RAISE EXCEPTION 'drive service role % must not own the database or any object in it', r;
    END IF;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_drive_locator;

-- Regional projection of workspace membership. The identity service writes it through
-- `maktab_drive_admin` in the same transaction that bumps `workspaces.acl_epoch`, so a
-- removed, deactivated or expired principal is fenced on the primary at once.
CREATE TABLE workspace_members (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    principal_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('member', 'guest')),
    active boolean NOT NULL DEFAULT true,
    expires_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, principal_id),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces
);

CREATE TABLE workspace_groups (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    group_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, group_id),
    FOREIGN KEY (tenant_id, workspace_id) REFERENCES workspaces
);

CREATE TABLE group_members (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    group_id uuid NOT NULL,
    principal_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, workspace_id, group_id, principal_id),
    FOREIGN KEY (tenant_id, workspace_id, group_id) REFERENCES workspace_groups
        ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, workspace_id, principal_id) REFERENCES workspace_members
        ON DELETE CASCADE
);

CREATE INDEX group_members_by_principal
    ON group_members (tenant_id, workspace_id, principal_id, group_id);

CREATE TABLE acl_entries (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    subject_kind text NOT NULL CHECK (subject_kind IN ('user', 'group', 'workspace')),
    subject_id uuid NOT NULL,
    role smallint NOT NULL CHECK (role BETWEEN 0 AND 3),
    signer boolean NOT NULL DEFAULT false,
    CHECK (role > 0 OR signer),
    PRIMARY KEY (tenant_id, workspace_id, item_id, subject_kind, subject_id),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items ON DELETE CASCADE,
    CHECK (subject_kind <> 'workspace' OR subject_id = workspace_id)
);

CREATE INDEX acl_by_subject
    ON acl_entries (tenant_id, workspace_id, subject_kind, subject_id, item_id);

CREATE TABLE invites (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    invite_id uuid NOT NULL,
    item_id uuid NOT NULL,
    issuer_id uuid NOT NULL,
    email_mac bytea NOT NULL CHECK (octet_length(email_mac) = 32),
    email_cipher bytea NOT NULL,
    token_mac bytea NOT NULL UNIQUE CHECK (octet_length(token_mac) = 32),
    role smallint NOT NULL CHECK (role BETWEEN 0 AND 3),
    signer boolean NOT NULL,
    expires_at timestamptz NOT NULL,
    accepted_by uuid,
    revoked_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, invite_id),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items ON DELETE CASCADE,
    CHECK (role > 0 OR signer),
    CHECK (accepted_by IS NULL OR revoked_at IS NULL)
);

CREATE INDEX invites_by_item ON invites (tenant_id, workspace_id, item_id);

CREATE TABLE share_links (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    link_id uuid NOT NULL,
    item_id uuid NOT NULL,
    token_mac bytea NOT NULL UNIQUE CHECK (octet_length(token_mac) = 32),
    audience text NOT NULL CHECK (audience IN ('restricted', 'workspace', 'anyone')),
    role smallint NOT NULL CHECK (role BETWEEN 1 AND 3),
    tiles_only boolean NOT NULL,
    passcode_phc text,
    otp_required boolean NOT NULL,
    expires_at timestamptz NOT NULL,
    generation bigint NOT NULL DEFAULT 1 CHECK (generation > 0),
    revoked_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, link_id),
    FOREIGN KEY (tenant_id, workspace_id, item_id) REFERENCES drive_items ON DELETE CASCADE,
    CHECK (NOT tiles_only OR role = 1),
    CHECK (audience <> 'anyone' OR role = 1)
);

CREATE INDEX share_links_by_item ON share_links (tenant_id, workspace_id, item_id);

-- A link keeps its identity and item for life, is never un-revoked, and every change to
-- its secret or policy must raise `generation`, which invalidates challenges and sessions.
CREATE FUNCTION guard_share_link() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    IF (NEW.tenant_id, NEW.workspace_id, NEW.link_id, NEW.item_id) IS DISTINCT FROM
       (OLD.tenant_id, OLD.workspace_id, OLD.link_id, OLD.item_id) THEN
        RAISE EXCEPTION 'immutable share link binding';
    END IF;
    IF OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at THEN
        RAISE EXCEPTION 'revoked share link cannot be restored';
    END IF;
    IF NEW.generation < OLD.generation THEN
        RAISE EXCEPTION 'share link generation cannot decrease';
    END IF;
    IF NEW.generation = OLD.generation
       AND (NEW.token_mac, NEW.audience, NEW.role, NEW.tiles_only, NEW.passcode_phc,
            NEW.otp_required, NEW.expires_at, NEW.revoked_at)
           IS DISTINCT FROM
           (OLD.token_mac, OLD.audience, OLD.role, OLD.tiles_only, OLD.passcode_phc,
            OLD.otp_required, OLD.expires_at, OLD.revoked_at) THEN
        RAISE EXCEPTION 'share link change must raise generation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER share_link_generation BEFORE UPDATE ON share_links
    FOR EACH ROW EXECUTE FUNCTION guard_share_link();

CREATE TABLE link_challenges (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    challenge_id uuid NOT NULL,
    link_id uuid NOT NULL,
    generation bigint NOT NULL,
    browser_mac bytea NOT NULL CHECK (octet_length(browser_mac) = 32),
    email_mac bytea NOT NULL CHECK (octet_length(email_mac) = 32),
    code_mac bytea NOT NULL CHECK (octet_length(code_mac) = 32),
    attempts smallint NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 5),
    expires_at timestamptz NOT NULL,
    consumed_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, challenge_id),
    FOREIGN KEY (tenant_id, workspace_id, link_id) REFERENCES share_links ON DELETE CASCADE
);

CREATE INDEX link_challenges_by_link ON link_challenges (tenant_id, workspace_id, link_id);

CREATE TABLE link_sessions (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    session_mac bytea NOT NULL UNIQUE CHECK (octet_length(session_mac) = 32),
    link_id uuid NOT NULL,
    generation bigint NOT NULL,
    actor_id uuid,
    identity_mac bytea,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY (tenant_id, workspace_id, session_mac),
    FOREIGN KEY (tenant_id, workspace_id, link_id) REFERENCES share_links ON DELETE CASCADE
);

CREATE INDEX link_sessions_by_link ON link_sessions (tenant_id, workspace_id, link_id);

-- Migration-only helper, as in 0601_drive.sql: enable and force tenant, workspace and
-- region row-level security for reads and writes.
CREATE FUNCTION drive_rls(rel regclass) RETURNS void LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
BEGIN
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', rel);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', rel);
    EXECUTE format('CREATE POLICY drive_only ON %s USING
        (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))
        WITH CHECK (drive_scope(tenant_id, workspace_id) AND EXISTS
         (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id, w.workspace_id)))', rel);
END;
$$;

SELECT drive_rls('workspace_members'),
       drive_rls('workspace_groups'),
       drive_rls('group_members'),
       drive_rls('acl_entries'),
       drive_rls('invites'),
       drive_rls('share_links'),
       drive_rls('link_challenges'),
       drive_rls('link_sessions');

DROP FUNCTION drive_rls(regclass);

-- The scoped policy never applies to the locator: it is attached to the three scoped
-- Drive roles only, so the locator sees a row solely through its digest policy below.
ALTER POLICY drive_only ON share_links TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON invites TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;
ALTER POLICY drive_only ON link_sessions TO maktab_drive_app, maktab_drive_purge, maktab_drive_admin;

CREATE POLICY find_link ON share_links FOR SELECT TO maktab_drive_locator
    USING (token_mac = pg_catalog.decode(
        nullif(pg_catalog.current_setting('maktab.lookup_hex', true), ''), 'hex'));
CREATE POLICY find_invite ON invites FOR SELECT TO maktab_drive_locator
    USING (token_mac = pg_catalog.decode(
        nullif(pg_catalog.current_setting('maktab.lookup_hex', true), ''), 'hex'));
CREATE POLICY find_session ON link_sessions FOR SELECT TO maktab_drive_locator
    USING (session_mac = pg_catalog.decode(
        nullif(pg_catalog.current_setting('maktab.lookup_hex', true), ''), 'hex'));

-- The application role may add a guest row when an invitation is accepted, never a member.
CREATE POLICY guest_rows_only ON workspace_members AS RESTRICTIVE FOR INSERT TO maktab_drive_app
    WITH CHECK (kind = 'guest');

REVOKE ALL ON FUNCTION guard_share_link() FROM PUBLIC;

REVOKE ALL ON workspace_members, workspace_groups, group_members, acl_entries, invites,
    share_links, link_challenges, link_sessions FROM PUBLIC;

-- Runtime application role.
GRANT SELECT, INSERT ON workspace_members TO maktab_drive_app;
GRANT SELECT ON workspace_groups, group_members TO maktab_drive_app;
GRANT SELECT, INSERT, DELETE ON acl_entries TO maktab_drive_app;
GRANT UPDATE (role, signer) ON acl_entries TO maktab_drive_app;
GRANT SELECT, INSERT ON invites TO maktab_drive_app;
GRANT UPDATE (token_mac, accepted_by, revoked_at) ON invites TO maktab_drive_app;
GRANT SELECT, INSERT ON share_links TO maktab_drive_app;
GRANT UPDATE (token_mac, audience, role, tiles_only, passcode_phc, otp_required, expires_at,
              generation, revoked_at)
    ON share_links TO maktab_drive_app;
GRANT SELECT, INSERT ON link_challenges TO maktab_drive_app;
GRANT UPDATE (attempts, consumed_at) ON link_challenges TO maktab_drive_app;
GRANT SELECT, INSERT ON link_sessions TO maktab_drive_app;
GRANT UPDATE (revoked_at) ON link_sessions TO maktab_drive_app;
-- Ownership transfer replaces the owner atomically under the item lock.
GRANT UPDATE (owner_id) ON drive_items TO maktab_drive_app;

-- Identity projection writer: membership, groups and the epoch fence.
GRANT SELECT, INSERT, DELETE ON workspace_members TO maktab_drive_admin;
GRANT UPDATE (kind, active, expires_at) ON workspace_members TO maktab_drive_admin;
GRANT SELECT, INSERT, DELETE ON workspace_groups, group_members TO maktab_drive_admin;
GRANT UPDATE (acl_epoch) ON workspaces TO maktab_drive_admin;
-- Ownership checks made under the administration role (legal hold) read grants too.
GRANT SELECT ON acl_entries TO maktab_drive_admin;

-- Locator: routing columns of the one row matching `maktab.lookup_hex`, nothing else.
GRANT SELECT (tenant_id, workspace_id, link_id, token_mac) ON share_links TO maktab_drive_locator;
GRANT SELECT (tenant_id, workspace_id, invite_id, token_mac) ON invites TO maktab_drive_locator;
GRANT SELECT (tenant_id, workspace_id, link_id, session_mac) ON link_sessions TO maktab_drive_locator;

COMMIT;

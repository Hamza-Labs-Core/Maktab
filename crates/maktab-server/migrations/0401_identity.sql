-- 0401_identity.sql - S04-01 regional identity, login transactions and web sessions.
--
-- Applied independently in every regional database (me-ksa, eu, us). Nothing here is
-- replicated across regions.
--
-- * Identities are exact, case-sensitive (iss, sub) pairs (COLLATE "C"). Emails are never
--   stored or used for linking.
-- * org_members is authoritative for roles; roles are never inferred from token claims.
-- * Only keyed digests (HMAC-SHA256 under domain-separated regional keys) and AES-256-GCM
--   sealed values are stored. No raw state, nonce, verifier, session handle, CSRF token,
--   upstream sid or OAuth token is ever written.
-- * Tenant-scoped tables ENABLE and FORCE row-level security. The application binds
--   `SET LOCAL maktab.tenant_id = '<uuid>'` inside each transaction, so pooled connections
--   start every transaction without tenant scope. Missing scope matches no rows.
-- * Runtime login roles are LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS, own nothing and are
--   granted only maktab_app WITH INHERIT FALSE, SET TRUE. Each transaction begins with
--   SET LOCAL ROLE maktab_app, then a transaction-local search_path of pg_catalog, public;
--   connections are checked before pooling (maktab_server::db).
-- * Pre-authentication access (before a tenant is known) goes only through the restricted
--   SECURITY DEFINER functions at the end of this file, owned by maktab_preauth, which has
--   narrowly scoped policies instead of BYPASSRLS or table ownership.

BEGIN;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_app') THEN
        CREATE ROLE maktab_app NOLOGIN NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'maktab_preauth') THEN
        CREATE ROLE maktab_preauth NOLOGIN NOBYPASSRLS;
    END IF;
END
$$;

GRANT USAGE ON SCHEMA public TO maktab_app, maktab_preauth;

-- Minimal organization identity binding. S04-03 extends it with protocol, trust set,
-- residency attestation and dual approval. KsaLocalOnly tenants never reach the default
-- global issuer.
CREATE TABLE org_identity_bindings (
    tenant_id     uuid PRIMARY KEY,
    org_handle    text COLLATE "C" NOT NULL UNIQUE
                  CHECK (org_handle ~ '^[a-z0-9-]{1,64}$'),
    region        text NOT NULL CHECK (region IN ('me-ksa', 'eu', 'us', 'ae')),
    environment   text NOT NULL CHECK (environment IN ('production', 'stage', 'qa')),
    identity_mode text NOT NULL
                  CHECK (identity_mode IN ('default_hamza_sso', 'ksa_local_only')),
    binding_ver   bigint NOT NULL DEFAULT 1 CHECK (binding_ver >= 1),
    enabled       boolean NOT NULL DEFAULT false,
    updated_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE identities (
    id         uuid PRIMARY KEY,
    iss        text COLLATE "C" NOT NULL
               CHECK (
                   iss ~ '^https://[^?#@\\[:space:]]+$'
                   AND right(iss, 1) <> '/'
                   AND position('//' in substr(iss, 9)) = 0
               ),
    sub        text COLLATE "C" NOT NULL
               CHECK (octet_length(sub) BETWEEN 1 AND 255),
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT identities_iss_sub_key UNIQUE (iss, sub)
);

CREATE TABLE org_members (
    tenant_id  uuid NOT NULL REFERENCES org_identity_bindings (tenant_id),
    actor_id   uuid NOT NULL REFERENCES identities (id) ON DELETE RESTRICT,
    role       text NOT NULL CHECK (role IN ('owner', 'admin', 'member', 'guest')),
    status     text NOT NULL CHECK (status IN ('active', 'suspended', 'removed')),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, actor_id)
);

CREATE INDEX org_members_actor_idx ON org_members (actor_id);

CREATE TABLE login_tx (
    state_mac    bytea PRIMARY KEY CHECK (octet_length(state_mac) = 32),
    browser_mac  bytea NOT NULL CHECK (octet_length(browser_mac) = 32),
    nonce_hash   bytea NOT NULL CHECK (octet_length(nonce_hash) = 32),
    -- version(1) || nonce(12) || ciphertext || tag(16), AAD = purpose, region, state_mac,
    -- tenant, issuer, return route, binding version and redirect.
    verifier_box bytea NOT NULL CHECK (octet_length(verifier_box) BETWEEN 29 AND 512),
    tenant_id    uuid NOT NULL REFERENCES org_identity_bindings (tenant_id),
    region       text NOT NULL CHECK (region IN ('me-ksa', 'eu', 'us', 'ae')),
    issuer       text COLLATE "C" NOT NULL,
    client_id    text COLLATE "C" NOT NULL,
    redirect_id  smallint NOT NULL,
    binding_ver  bigint NOT NULL CHECK (binding_ver >= 1),
    return_route smallint NOT NULL CHECK (return_route BETWEEN 1 AND 5),
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    used_at      timestamptz,
    CONSTRAINT login_tx_ttl CHECK (expires_at <= created_at + interval '5 minutes'),
    CONSTRAINT login_tx_used_once CHECK (used_at IS NULL OR used_at <= expires_at)
);

CREATE INDEX login_tx_expires_at_idx ON login_tx (expires_at);

CREATE TABLE web_sessions (
    handle_mac     bytea PRIMARY KEY CHECK (octet_length(handle_mac) = 32),
    session_id     uuid NOT NULL UNIQUE,
    tenant_id      uuid NOT NULL,
    actor_id       uuid NOT NULL,
    issuer         text COLLATE "C" NOT NULL,
    sid_mac        bytea NOT NULL CHECK (octet_length(sid_mac) = 32),
    csrf_mac       bytea NOT NULL CHECK (octet_length(csrf_mac) = 32),
    -- 0 unknown, 1 password, 2 email OTP, 3 passkey, 4 MFA.
    assurance      smallint NOT NULL CHECK (assurance BETWEEN 0 AND 4),
    auth_time      timestamptz NOT NULL,
    binding_ver    bigint NOT NULL CHECK (binding_ver >= 1),
    created_at     timestamptz NOT NULL DEFAULT now(),
    idle_until     timestamptz NOT NULL,
    absolute_until timestamptz NOT NULL,
    revoked_at     timestamptz,
    -- Sealed upstream grant for /token/revoke and /token/introspect only.
    upstream_box   bytea CHECK (upstream_box IS NULL OR octet_length(upstream_box) >= 29),
    CONSTRAINT web_sessions_member_fk FOREIGN KEY (tenant_id, actor_id)
        REFERENCES org_members (tenant_id, actor_id) ON DELETE CASCADE,
    CONSTRAINT web_sessions_idle_le_absolute CHECK (idle_until <= absolute_until),
    CONSTRAINT web_sessions_absolute_cap
        CHECK (absolute_until <= created_at + interval '12 hours')
);

-- Targeted upstream logout by (issuer, sid digest).
CREATE INDEX web_sessions_issuer_sid_idx ON web_sessions (issuer, sid_mac);
CREATE INDEX web_sessions_live_member_idx ON web_sessions (tenant_id, actor_id)
    WHERE revoked_at IS NULL;

CREATE TABLE socket_tickets (
    ticket_mac bytea PRIMARY KEY CHECK (octet_length(ticket_mac) = 32),
    handle_mac bytea NOT NULL REFERENCES web_sessions (handle_mac) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

-- Row-level security: tenant scope comes only from the transaction-local setting.
ALTER TABLE org_identity_bindings ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_identity_bindings FORCE ROW LEVEL SECURITY;
ALTER TABLE identities ENABLE ROW LEVEL SECURITY;
ALTER TABLE identities FORCE ROW LEVEL SECURITY;
ALTER TABLE org_members ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_members FORCE ROW LEVEL SECURITY;
ALTER TABLE login_tx ENABLE ROW LEVEL SECURITY;
ALTER TABLE login_tx FORCE ROW LEVEL SECURITY;
ALTER TABLE web_sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE web_sessions FORCE ROW LEVEL SECURITY;
ALTER TABLE socket_tickets ENABLE ROW LEVEL SECURITY;
ALTER TABLE socket_tickets FORCE ROW LEVEL SECURITY;

CREATE POLICY org_identity_bindings_tenant ON org_identity_bindings TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY org_members_tenant ON org_members TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY login_tx_tenant ON login_tx TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY web_sessions_tenant ON web_sessions TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

-- Identities are visible only through membership in the scoped tenant. New identities
-- are provisioned through the membership workflow, never by email matching.
CREATE POLICY identities_tenant_members ON identities TO maktab_app
    USING (EXISTS (
        SELECT 1
          FROM org_members m
         WHERE m.actor_id = identities.id
           AND m.tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
    ))
    WITH CHECK (false);

CREATE POLICY socket_tickets_tenant ON socket_tickets TO maktab_app
    USING (EXISTS (
        SELECT 1
          FROM web_sessions s
         WHERE s.handle_mac = socket_tickets.handle_mac
           AND s.tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
    ))
    WITH CHECK (EXISTS (
        SELECT 1
          FROM web_sessions s
         WHERE s.handle_mac = socket_tickets.handle_mac
           AND s.tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
    ));

-- maktab_preauth owns only the restricted lookup functions below.
CREATE POLICY org_identity_bindings_preauth ON org_identity_bindings TO maktab_preauth
    USING (true);
CREATE POLICY identities_preauth ON identities TO maktab_preauth
    USING (true);
CREATE POLICY login_tx_preauth ON login_tx TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY web_sessions_preauth ON web_sessions TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY socket_tickets_preauth ON socket_tickets TO maktab_preauth
    USING (true);

REVOKE ALL ON org_identity_bindings, identities, org_members, login_tx, web_sessions,
    socket_tickets FROM PUBLIC;
GRANT SELECT ON org_identity_bindings, identities TO maktab_app;
GRANT SELECT ON org_members TO maktab_app;
GRANT SELECT, INSERT, UPDATE ON login_tx TO maktab_app;
GRANT SELECT, INSERT, UPDATE ON web_sessions TO maktab_app;
GRANT SELECT, INSERT, DELETE ON socket_tickets TO maktab_app;
GRANT SELECT ON org_identity_bindings, identities TO maktab_preauth;
GRANT SELECT, UPDATE, DELETE ON login_tx TO maktab_preauth;
GRANT SELECT, UPDATE ON web_sessions TO maktab_preauth;
GRANT SELECT, DELETE ON socket_tickets TO maktab_preauth;

-- Restricted pre-authentication functions.

-- Organization binding by opaque handle, before any identity collection or discovery.
CREATE FUNCTION auth_org_binding(p_org_handle text)
RETURNS SETOF org_identity_bindings
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT *
      FROM public.org_identity_bindings
     WHERE org_handle = p_org_handle COLLATE "C";
$$;

-- Callback lookup by state digest (browser binding is compared by the caller in
-- constant time and again by auth_consume_login_tx).
CREATE FUNCTION auth_find_login_tx(p_state_mac bytea)
RETURNS SETOF login_tx
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT * FROM public.login_tx WHERE state_mac = p_state_mac;
$$;

-- Single conditional update: of any number of racing callbacks at most one row returns.
CREATE FUNCTION auth_consume_login_tx(p_state_mac bytea, p_browser_mac bytea)
RETURNS SETOF login_tx
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.login_tx
       SET used_at = now()
     WHERE state_mac = p_state_mac
       AND browser_mac = p_browser_mac
       AND used_at IS NULL
       AND expires_at > now()
    RETURNING *;
$$;

-- Exact, case-sensitive (iss, sub) mapping. There is deliberately no lookup by email.
CREATE FUNCTION auth_find_identity(p_iss text, p_sub text)
RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT id
      FROM public.identities
     WHERE iss = p_iss COLLATE "C"
       AND sub = p_sub COLLATE "C";
$$;

-- Session lookup by handle digest; the caller then binds maktab.tenant_id.
CREATE FUNCTION auth_find_session(p_handle_mac bytea)
RETURNS SETOF web_sessions
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT * FROM public.web_sessions WHERE handle_mac = p_handle_mac;
$$;

-- Targeted upstream logout across tenants for one (issuer, sid digest).
CREATE FUNCTION auth_revoke_sessions_for_sid(p_issuer text, p_sid_mac bytea)
RETURNS SETOF web_sessions
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.web_sessions
       SET revoked_at = now()
     WHERE issuer = p_issuer COLLATE "C"
       AND sid_mac = p_sid_mac
       AND revoked_at IS NULL
    RETURNING *;
$$;

-- Single-use WebSocket first-frame ticket.
CREATE FUNCTION auth_consume_socket_ticket(p_ticket_mac bytea)
RETURNS bytea
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    DELETE FROM public.socket_tickets
     WHERE ticket_mac = p_ticket_mac
       AND expires_at > now()
    RETURNING handle_mac;
$$;

-- Retention: expired transactions and tickets, and sessions past their absolute lifetime.
CREATE FUNCTION auth_purge_expired()
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    DELETE FROM public.login_tx WHERE expires_at < now() - interval '1 hour';
    DELETE FROM public.socket_tickets WHERE expires_at < now();
    UPDATE public.web_sessions
       SET revoked_at = now()
     WHERE revoked_at IS NULL
       AND absolute_until < now();
$$;

REVOKE ALL ON FUNCTION
    auth_org_binding(text),
    auth_find_login_tx(bytea),
    auth_consume_login_tx(bytea, bytea),
    auth_find_identity(text, text),
    auth_find_session(bytea),
    auth_revoke_sessions_for_sid(text, bytea),
    auth_consume_socket_ticket(bytea),
    auth_purge_expired()
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION
    auth_org_binding(text),
    auth_find_login_tx(bytea),
    auth_consume_login_tx(bytea, bytea),
    auth_find_identity(text, text),
    auth_find_session(bytea),
    auth_revoke_sessions_for_sid(text, bytea),
    auth_consume_socket_ticket(bytea)
TO maktab_app;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_preauth;
    END IF;
END
$$;

ALTER FUNCTION auth_org_binding(text) OWNER TO maktab_preauth;
ALTER FUNCTION auth_find_login_tx(bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_consume_login_tx(bytea, bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_find_identity(text, text) OWNER TO maktab_preauth;
ALTER FUNCTION auth_find_session(bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_revoke_sessions_for_sid(text, bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_consume_socket_ticket(bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_purge_expired() OWNER TO maktab_preauth;

DO $$
DECLARE
    v_owner name := current_user;
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = v_owner) THEN
        -- Re-grant EXECUTE on the owner-run retention function after ownership moves to
        -- maktab_preauth (ALTER FUNCTION ... OWNER TO rewrites owner ACL entries).
        SET LOCAL ROLE maktab_preauth;
        EXECUTE format('GRANT EXECUTE ON FUNCTION auth_purge_expired() TO %I', v_owner);
        RESET ROLE;
        REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', v_owner, v_owner);
    END IF;
END
$$;

COMMIT;

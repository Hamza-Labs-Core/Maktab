-- 0402_devices.sql - S04-02 native devices, transactions, grant families, refresh digests
-- and DPoP replay reservations.
--
-- Applied independently in every regional database after 0401_identity.sql. Nothing here
-- is replicated across regions.
--
-- * Only thumbprints, keyed digests (HMAC-SHA256 under domain-separated regional keys) and
--   AES-256-GCM sealed values are stored. No raw state, nonce, verifier, device code,
--   refresh secret, access token or proof is ever written.
-- * Tenant-scoped tables ENABLE and FORCE row-level security bound to the transaction-local
--   `maktab.tenant_id`. Pre-authentication paths (exchange, refresh, replay) go only through
--   the restricted SECURITY DEFINER functions at the end of this file.
-- * auth_rotate_refresh and auth_revoke_device lock their rows and commit as one
--   transaction, so racing refreshes on any replica yield at most one successor and a
--   removal takes effect before any later request is authorized.
-- * auth_reserve_dpop_jti is a single INSERT .. ON CONFLICT DO NOTHING on a durable,
--   regional table: an unreachable database fails closed in the caller.
-- * Grant families are created only through auth_insert_family, which holds the device
--   row FOR SHARE and requires it to be active for the same key, so a sign-in racing a
--   removal either finishes first (and is revoked by it) or fails. It must not share a
--   transaction with auth_consume_native_tx (which locks native_tx first) unless the
--   device row is locked before that; removal locks device, native_tx, then families.
-- * Runtime login roles are LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS, own nothing and are
--   granted only maktab_app WITH INHERIT FALSE, SET TRUE. Every transaction starts with
--   SET LOCAL ROLE maktab_app and a transaction-local search_path of pg_catalog, public
--   (maktab_server::db), so a pooled connection holds no privileges outside one.

BEGIN;

CREATE TABLE devices (
    tenant_id  uuid NOT NULL,
    actor_id   uuid NOT NULL,
    device_id  uuid NOT NULL,
    -- RFC 7638 SHA-256 thumbprint of the installation's P-256 proof key.
    jkt        bytea NOT NULL CHECK (octet_length(jkt) = 32),
    client     smallint NOT NULL CHECK (client IN (1, 2)),
    status     text NOT NULL CHECK (status IN ('active', 'revoked')),
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz,
    CONSTRAINT devices_pkey PRIMARY KEY (tenant_id, device_id),
    CONSTRAINT devices_member_fk FOREIGN KEY (tenant_id, actor_id)
        REFERENCES org_members (tenant_id, actor_id) ON DELETE CASCADE,
    -- A key enrolls once per tenant; a revoked key never comes back.
    CONSTRAINT devices_tenant_jkt_key UNIQUE (tenant_id, jkt),
    CONSTRAINT devices_revoked_state
        CHECK ((status = 'revoked') = (revoked_at IS NOT NULL))
);

CREATE INDEX devices_member_idx ON devices (tenant_id, actor_id);

CREATE TABLE native_tx (
    id              uuid PRIMARY KEY,
    tenant_id       uuid NOT NULL REFERENCES org_identity_bindings (tenant_id),
    region          text NOT NULL CHECK (region IN ('me-ksa', 'eu', 'us', 'ae')),
    client          smallint NOT NULL CHECK (client IN (1, 2)),
    client_id       text COLLATE "C" NOT NULL,
    issuer          text COLLATE "C" NOT NULL,
    -- 1 loopback v4, 2 loopback v6, 3 regional app link, 4 global app link,
    -- 5 private-use scheme; NULL for the device-code flow.
    redirect_kind   smallint CHECK (redirect_kind BETWEEN 1 AND 5),
    redirect_port   integer CHECK (redirect_port BETWEEN 1 AND 65535),
    challenge       text COLLATE "C" CHECK (challenge ~ '^[A-Za-z0-9_-]{43}$'),
    nonce_hash      bytea CHECK (octet_length(nonce_hash) = 32),
    state_mac       bytea CHECK (octet_length(state_mac) = 32),
    jkt             bytea NOT NULL CHECK (octet_length(jkt) = 32),
    binding_ver     bigint NOT NULL CHECK (binding_ver >= 1),
    -- version(1) || nonce(12) || ciphertext || tag(16); AAD = purpose, region, tx, tenant, jkt.
    device_code_box bytea CHECK (octet_length(device_code_box) BETWEEN 29 AND 1024),
    poll_interval   integer CHECK (poll_interval BETWEEN 1 AND 120),
    next_poll       timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now(),
    expires_at      timestamptz NOT NULL,
    used_at         timestamptz,
    CONSTRAINT native_tx_flow CHECK (
        (redirect_kind IS NOT NULL AND challenge IS NOT NULL AND nonce_hash IS NOT NULL
            AND state_mac IS NOT NULL AND device_code_box IS NULL)
        OR
        (redirect_kind IS NULL AND challenge IS NULL AND nonce_hash IS NULL
            AND state_mac IS NULL AND device_code_box IS NOT NULL
            AND poll_interval IS NOT NULL AND next_poll IS NOT NULL)
    ),
    CONSTRAINT native_tx_loopback_port CHECK (
        (redirect_kind IN (1, 2)) = (redirect_port IS NOT NULL)
    ),
    -- Five minutes for authorization codes; the device code's own lifetime (max 30 min).
    CONSTRAINT native_tx_ttl CHECK (
        expires_at <= created_at + CASE WHEN device_code_box IS NULL
            THEN interval '5 minutes' ELSE interval '30 minutes' END
    ),
    CONSTRAINT native_tx_used_once CHECK (used_at IS NULL OR used_at <= expires_at)
);

CREATE INDEX native_tx_expires_at_idx ON native_tx (expires_at);
CREATE INDEX native_tx_pending_jkt_idx ON native_tx (tenant_id, jkt) WHERE used_at IS NULL;

CREATE TABLE grant_families (
    id             uuid PRIMARY KEY,
    tenant_id      uuid NOT NULL,
    device_id      uuid NOT NULL,
    sid_mac        bytea NOT NULL CHECK (octet_length(sid_mac) = 32),
    jkt            bytea NOT NULL CHECK (octet_length(jkt) = 32),
    policy_ver     bigint NOT NULL CHECK (policy_ver >= 1),
    -- 0 unknown, 1 password, 2 email OTP, 3 passkey, 4 MFA.
    assurance      smallint NOT NULL CHECK (assurance BETWEEN 0 AND 4),
    auth_time      timestamptz NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    absolute_until timestamptz NOT NULL,
    revoked_at     timestamptz,
    -- Sealed upstream refresh token, kept only for best-effort upstream revocation.
    upstream_box   bytea CHECK (upstream_box IS NULL OR octet_length(upstream_box) >= 29),
    CONSTRAINT grant_families_device_fk FOREIGN KEY (tenant_id, device_id)
        REFERENCES devices (tenant_id, device_id) ON DELETE CASCADE,
    CONSTRAINT grant_families_absolute_cap
        CHECK (absolute_until <= created_at + interval '90 days')
);

-- Live families by device, for removal and per-request checks.
CREATE INDEX grant_families_live_device_idx ON grant_families (tenant_id, device_id)
    WHERE revoked_at IS NULL;
CREATE INDEX grant_families_sid_idx ON grant_families (sid_mac);

CREATE TABLE refreshes (
    handle_mac bytea PRIMARY KEY CHECK (octet_length(handle_mac) = 32),
    family_id  uuid NOT NULL REFERENCES grant_families (id) ON DELETE CASCADE,
    generation bigint NOT NULL CHECK (generation >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    spent_at   timestamptz,
    idle_until timestamptz NOT NULL,
    CONSTRAINT refreshes_family_generation_key UNIQUE (family_id, generation),
    CONSTRAINT refreshes_idle_cap CHECK (idle_until <= created_at + interval '30 days')
);

-- Atomic, region-wide `(jkt, jti)` reservation for 150 seconds.
CREATE TABLE dpop_replay (
    jkt        bytea NOT NULL CHECK (octet_length(jkt) = 32),
    jti_hash   bytea NOT NULL CHECK (octet_length(jti_hash) = 32),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (jkt, jti_hash)
);

CREATE INDEX dpop_replay_expires_at_idx ON dpop_replay (expires_at);

ALTER TABLE devices ENABLE ROW LEVEL SECURITY;
ALTER TABLE devices FORCE ROW LEVEL SECURITY;
ALTER TABLE native_tx ENABLE ROW LEVEL SECURITY;
ALTER TABLE native_tx FORCE ROW LEVEL SECURITY;
ALTER TABLE grant_families ENABLE ROW LEVEL SECURITY;
ALTER TABLE grant_families FORCE ROW LEVEL SECURITY;
ALTER TABLE refreshes ENABLE ROW LEVEL SECURITY;
ALTER TABLE refreshes FORCE ROW LEVEL SECURITY;
ALTER TABLE dpop_replay ENABLE ROW LEVEL SECURITY;
ALTER TABLE dpop_replay FORCE ROW LEVEL SECURITY;

CREATE POLICY devices_tenant ON devices TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY native_tx_tenant ON native_tx TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY grant_families_tenant ON grant_families TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);

CREATE POLICY refreshes_tenant ON refreshes TO maktab_app
    USING (EXISTS (
        SELECT 1
          FROM grant_families f
         WHERE f.id = refreshes.family_id
           AND f.tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
    ));

-- The restricted functions below run as maktab_preauth.
CREATE POLICY devices_preauth ON devices TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY native_tx_preauth ON native_tx TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY grant_families_preauth ON grant_families TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY refreshes_preauth ON refreshes TO maktab_preauth
    USING (true) WITH CHECK (true);
CREATE POLICY dpop_replay_preauth ON dpop_replay TO maktab_preauth
    USING (true) WITH CHECK (true);

REVOKE ALL ON devices, native_tx, grant_families, refreshes, dpop_replay FROM PUBLIC;
GRANT SELECT, INSERT ON devices TO maktab_app;
GRANT SELECT, INSERT, UPDATE ON native_tx TO maktab_app;
-- Families and refresh digests are written only by the restricted functions.
GRANT SELECT ON grant_families TO maktab_app;
GRANT SELECT ON refreshes TO maktab_app;
GRANT SELECT, UPDATE ON devices TO maktab_preauth;
GRANT SELECT, UPDATE, DELETE ON native_tx TO maktab_preauth;
GRANT SELECT, INSERT, UPDATE, DELETE ON grant_families TO maktab_preauth;
GRANT SELECT, INSERT, UPDATE, DELETE ON refreshes TO maktab_preauth;
GRANT SELECT, INSERT, DELETE ON dpop_replay TO maktab_preauth;

-- Restricted functions.

-- Exchange / device-code lookup by transaction id (the caller then checks the proof key,
-- state MAC and PKCE challenge in constant time).
CREATE FUNCTION auth_find_native_tx(p_id uuid)
RETURNS SETOF native_tx
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT * FROM public.native_tx WHERE id = p_id;
$$;

-- Single conditional update: one consumer, and only the initiating proof key.
CREATE FUNCTION auth_consume_native_tx(p_id uuid, p_jkt bytea)
RETURNS SETOF native_tx
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.native_tx
       SET used_at = now()
     WHERE id = p_id
       AND jkt = p_jkt
       AND used_at IS NULL
       AND expires_at > now()
    RETURNING *;
$$;

-- Region-wide replay reservation: true only for the first (jkt, jti) within 150 s.
CREATE FUNCTION auth_reserve_dpop_jti(p_jkt bytea, p_jti_hash bytea)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_inserted integer;
BEGIN
    DELETE FROM public.dpop_replay
     WHERE jkt = p_jkt AND jti_hash = p_jti_hash AND expires_at <= now();
    INSERT INTO public.dpop_replay (jkt, jti_hash, expires_at)
    VALUES (p_jkt, p_jti_hash, now() + interval '150 seconds')
    ON CONFLICT (jkt, jti_hash) DO NOTHING;
    GET DIAGNOSTICS v_inserted = ROW_COUNT;
    RETURN v_inserted = 1;
END;
$$;

-- Refresh lookup by digest (read only).
CREATE FUNCTION auth_find_refresh(p_handle_mac bytea)
RETURNS TABLE (handle_mac bytea, family_id uuid, generation bigint, spent_at timestamptz,
               idle_until timestamptz, tenant_id uuid, device_id uuid, jkt bytea,
               policy_ver bigint, absolute_until timestamptz, revoked_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT r.handle_mac, r.family_id, r.generation, r.spent_at, r.idle_until,
           f.tenant_id, f.device_id, f.jkt, f.policy_ver, f.absolute_until, f.revoked_at
      FROM public.refreshes r
      JOIN public.grant_families f ON f.id = r.family_id
     WHERE r.handle_mac = p_handle_mac;
$$;

-- One locked transaction: 'rotated', 'reused' (family revoked) or 'invalid'. A proof key
-- other than the family's never changes anything.
CREATE FUNCTION auth_rotate_refresh(p_handle_mac bytea, p_jkt bytea, p_successor bytea)
RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_family_id uuid;
    v_refresh   public.refreshes%ROWTYPE;
    v_family    public.grant_families%ROWTYPE;
    v_device    public.devices%ROWTYPE;
BEGIN
    -- Unlocked lookup only to find the device. Locks are then taken in the same order
    -- as auth_revoke_device (device, then family, then refresh), so the two never
    -- deadlock.
    SELECT r.family_id INTO v_family_id FROM public.refreshes r
     WHERE r.handle_mac = p_handle_mac;
    IF NOT FOUND THEN
        RETURN 'invalid';
    END IF;
    SELECT d.* INTO v_device
      FROM public.devices d
      JOIN public.grant_families f
        ON f.tenant_id = d.tenant_id AND f.device_id = d.device_id
     WHERE f.id = v_family_id
       FOR SHARE OF d;
    IF NOT FOUND THEN
        RETURN 'invalid';
    END IF;
    SELECT * INTO v_family FROM public.grant_families
     WHERE id = v_family_id FOR UPDATE;
    SELECT * INTO v_refresh FROM public.refreshes
     WHERE handle_mac = p_handle_mac FOR UPDATE;
    IF NOT FOUND OR v_family.jkt <> p_jkt THEN
        RETURN 'invalid';
    END IF;
    IF v_device.status <> 'active' OR v_device.jkt <> p_jkt
       OR v_family.revoked_at IS NOT NULL OR v_family.absolute_until <= now() THEN
        RETURN 'invalid';
    END IF;
    IF v_refresh.spent_at IS NOT NULL THEN
        UPDATE public.grant_families SET revoked_at = now() WHERE id = v_family.id;
        RETURN 'reused';
    END IF;
    IF v_refresh.idle_until <= now() THEN
        RETURN 'invalid';
    END IF;
    UPDATE public.refreshes SET spent_at = now() WHERE handle_mac = p_handle_mac;
    INSERT INTO public.refreshes (handle_mac, family_id, generation, idle_until)
    VALUES (p_successor, v_family.id, v_refresh.generation + 1,
            least(now() + interval '30 days', v_family.absolute_until));
    RETURN 'rotated';
END;
$$;

-- Sign-in: a new family and its first refresh digest, together. The caller must be bound
-- to the same tenant; the device row is held FOR SHARE (removal takes it FOR UPDATE, so
-- the two serialize on it) and must be active for the same key. false changes nothing.
-- Lock order is device, native_tx, families: do not call it after auth_consume_native_tx
-- in one transaction unless the device row was locked first.
CREATE FUNCTION auth_insert_family(
    p_tenant uuid, p_family uuid, p_device uuid, p_sid_mac bytea, p_jkt bytea,
    p_policy_ver bigint, p_assurance smallint, p_auth_time timestamptz,
    p_absolute_until timestamptz, p_upstream_box bytea, p_handle_mac bytea,
    p_idle_until timestamptz)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid THEN
        RETURN false;
    END IF;
    PERFORM 1
       FROM public.devices
      WHERE tenant_id = p_tenant AND device_id = p_device
        AND status = 'active' AND jkt = p_jkt
        FOR SHARE;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    INSERT INTO public.grant_families (id, tenant_id, device_id, sid_mac, jkt, policy_ver,
                                       assurance, auth_time, absolute_until, upstream_box)
    VALUES (p_family, p_tenant, p_device, p_sid_mac, p_jkt, p_policy_ver, p_assurance,
            p_auth_time, p_absolute_until, p_upstream_box);
    INSERT INTO public.refreshes (handle_mac, family_id, generation, idle_until)
    VALUES (p_handle_mac, p_family, 0, p_idle_until);
    RETURN true;
END;
$$;

-- Remote removal: device, every family and pending transactions for its key, together.
-- Callers must be bound to the same tenant (`maktab.tenant_id`); lock order is device,
-- then transactions, then families (see auth_rotate_refresh).
CREATE FUNCTION auth_revoke_device(p_tenant uuid, p_device uuid)
RETURNS SETOF uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_jkt bytea;
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid THEN
        RETURN;
    END IF;
    UPDATE public.devices
       SET status = 'revoked', revoked_at = coalesce(revoked_at, now())
     WHERE tenant_id = p_tenant AND device_id = p_device
    RETURNING jkt INTO v_jkt;
    IF NOT FOUND THEN
        RETURN;
    END IF;
    -- Expired transactions are already dead; marking them used would break
    -- native_tx_used_once.
    UPDATE public.native_tx
       SET used_at = now()
     WHERE tenant_id = p_tenant AND jkt = v_jkt AND used_at IS NULL
       AND expires_at > now();
    RETURN QUERY
        WITH revoked AS (
            UPDATE public.grant_families
               SET revoked_at = coalesce(revoked_at, now())
             WHERE tenant_id = p_tenant AND device_id = p_device
            RETURNING id
        )
        SELECT revoked.id FROM revoked;
END;
$$;

-- Upstream back-channel logout for (issuer, sid): every live native family of that
-- upstream session. Families only, so no lock-order interaction with removal.
CREATE FUNCTION auth_revoke_families_for_sid(p_sid_mac bytea)
RETURNS SETOF uuid
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.grant_families
       SET revoked_at = now()
     WHERE sid_mac = p_sid_mac AND revoked_at IS NULL
    RETURNING id;
$$;

-- Device-code pacing: claim the poll slot before contacting the issuer. Only one
-- replica wins a slot; the slot is held for one interval until auth_set_device_poll.
CREATE FUNCTION auth_claim_device_poll(p_id uuid, p_jkt bytea)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_claimed integer;
BEGIN
    UPDATE public.native_tx
       SET next_poll = now() + make_interval(secs => poll_interval)
     WHERE id = p_id
       AND jkt = p_jkt
       AND device_code_box IS NOT NULL
       AND used_at IS NULL
       AND expires_at > now()
       AND next_poll <= now();
    GET DIAGNOSTICS v_claimed = ROW_COUNT;
    RETURN v_claimed = 1;
END;
$$;

CREATE FUNCTION auth_set_device_poll(p_id uuid, p_interval integer, p_next timestamptz)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    UPDATE public.native_tx
       SET poll_interval = p_interval, next_poll = p_next
     WHERE id = p_id AND device_code_box IS NOT NULL AND used_at IS NULL;
$$;

-- Retention: expired transactions and replay rows; families (and, by cascade, their
-- refresh digests) once expired or revoked for longer than the family maximum.
CREATE FUNCTION auth_purge_native_expired()
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    DELETE FROM public.native_tx WHERE expires_at < now() - interval '1 hour';
    DELETE FROM public.dpop_replay WHERE expires_at < now();
    DELETE FROM public.grant_families
     WHERE absolute_until < now() - interval '1 day'
        OR revoked_at < now() - interval '90 days';
$$;

REVOKE ALL ON FUNCTION
    auth_find_native_tx(uuid),
    auth_consume_native_tx(uuid, bytea),
    auth_reserve_dpop_jti(bytea, bytea),
    auth_find_refresh(bytea),
    auth_rotate_refresh(bytea, bytea, bytea),
    auth_insert_family(uuid, uuid, uuid, bytea, bytea, bigint, smallint,
        timestamptz, timestamptz, bytea, bytea, timestamptz),
    auth_revoke_device(uuid, uuid),
    auth_revoke_families_for_sid(bytea),
    auth_claim_device_poll(uuid, bytea),
    auth_set_device_poll(uuid, integer, timestamptz),
    auth_purge_native_expired()
FROM PUBLIC;

GRANT EXECUTE ON FUNCTION
    auth_find_native_tx(uuid),
    auth_consume_native_tx(uuid, bytea),
    auth_reserve_dpop_jti(bytea, bytea),
    auth_find_refresh(bytea),
    auth_rotate_refresh(bytea, bytea, bytea),
    auth_insert_family(uuid, uuid, uuid, bytea, bytea, bigint, smallint,
        timestamptz, timestamptz, bytea, bytea, timestamptz),
    auth_revoke_device(uuid, uuid),
    auth_revoke_families_for_sid(bytea),
    auth_claim_device_poll(uuid, bytea),
    auth_set_device_poll(uuid, integer, timestamptz)
TO maktab_app;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_preauth;
    END IF;
END
$$;

ALTER FUNCTION auth_find_native_tx(uuid) OWNER TO maktab_preauth;
ALTER FUNCTION auth_consume_native_tx(uuid, bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_reserve_dpop_jti(bytea, bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_find_refresh(bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_rotate_refresh(bytea, bytea, bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_insert_family(uuid, uuid, uuid, bytea, bytea, bigint, smallint,
    timestamptz, timestamptz, bytea, bytea, timestamptz) OWNER TO maktab_preauth;
ALTER FUNCTION auth_revoke_device(uuid, uuid) OWNER TO maktab_preauth;
ALTER FUNCTION auth_revoke_families_for_sid(bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_claim_device_poll(uuid, bytea) OWNER TO maktab_preauth;
ALTER FUNCTION auth_set_device_poll(uuid, integer, timestamptz) OWNER TO maktab_preauth;
ALTER FUNCTION auth_purge_native_expired() OWNER TO maktab_preauth;

DO $$
DECLARE
    v_owner name := current_user;
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = v_owner) THEN
        -- Re-grant EXECUTE on the owner-run retention function after ownership moves to
        -- maktab_preauth (ALTER FUNCTION ... OWNER TO rewrites owner ACL entries).
        SET LOCAL ROLE maktab_preauth;
        EXECUTE format('GRANT EXECUTE ON FUNCTION auth_purge_native_expired() TO %I', v_owner);
        RESET ROLE;
        REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', v_owner, v_owner);
    END IF;
END
$$;

COMMIT;

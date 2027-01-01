-- 0913_signout_receipts.sql - ordinary sign-outs get receipts of their own.
--
-- A sign-out goes ahead when the external ledger is unavailable, so its entry ID may
-- have no ledger entry. `auth_ledger_applied` held those IDs next to the ones of
-- memberships, bindings and devices, where an ID without an entry means lost history.
-- From here on it takes lasting changes only.
--
-- * Nothing is moved, copied or removed. An older row does not say what it was for, so
--   it keeps blocking the checks that need an entry for every ID.
-- * Signatures, owners and grants stay as they are. Servers that are running record
--   their sign-outs here without a change.
-- * No runtime activation. 0911's checks stay private and as strict as they were.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- The kind is part of the key. Reusing an ID for another kind must neither refuse that
-- sign-out nor stand in for its receipt.
CREATE TABLE public.auth_signout_applied (
    entry_id   uuid NOT NULL,
    entry_kind text NOT NULL CHECK (
        entry_kind IN ('session', 'sessions_for_sid', 'family', 'families_for_sid')),
    applied_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (entry_id, entry_kind)
);
ALTER TABLE public.auth_signout_applied ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.auth_signout_applied FORCE ROW LEVEL SECURITY;
CREATE POLICY auth_signout_applied_read ON public.auth_signout_applied
    FOR SELECT TO maktab_preauth USING (true);
CREATE POLICY auth_signout_applied_append ON public.auth_signout_applied
    FOR INSERT TO maktab_preauth WITH CHECK (true);
REVOKE ALL ON public.auth_signout_applied FROM PUBLIC;
GRANT SELECT, INSERT ON public.auth_signout_applied TO maktab_preauth;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_preauth TO %I WITH INHERIT FALSE, SET TRUE', current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_preauth;
SET LOCAL ROLE maktab_preauth;

-- Called only by the sign-out functions below, each with its own fixed kind.
CREATE FUNCTION public.auth_record_signout(p_entry uuid, p_kind text)
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_entry IS NULL THEN
        RAISE EXCEPTION 'an identity revocation needs its ledger entry' USING ERRCODE = 'MK409';
    END IF;
    INSERT INTO public.auth_signout_applied (entry_id, entry_kind) VALUES (p_entry, p_kind)
    ON CONFLICT (entry_id, entry_kind) DO NOTHING;
END;
$$;
REVOKE ALL ON FUNCTION public.auth_record_signout(uuid, text) FROM PUBLIC;

-- Which of these sign-outs, each an ID with its kind, this database has made. Only the
-- restore role asks, as it does for lasting changes with `auth_ledger_applied_ids`.
CREATE FUNCTION public.auth_signout_applied_ids(p_entries uuid[], p_kinds text[])
RETURNS TABLE (entry_id uuid, entry_kind text)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT s.entry_id, s.entry_kind
      FROM public.auth_signout_applied s
     WHERE (s.entry_id, s.entry_kind) IN (
        SELECT e.id, e.kind FROM unnest(p_entries, p_kinds) AS e(id, kind));
$$;
REVOKE ALL ON FUNCTION public.auth_signout_applied_ids(uuid[], text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.auth_signout_applied_ids(uuid[], text[])
    TO maktab_identity_restore;

-- The sign-outs of 0609 again. Only where the receipt goes has changed.

CREATE OR REPLACE FUNCTION public.auth_revoke_session(p_handle_mac bytea, p_entry uuid)
RETURNS SETOF web_sessions
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM public.auth_record_signout(p_entry, 'session');
    RETURN QUERY
        UPDATE public.web_sessions
           SET revoked_at = now()
         WHERE handle_mac = p_handle_mac
           AND revoked_at IS NULL
           AND tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid
        RETURNING *;
END;
$$;

CREATE OR REPLACE FUNCTION public.auth_revoke_sessions_for_sid(p_issuer text, p_sid_mac bytea, p_entry uuid)
RETURNS SETOF web_sessions
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM public.auth_record_signout(p_entry, 'sessions_for_sid');
    RETURN QUERY
        UPDATE public.web_sessions
           SET revoked_at = now()
         WHERE issuer = p_issuer COLLATE "C"
           AND sid_mac = p_sid_mac
           AND revoked_at IS NULL
        RETURNING *;
END;
$$;

CREATE OR REPLACE FUNCTION public.auth_revoke_family(p_tenant uuid, p_family uuid, p_entry uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF p_tenant IS DISTINCT FROM
       nullif(current_setting('maktab.tenant_id', true), '')::uuid THEN
        RETURN false;
    END IF;
    PERFORM public.auth_record_signout(p_entry, 'family');
    UPDATE public.grant_families
       SET revoked_at = now()
     WHERE tenant_id = p_tenant AND id = p_family AND revoked_at IS NULL;
    RETURN FOUND;
END;
$$;

CREATE OR REPLACE FUNCTION public.auth_revoke_families_for_sid(p_sid_mac bytea, p_entry uuid)
RETURNS SETOF uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM public.auth_record_signout(p_entry, 'families_for_sid');
    RETURN QUERY
        UPDATE public.grant_families
           SET revoked_at = now()
         WHERE sid_mac = p_sid_mac AND revoked_at IS NULL
        RETURNING id;
END;
$$;

CREATE OR REPLACE FUNCTION public.auth_rotate_refresh(
    p_handle_mac bytea, p_jkt bytea, p_successor bytea, p_entry uuid)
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
    IF public.auth_restore_pending() THEN
        RETURN 'invalid';
    END IF;
    -- Lock order as in 0402: device, then family, then refresh.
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
        PERFORM public.auth_record_signout(p_entry, 'family');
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

RESET ROLE;
REVOKE CREATE ON SCHEMA public FROM maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_preauth FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END $$;
COMMIT;

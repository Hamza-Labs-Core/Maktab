-- 0904_live_history.sql - the history of a regional live document, grants that come from a
-- link next to those given to somebody by name, and an organization's own sign-in.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- Names of versions, unread mentions and cells to look at, sealed like the comments. The
-- versions themselves are the revisions of the log.
ALTER TABLE live_documents ADD COLUMN history bytea;
GRANT UPDATE (history) ON live_documents TO maktab_drive_app;

-- What somebody may do now: the highest of what was given to them by name (`direct`) and
-- what each link they came with (`joined`, `links`) still gives. `p_role` is their row in
-- acl_entries and bounds all of it, so a grant that a restore took back stays taken back.
-- Before there was `direct`, the row and `expires` were the whole grant.
CREATE FUNCTION public.live_rank(p_policy jsonb, p_actor uuid, p_role integer)
RETURNS integer
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT max(least(p_role, g.rank))
      FROM (
        SELECT (p_policy->'direct'->p_actor::text->>'rank')::integer AS rank,
               (p_policy->'direct'->p_actor::text->>'expires')::bigint AS expires
        UNION ALL
        SELECT (p_policy->'links'->j.link->>'rank')::integer,
               (p_policy->'links'->j.link->>'expires')::bigint
          FROM jsonb_array_elements_text(
                   coalesce(p_policy->'joined'->p_actor::text, '[]')) AS j(link)
        UNION ALL
        SELECT p_role, (p_policy->'expires'->>p_actor::text)::bigint
         WHERE p_policy->'direct'->p_actor::text IS NULL
           AND p_policy->'joined'->p_actor::text IS NULL
      ) g
     WHERE p_role IS NOT NULL AND g.rank IS NOT NULL
       AND g.expires > extract(epoch FROM clock_timestamp()) * 1000
$$;
REVOKE ALL ON FUNCTION live_rank(jsonb, uuid, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION live_rank(jsonb, uuid, integer)
    TO maktab_drive_app, maktab_collab_definer;

-- How the people of a tenant sign in when they have a provider of their own. The client
-- secret is a setting of the deployment and never stored here.
CREATE TABLE public.organization_logins (
    tenant_id  uuid PRIMARY KEY REFERENCES org_identity_bindings (tenant_id),
    issuer     text COLLATE "C" NOT NULL
               CHECK (octet_length(issuer) <= 255
                      AND issuer ~ '^https://[^/?#@\\[:space:]]+(/[^?#@\\[:space:]]*)?$'
                      AND right(issuer, 1) <> '/'
                      AND position('//' in substr(issuer, 9)) = 0),
    client_id  text COLLATE "C" NOT NULL CHECK (client_id ~ '^[!-~]{1,128}$'),
    domains    jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(domains) = 'array'),
    enabled    boolean NOT NULL,
    -- The version of the binding that this was saved with. When the identity ledger has a newer
    -- one, a restore brought these settings back, and they count for nothing until saved again.
    binding_ver bigint NOT NULL DEFAULT 0 CHECK (binding_ver >= 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE organization_logins ENABLE ROW LEVEL SECURITY;
ALTER TABLE organization_logins FORCE ROW LEVEL SECURITY;
REVOKE ALL ON organization_logins FROM PUBLIC;
CREATE POLICY organization_logins_tenant ON organization_logins FOR SELECT TO maktab_app
    USING (tenant_id = nullif(current_setting('maktab.tenant_id', true), '')::uuid);
CREATE POLICY organization_logins_preauth ON organization_logins TO maktab_preauth
    USING (true) WITH CHECK (true);
GRANT SELECT ON organization_logins TO maktab_app;
GRANT SELECT, INSERT, UPDATE ON organization_logins TO maktab_preauth;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_collab_definer, maktab_preauth, maktab_audit_definer TO %I WITH INHERIT FALSE, SET TRUE',
                       current_user);
    END IF;
END $$;
GRANT CREATE ON SCHEMA public TO maktab_collab_definer, maktab_preauth;

-- For the function below. The role that calls it still cannot write a record of its own.
SET LOCAL ROLE maktab_audit_definer;
GRANT EXECUTE ON FUNCTION audit_append(uuid, uuid, text, uuid, text, integer, uuid)
    TO maktab_preauth;
RESET ROLE;

SET LOCAL ROLE maktab_preauth;
-- The only way to change a sign-in, for the tenant that the transaction is bound to. The
-- caller has checked who asks. Nothing changes unless the settings still are `p_was`. With
-- another issuer or another switch the binding is a new one, and with it end the sessions and
-- the sign-ins under way that began with the old one. That takes `p_entry`, the id of an entry
-- of the identity ledger, which the caller appends before the commit (see 0609).
-- What is saved is recorded in the audit log here, as a change that `p_actor` made: there is
-- never one without the other. That takes the region of the transaction, and `p_entry` for
-- every change, for it is the number of the record as well.
-- Returns NULL when nothing was saved, 0 when the binding stays, and else its new version.
CREATE FUNCTION public.organization_login_set(
    p_issuer text, p_client_id text, p_domains jsonb, p_enabled boolean, p_was jsonb,
    p_entry uuid, p_actor uuid)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid := nullif(current_setting('maktab.tenant_id', true), '')::uuid;
    v_old public.organization_logins%ROWTYPE;
    v_was jsonb;
    v_ver bigint;
    v_moves boolean;
BEGIN
    SELECT b.binding_ver INTO v_ver
      FROM public.org_identity_bindings b WHERE b.tenant_id = v_tenant FOR UPDATE;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    SELECT * INTO v_old FROM public.organization_logins o WHERE o.tenant_id = v_tenant;
    IF FOUND THEN
        v_was := jsonb_build_array(v_old.issuer, v_old.client_id, v_old.domains, v_old.enabled);
    END IF;
    IF v_was IS DISTINCT FROM p_was THEN
        RETURN NULL;
    END IF;
    v_moves := p_enabled IS DISTINCT FROM coalesce(v_old.enabled, false)
        OR (p_enabled AND p_issuer IS DISTINCT FROM v_old.issuer);
    IF v_moves THEN
        PERFORM public.auth_record_applied(p_entry);
        UPDATE public.org_identity_bindings AS b
           SET binding_ver = b.binding_ver + 1, updated_at = now()
         WHERE b.tenant_id = v_tenant
        RETURNING b.binding_ver INTO v_ver;
    END IF;
    INSERT INTO public.organization_logins AS o
           (tenant_id, issuer, client_id, domains, enabled, binding_ver)
    VALUES (v_tenant, p_issuer, p_client_id, p_domains, p_enabled, v_ver)
    ON CONFLICT (tenant_id) DO UPDATE
       SET issuer = excluded.issuer, client_id = excluded.client_id,
           domains = excluded.domains, enabled = excluded.enabled,
           binding_ver = excluded.binding_ver, updated_at = now();
    -- The last statement, for the end of the chain is held until the commit.
    PERFORM public.audit_append(v_tenant, p_actor, 'binding',
        '00000000-0000-0000-0000-000000000000', 'success', 1, p_entry);
    RETURN CASE WHEN v_moves THEN v_ver ELSE 0 END;
END $$;
REVOKE ALL ON FUNCTION organization_login_set(text, text, jsonb, boolean, jsonb, uuid, uuid)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION organization_login_set(text, text, jsonb, boolean, jsonb, uuid, uuid)
    TO maktab_app;
RESET ROLE;

SET LOCAL ROLE maktab_collab_definer;
-- As in 0903, with the rank of the moment instead of the row alone.
CREATE OR REPLACE FUNCTION public.live_edit_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM live_documents WHERE (tenant_id,workspace_id,doc_id)=
           (NEW.tenant_id,NEW.workspace_id,NEW.doc_id)) THEN
        IF NOT EXISTS (
            SELECT FROM live_documents d JOIN drive_items i
              ON (i.tenant_id,i.workspace_id,i.item_id)=(d.tenant_id,d.workspace_id,d.doc_id)
            WHERE (d.tenant_id,d.workspace_id,d.doc_id)=(NEW.tenant_id,NEW.workspace_id,NEW.doc_id)
              AND (SELECT enabled FROM sharing_settings)
              AND i.trashed_at IS NULL AND i.boundary='restricted' AND i.encryption_mode='standard'
              AND (i.owner_id=NEW.actor_id OR EXISTS (
                SELECT FROM acl_entries a WHERE (a.tenant_id,a.workspace_id,a.item_id)=
                    (d.tenant_id,d.workspace_id,d.doc_id) AND a.subject_kind='user'
                  AND a.subject_id=NEW.actor_id AND live_rank(d.policy,NEW.actor_id,a.role::integer)=3))
        ) OR EXISTS (SELECT FROM collab_changes c WHERE
            (c.tenant_id,c.workspace_id,c.doc_id,c.peer_id)=(NEW.tenant_id,NEW.workspace_id,NEW.doc_id,NEW.peer_id)
            AND c.actor_id<>NEW.actor_id) THEN
            RAISE EXCEPTION 'live permission changed' USING ERRCODE='MK401';
        END IF;
    END IF;
    RETURN NEW;
END $$;
RESET ROLE;

REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer, maktab_preauth;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('REVOKE maktab_collab_definer, maktab_preauth, maktab_audit_definer FROM %I GRANTED BY %I',
                       current_user, current_user);
    END IF;
END $$;
COMMIT;

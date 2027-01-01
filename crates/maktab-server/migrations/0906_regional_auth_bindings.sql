-- 0906_regional_auth_bindings.sql - which Hamza account belongs to which regional actor.
--
-- Applied independently in every regional database. Nothing here is replicated.
--
-- * Schema only. The table starts empty, nothing is copied from `identities`, no runtime
--   role can read or write it, and no code uses it yet.
-- * `identities.id` stays the actor. A binding says which account at one issuer and client
--   is that actor. It gives no access: that still comes from `org_members`, per tenant, and
--   one actor may be a member of several.
-- * `auth_user_id` is the account's row ID at Hamza, the one account events name.
--   `oidc_sub` is the separate OIDC subject. Both are opaque, compared byte for byte, and
--   never an email address.
-- * The foreign key covers the actor and its exact issuer and subject together, so a
--   binding cannot pair an actor with the subject of another. While a binding exists, its
--   identity can be neither deleted nor given another id, issuer or subject.
-- * The new key on `identities` locks that table while its index is built.
--
-- What enrollment has to add before it may write here is in the server README.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- `id` alone is unique already. A foreign key needs a key over exactly its columns.
ALTER TABLE public.identities
    ADD CONSTRAINT identities_id_iss_sub_key UNIQUE (id, iss, sub);

CREATE TABLE public.regional_auth_bindings (
    issuer       text COLLATE "C" NOT NULL
                 CONSTRAINT regional_auth_bindings_issuer_check
                 CHECK (octet_length(issuer) <= 255),
    client_id    text COLLATE "C" NOT NULL
                 CONSTRAINT regional_auth_bindings_client_id_check
                 CHECK (client_id ~ '^[!-~]{1,128}$'),
    -- 1 to 255 visible ASCII characters without `@`.
    auth_user_id text COLLATE "C" NOT NULL
                 CONSTRAINT regional_auth_bindings_auth_user_id_check
                 CHECK (auth_user_id ~ '^[!-?A-~]{1,255}$'),
    actor_id     uuid NOT NULL,
    oidc_sub     text COLLATE "C" NOT NULL
                 CONSTRAINT regional_auth_bindings_oidc_sub_check
                 CHECK (oidc_sub ~ '^[!-?A-~]{1,255}$'),
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT regional_auth_bindings_distinct_ids CHECK (auth_user_id <> oidc_sub),
    CONSTRAINT regional_auth_bindings_pkey PRIMARY KEY (issuer, client_id, auth_user_id),
    CONSTRAINT regional_auth_bindings_actor_key UNIQUE (issuer, client_id, actor_id),
    CONSTRAINT regional_auth_bindings_sub_key UNIQUE (issuer, client_id, oidc_sub),
    CONSTRAINT regional_auth_bindings_identity_fk FOREIGN KEY (actor_id, issuer, oidc_sub)
        REFERENCES public.identities (id, iss, sub) ON UPDATE RESTRICT ON DELETE RESTRICT
);

-- Forced, and without a policy: no row is visible except to a role that bypasses RLS.
ALTER TABLE public.regional_auth_bindings ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.regional_auth_bindings FORCE ROW LEVEL SECURITY;
REVOKE ALL ON public.regional_auth_bindings FROM PUBLIC;
COMMIT;

-- Separate staging schema for the edge service. The service owner installs
-- this once. No changes to the regional identity or Drive tables.
BEGIN;
SELECT pg_advisory_xact_lock(190104);
CREATE SCHEMA IF NOT EXISTS maktab_live;
REVOKE ALL ON SCHEMA maktab_live FROM PUBLIC;
SET LOCAL search_path = pg_catalog, maktab_live;
CREATE TABLE IF NOT EXISTS maktab_live.settings (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    documents integer NOT NULL DEFAULT 10 CHECK (documents >= 0),
    file_bytes integer NOT NULL DEFAULT 25000000 CHECK (file_bytes >= 0),
    trash_days integer NOT NULL DEFAULT 30 CHECK (trash_days BETWEEN 1 AND 36500)
);
INSERT INTO maktab_live.settings DEFAULT VALUES ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS maktab_live.sessions (
    digest text PRIMARY KEY, subject text NOT NULL, expires timestamptz NOT NULL
);
-- An organization that signs in with its own identity provider. The operator adds the row. Its
-- client secret is a secret of the deployment and never in here. `domains` are the domains of
-- verified addresses that may sign in, `admins` the accounts that may read the audit log.
CREATE TABLE IF NOT EXISTS maktab_live.organizations (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    handle text NOT NULL UNIQUE CHECK (handle ~ '^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$'),
    issuer text NOT NULL CHECK (issuer ~ '^https://[^/?#@]+(/[^?#]*)?$'), client_id text NOT NULL,
    domains jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(domains)='array'),
    admins jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(admins)='array'),
    enabled boolean NOT NULL DEFAULT true
);
ALTER TABLE maktab_live.sessions
    ADD COLUMN IF NOT EXISTS tenant uuid REFERENCES maktab_live.organizations(id) ON DELETE CASCADE,
    ADD COLUMN IF NOT EXISTS mfa boolean NOT NULL DEFAULT false;
-- One chain of hashes for each organization. A record is only ever added, and only behind the
-- last one. No name, address, title or text goes in here.
CREATE TABLE IF NOT EXISTS maktab_live.audit_events (
    tenant uuid NOT NULL REFERENCES maktab_live.organizations(id) ON DELETE RESTRICT,
    seq bigint NOT NULL CHECK (seq > 0), prev bytea NOT NULL CHECK (octet_length(prev)=32),
    time_ms bigint NOT NULL, actor uuid NOT NULL, event text NOT NULL, target uuid NOT NULL, outcome text NOT NULL,
    policy integer NOT NULL, op uuid NOT NULL, hash bytea NOT NULL CHECK (octet_length(hash)=32),
    PRIMARY KEY(tenant,seq)
);
CREATE OR REPLACE FUNCTION maktab_live.guard_audit() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,maktab_live AS $$
DECLARE prior bytea := decode(repeat('00',32),'hex');
BEGIN
    IF TG_OP<>'INSERT' THEN RAISE EXCEPTION 'append only' USING ERRCODE='23514'; END IF;
    IF NEW.seq>1 THEN
        SELECT hash INTO prior FROM maktab_live.audit_events WHERE tenant=NEW.tenant AND seq=NEW.seq-1;
    END IF;
    IF NEW.prev IS DISTINCT FROM prior THEN
        RAISE EXCEPTION 'broken chain' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER audit_guard BEFORE INSERT OR UPDATE OR DELETE ON maktab_live.audit_events
    FOR EACH ROW EXECUTE FUNCTION maktab_live.guard_audit();
CREATE TABLE IF NOT EXISTS maktab_live.owners (
    subject text PRIMARY KEY, active integer NOT NULL DEFAULT 0 CHECK (active >= 0)
);
-- Reserve the R2 key before writing, so a lost SQL response or interrupted
-- upload always leaves a durable cleanup record.
CREATE TABLE IF NOT EXISTS maktab_live.uploads (
    id uuid PRIMARY KEY, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS maktab_live.rooms (
    id uuid PRIMARY KEY, owner text NOT NULL REFERENCES maktab_live.owners(subject),
    rev bigint NOT NULL DEFAULT 0, state jsonb NOT NULL, policy jsonb NOT NULL,
    bytes bigint NOT NULL CHECK (bytes >= 0), purge_after timestamptz,
    CHECK (owner=policy->>'owner')
);
-- The newest whole copy: its number, size, digest and version. The copy itself lies in R2.
ALTER TABLE maktab_live.rooms ADD COLUMN IF NOT EXISTS checkpoint jsonb;
-- Only an opted-in room has an immutable package.
ALTER TABLE maktab_live.rooms
    ADD COLUMN IF NOT EXISTS import_profile text NOT NULL DEFAULT 'visible-only',
    ADD COLUMN IF NOT EXISTS source_format text,
    ADD COLUMN IF NOT EXISTS source_sha256 text,
    ADD COLUMN IF NOT EXISTS manifest_digest text,
    ADD COLUMN IF NOT EXISTS source_bytes bigint;
CREATE INDEX IF NOT EXISTS live_expiry ON maktab_live.rooms(purge_after) WHERE purge_after IS NOT NULL;
CREATE TABLE IF NOT EXISTS maktab_live.changes (
    room uuid NOT NULL REFERENCES maktab_live.rooms(id) ON DELETE CASCADE,
    rev bigint NOT NULL, id uuid NOT NULL, subject text NOT NULL, event jsonb NOT NULL,
    committed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(room,rev), UNIQUE(room,id)
);
-- One row is one update of maktab.collab.v1. `offer` is the frame that announced it, `data`
-- the update itself. A writer number belongs to the first person who used it.
ALTER TABLE maktab_live.changes
    ADD COLUMN IF NOT EXISTS peer bigint, ADD COLUMN IF NOT EXISTS counter bigint,
    ADD COLUMN IF NOT EXISTS offer bytea, ADD COLUMN IF NOT EXISTS data bytea;
CREATE UNIQUE INDEX IF NOT EXISTS live_writers ON maktab_live.changes(room,peer,counter);
CREATE OR REPLACE FUNCTION maktab_live.limit_room() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,maktab_live AS $$
DECLARE cfg maktab_live.settings;
BEGIN
    SELECT * INTO STRICT cfg FROM maktab_live.settings;
    IF TG_OP='UPDATE' AND
       ROW(NEW.import_profile,NEW.source_format,NEW.source_sha256,NEW.manifest_digest,NEW.source_bytes)
       IS DISTINCT FROM ROW(OLD.import_profile,OLD.source_format,OLD.source_sha256,OLD.manifest_digest,OLD.source_bytes) THEN
        RAISE EXCEPTION 'immutable source' USING ERRCODE='23514';
    END IF;
    IF TG_OP='INSERT' THEN
        IF NOT COALESCE(
            (NEW.import_profile='visible-only' AND NEW.source_format IS NULL AND NEW.source_sha256 IS NULL
                AND NEW.manifest_digest IS NULL AND NEW.source_bytes IS NULL)
            OR (NEW.import_profile='native-review' AND NEW.source_format IN ('docx','xlsx','pptx','vsdx','pdf')
                AND NEW.source_sha256 ~ '^[0-9a-f]{64}$' AND NEW.manifest_digest ~ '^[0-9a-f]{64}$'
                AND NEW.source_bytes>0),false) THEN
            RAISE EXCEPTION 'invalid genesis' USING ERRCODE='23514';
        END IF;
        IF NEW.source_bytes > cfg.file_bytes THEN
            RAISE EXCEPTION 'size limit' USING ERRCODE='MK413';
        END IF;
    END IF;
    IF NEW.bytes > cfg.file_bytes AND (TG_OP='INSERT' OR NEW.bytes > OLD.bytes) THEN
        RAISE EXCEPTION 'size limit' USING ERRCODE='MK413';
    END IF;
    IF TG_OP='INSERT' THEN
        INSERT INTO maktab_live.owners(subject) VALUES(NEW.owner) ON CONFLICT DO NOTHING;
        UPDATE maktab_live.owners SET active=active+1
          WHERE subject=NEW.owner AND active < cfg.documents;
        IF NOT FOUND THEN RAISE EXCEPTION 'document limit' USING ERRCODE='MK429'; END IF;
    ELSIF OLD.owner IS DISTINCT FROM NEW.owner OR OLD.purge_after IS NOT NULL THEN
        RAISE EXCEPTION 'closed';
    ELSIF NEW.purge_after IS NOT NULL THEN
        NEW.purge_after := statement_timestamp() + cfg.trash_days * interval '24 hours';
        UPDATE maktab_live.owners SET active=active-1 WHERE subject=OLD.owner;
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER live_limit BEFORE INSERT OR UPDATE ON maktab_live.rooms
    FOR EACH ROW EXECUTE FUNCTION maktab_live.limit_room();
-- What somebody may do in a room: the highest of what the owner gave them and what the links give
-- that they came with, of all that has not ended. Null for nobody. `granted` of live.ts.
CREATE OR REPLACE FUNCTION maktab_live.role_of(policy jsonb, who text, at timestamptz) RETURNS text
LANGUAGE sql STABLE SET search_path=pg_catalog,maktab_live AS $$
    SELECT CASE WHEN who=policy->>'owner' THEN 'owner' ELSE (
        SELECT g.role FROM (
            SELECT policy->'grants'->who->>'role' AS role,(policy->'grants'->who->>'expires')::bigint AS expires
            UNION ALL
            SELECT coalesce(policy->'links'->link->>'role','viewer'),(policy->'links'->link->>'expires')::bigint
              FROM jsonb_array_elements_text(coalesce(policy->'joined'->who,'[]')) AS came(link)
        ) g WHERE g.role IN ('viewer','commenter','editor') AND g.expires>extract(epoch FROM at)*1000
        ORDER BY array_position(ARRAY['editor','commenter','viewer'],g.role) LIMIT 1) END;
$$;
-- The right to write, asked once more at the moment of writing: the room read the policy before
-- that, and a grant may have changed or run out since. The regional service has live_edit_guard.
CREATE OR REPLACE FUNCTION maktab_live.guard_change() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,maktab_live AS $$
DECLARE given text;
BEGIN
    SELECT maktab_live.role_of(policy,NEW.subject,clock_timestamp()) INTO STRICT given FROM maktab_live.rooms WHERE id=NEW.room;
    IF NOT COALESCE(given IN ('owner','editor')
        OR (given='commenter' AND NEW.event->>'kind' IN ('comment','reply','resolve')
            -- To settle what somebody else began, or to take a suggestion, is for editors.
            AND NOT COALESCE((NEW.event->>'editor_only')::boolean,false)),false) THEN
        RAISE EXCEPTION 'live permission changed' USING ERRCODE='MK401';
    END IF;
    -- What was kept under a grant goes in under that one only. Here the room is locked, so nobody
    -- can end the grant and give another one in between.
    IF NEW.event ? 'grant' AND NOT EXISTS (SELECT 1 FROM maktab_live.recovery_envelopes e
        WHERE e.room=NEW.room AND e.subject=NEW.subject AND e.generation::text=NEW.event->>'grant') THEN
        RAISE EXCEPTION 'live permission changed' USING ERRCODE='MK401';
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER change_guard BEFORE INSERT ON maktab_live.changes
    FOR EACH ROW EXECUTE FUNCTION maktab_live.guard_change();
-- `conflicts` of an event: values of cells that lost to another one written at the same time.
CREATE INDEX IF NOT EXISTS live_conflicts ON maktab_live.changes(room,rev) WHERE event->'conflicts' IS NOT NULL;
-- `restored`: which of them a later change put back. They stay settled, whatever comes after.
CREATE INDEX IF NOT EXISTS live_restored ON maktab_live.changes(room,rev) WHERE event->'restored' IS NOT NULL;
-- Whom a comment names, written together with it. Only people who could read the document then.
CREATE TABLE IF NOT EXISTS maktab_live.mentions (
    room uuid NOT NULL REFERENCES maktab_live.rooms(id) ON DELETE CASCADE,
    comment uuid NOT NULL, thread uuid NOT NULL, subject text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(), seen_at timestamptz,
    PRIMARY KEY(room,comment,subject)
);
CREATE INDEX IF NOT EXISTS live_mentioned ON maktab_live.mentions(room,subject,created_at,comment) WHERE seen_at IS NULL;
-- The versions that the history shows. A version is a number of the document: what it looked like
-- then follows from the changes, so nothing is stored twice and nothing is ever written over.
CREATE TABLE IF NOT EXISTS maktab_live.versions (
    room uuid NOT NULL REFERENCES maktab_live.rooms(id) ON DELETE CASCADE,
    rev bigint NOT NULL CHECK (rev >= 0), kind text NOT NULL CHECK (kind IN ('auto','named','restore')),
    label text CHECK (char_length(label) BETWEEN 1 AND 120), subject text, restored_from bigint,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(room,rev), CHECK (kind<>'named' OR label IS NOT NULL), CHECK (restored_from < rev)
);
-- Recovery is private to the current grant. Only one input to the device's KDF
-- is held here. Neither the device key nor the document key reaches the service.
CREATE TABLE IF NOT EXISTS maktab_live.recovery_envelopes (
    room uuid NOT NULL REFERENCES maktab_live.rooms(id) ON DELETE CASCADE,
    subject text NOT NULL, generation uuid NOT NULL,
    material bytea NOT NULL CHECK (octet_length(material)=32),
    PRIMARY KEY(room,subject), UNIQUE(room,subject,generation)
);
CREATE TABLE IF NOT EXISTS maktab_live.recovery_branches (
    room uuid NOT NULL, subject text NOT NULL, generation uuid NOT NULL, branch uuid NOT NULL,
    ciphertext bytea NOT NULL CHECK (octet_length(ciphertext) BETWEEN 29 AND 6000000),
    PRIMARY KEY(room,subject,branch),
    FOREIGN KEY(room,subject,generation) REFERENCES maktab_live.recovery_envelopes(room,subject,generation) ON DELETE CASCADE
);
-- Limit even empty envelopes, independently of the number of invitations.
CREATE OR REPLACE FUNCTION maktab_live.limit_envelopes() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,maktab_live AS $$
BEGIN
    PERFORM 1 FROM maktab_live.rooms WHERE id=NEW.room AND purge_after IS NULL FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'closed'; END IF;
    IF (SELECT count(*) FROM maktab_live.recovery_envelopes WHERE room=NEW.room AND subject<>NEW.subject)>=1024 THEN
        RAISE EXCEPTION 'envelope count' USING ERRCODE='MK429';
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER envelope_limit BEFORE INSERT ON maktab_live.recovery_envelopes
    FOR EACH ROW EXECUTE FUNCTION maktab_live.limit_envelopes();
CREATE OR REPLACE FUNCTION maktab_live.limit_recovery() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,maktab_live AS $$
DECLARE total bigint; mine bigint; used bigint; cap bigint;
BEGIN
    -- Serialize competing uploads with policy changes. An idempotent PUT replaces its own bytes.
    PERFORM 1 FROM maktab_live.rooms WHERE id=NEW.room AND purge_after IS NULL FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'closed'; END IF;
    SELECT least(file_bytes,25000000) INTO STRICT cap FROM maktab_live.settings;
    SELECT count(*),count(*) FILTER (WHERE subject=NEW.subject),coalesce(sum(octet_length(ciphertext)),0)
      INTO total,mine,used FROM maktab_live.recovery_branches
      WHERE room=NEW.room AND (subject,branch)<>(NEW.subject,NEW.branch);
    IF total>=32 OR mine>=8 THEN RAISE EXCEPTION 'checkpoint count' USING ERRCODE='MK429'; END IF;
    IF used+octet_length(NEW.ciphertext)>cap THEN RAISE EXCEPTION 'checkpoint size' USING ERRCODE='MK413'; END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER recovery_limit BEFORE INSERT OR UPDATE ON maktab_live.recovery_branches
    FOR EACH ROW EXECUTE FUNCTION maktab_live.limit_recovery();
CREATE OR REPLACE FUNCTION maktab_live.invalidate_recovery() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,maktab_live AS $$
BEGIN
    -- Regranting an expired or revoked seat cannot bring its previous generation back.
    DELETE FROM maktab_live.recovery_envelopes e WHERE e.room=NEW.id AND
      (NEW.purge_after IS NOT NULL OR (e.subject<>NEW.owner AND
        (maktab_live.role_of(NEW.policy,e.subject,statement_timestamp()) IS DISTINCT FROM 'editor'
         OR maktab_live.role_of(OLD.policy,e.subject,statement_timestamp()) IS DISTINCT FROM 'editor')));
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER recovery_access AFTER UPDATE OF policy,purge_after ON maktab_live.rooms
    FOR EACH ROW EXECUTE FUNCTION maktab_live.invalidate_recovery();
REVOKE ALL ON ALL TABLES IN SCHEMA maktab_live FROM PUBLIC;
COMMIT;

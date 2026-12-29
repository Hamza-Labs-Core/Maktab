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
REVOKE ALL ON ALL TABLES IN SCHEMA maktab_live FROM PUBLIC;
COMMIT;

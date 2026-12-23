-- S06-07. The migration owner configures these settings. Neither the
-- application nor the collaboration login may raise limits or enable sharing.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;
CREATE TABLE public.sharing_settings (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    enabled boolean NOT NULL DEFAULT false,
    documents bigint NOT NULL DEFAULT 10 CHECK (documents >= 0),
    file_bytes bigint NOT NULL DEFAULT 25000000 CHECK (file_bytes >= 0)
);
INSERT INTO sharing_settings DEFAULT VALUES;

-- A person can own items in several workspaces. No application role may
-- inspect this cross-workspace aggregate. Never count grants or sign_report.
-- FORCE RLS also applies to the migration owner. These SELECT policies
-- exist only inside this transaction and never reach a concurrent session.
LOCK TABLE drive_items, item_ancestors IN ACCESS EXCLUSIVE MODE;
CREATE POLICY sharing_upgrade ON drive_items FOR SELECT TO CURRENT_USER USING (true);
CREATE POLICY sharing_upgrade ON item_ancestors FOR SELECT TO CURRENT_USER USING (true);
CREATE TABLE public.sharing_counts (
    owner_id uuid PRIMARY KEY,
    live bigint NOT NULL CHECK (live >= 0)
);
INSERT INTO sharing_counts SELECT owner_id,count(*) FROM drive_items i
 WHERE head_id IS NOT NULL AND NOT EXISTS (
     SELECT 1 FROM item_ancestors a JOIN drive_items p
       ON (p.tenant_id,p.workspace_id,p.item_id)=(a.tenant_id,a.workspace_id,a.ancestor_id)
      WHERE (a.tenant_id,a.workspace_id,a.descendant_id)=(i.tenant_id,i.workspace_id,i.item_id)
        AND p.trashed_at IS NOT NULL
 ) GROUP BY owner_id;
-- Independently enumerate hidden descendants and compare every owner,
-- including owners for whom only one side has a row.
DO $$
BEGIN
    IF EXISTS (
        WITH hidden AS (
            SELECT a.tenant_id,a.workspace_id,a.descendant_id
              FROM drive_items p JOIN item_ancestors a
                ON (a.tenant_id,a.workspace_id,a.ancestor_id)=(p.tenant_id,p.workspace_id,p.item_id)
             WHERE p.trashed_at IS NOT NULL
        ), expected AS (
            SELECT d.owner_id, count(*) AS amount FROM drive_items d
              LEFT JOIN hidden h ON (h.tenant_id,h.workspace_id,h.descendant_id)=
                                    (d.tenant_id,d.workspace_id,d.item_id)
             WHERE d.head_id IS NOT NULL AND d.trashed_at IS NULL AND h.descendant_id IS NULL
             GROUP BY d.owner_id
        )
        SELECT 1 FROM expected FULL JOIN sharing_counts USING (owner_id)
         WHERE amount IS DISTINCT FROM live
    ) THEN RAISE EXCEPTION 'sharing count backfill mismatch'; END IF;
END $$;
DROP POLICY sharing_upgrade ON item_ancestors;
DROP POLICY sharing_upgrade ON drive_items;
ALTER TABLE sharing_counts ENABLE ROW LEVEL SECURITY;
ALTER TABLE sharing_counts FORCE ROW LEVEL SECURITY;
ALTER TABLE sharing_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE sharing_settings FORCE ROW LEVEL SECURITY;
REVOKE ALL ON sharing_counts, sharing_settings FROM PUBLIC;
CREATE POLICY sharing_internal ON sharing_counts TO maktab_collab_definer
    USING (true) WITH CHECK (true);
CREATE POLICY sharing_read ON sharing_settings FOR SELECT TO maktab_collab_definer, maktab_drive_app USING (true);
GRANT SELECT ON sharing_settings TO maktab_drive_app, maktab_collab_definer;
GRANT SELECT, INSERT, UPDATE ON sharing_counts TO maktab_collab_definer;
GRANT SELECT (tenant_id, workspace_id, item_id, version_id, original) ON versions TO maktab_collab_definer;
GRANT SELECT (tenant_id, workspace_id, blob_id, size_bytes) ON blobs TO maktab_collab_definer;

CREATE FUNCTION public.sharing_transition() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    prior uuid;
    entering uuid;
    cfg sharing_settings%ROWTYPE;
    n bigint;
    bytes bigint;
    batch record;
BEGIN
    SELECT * INTO STRICT cfg FROM sharing_settings;
    -- A restored workspace repeats changes that were accepted before. Count
    -- them, but never let a limit keep the workspace closed.
    cfg.enabled := cfg.enabled AND NOT EXISTS (
        SELECT 1 FROM workspaces w
         WHERE (w.tenant_id,w.workspace_id)=
               (coalesce(NEW.tenant_id,OLD.tenant_id),coalesce(NEW.workspace_id,OLD.workspace_id))
           AND w.reconcile_pending);
    -- Trash marks only a subtree root. Count live descendants once, ignoring
    -- branches that already have another trashed ancestor.
    IF TG_OP = 'UPDATE' AND NEW.kind='folder' AND
       (OLD.trashed_at IS NULL) <> (NEW.trashed_at IS NULL) THEN
        FOR batch IN
            SELECT d.owner_id, count(*) AS amount, max(b.size_bytes) AS largest
            FROM item_ancestors a JOIN drive_items d
              ON (d.tenant_id,d.workspace_id,d.item_id)=(a.tenant_id,a.workspace_id,a.descendant_id)
            JOIN versions v ON (v.tenant_id,v.workspace_id,v.item_id,v.version_id)=
                               (d.tenant_id,d.workspace_id,d.item_id,d.head_id)
            JOIN blobs b ON (b.tenant_id,b.workspace_id,b.blob_id)=(v.tenant_id,v.workspace_id,v.original)
            WHERE (a.tenant_id,a.workspace_id,a.ancestor_id)=(NEW.tenant_id,NEW.workspace_id,NEW.item_id)
              AND NOT EXISTS (
                  SELECT 1 FROM item_ancestors x JOIN drive_items p
                    ON (p.tenant_id,p.workspace_id,p.item_id)=(x.tenant_id,x.workspace_id,x.ancestor_id)
                   WHERE (x.tenant_id,x.workspace_id,x.descendant_id)=(d.tenant_id,d.workspace_id,d.item_id)
                     AND p.item_id<>NEW.item_id AND p.trashed_at IS NOT NULL)
            GROUP BY d.owner_id ORDER BY d.owner_id
        LOOP
            IF NEW.trashed_at IS NOT NULL THEN
                UPDATE sharing_counts SET live=live-batch.amount WHERE owner_id=batch.owner_id;
            ELSE
                INSERT INTO sharing_counts VALUES(batch.owner_id,batch.amount)
                    ON CONFLICT (owner_id) DO UPDATE SET live=sharing_counts.live+excluded.live
                    RETURNING live INTO n;
                IF cfg.enabled AND n > cfg.documents THEN
                    RAISE EXCEPTION 'document limit' USING ERRCODE='MS001', DETAIL=cfg.documents::text;
                END IF;
                IF cfg.enabled AND batch.largest > cfg.file_bytes THEN
                    RAISE EXCEPTION 'file limit' USING ERRCODE='MS002', DETAIL=cfg.file_bytes::text;
                END IF;
            END IF;
        END LOOP;
        RETURN NULL;
    END IF;
    IF TG_OP <> 'INSERT' AND OLD.head_id IS NOT NULL AND OLD.trashed_at IS NULL THEN
        prior := OLD.owner_id;
    END IF;
    IF TG_OP <> 'DELETE' AND NEW.head_id IS NOT NULL AND NEW.trashed_at IS NULL THEN
        entering := NEW.owner_id;
    END IF;
    IF prior IS NOT DISTINCT FROM entering THEN RETURN NULL; END IF;
    IF EXISTS (
        SELECT 1 FROM item_ancestors a JOIN drive_items p
          ON (p.tenant_id,p.workspace_id,p.item_id)=(a.tenant_id,a.workspace_id,a.ancestor_id)
         WHERE (a.tenant_id,a.workspace_id,a.descendant_id)=
               (coalesce(NEW.tenant_id,OLD.tenant_id),coalesce(NEW.workspace_id,OLD.workspace_id),coalesce(NEW.item_id,OLD.item_id))
           AND a.depth>0 AND p.trashed_at IS NOT NULL
    ) THEN RETURN NULL; END IF;
    IF prior IS NOT NULL THEN
        UPDATE sharing_counts SET live=live-1 WHERE owner_id=prior;
        IF NOT FOUND THEN RAISE EXCEPTION 'missing sharing count'; END IF;
    END IF;
    IF entering IS NULL THEN RETURN NULL; END IF;
    -- The conflicting row is locked until commit, including across workspaces.
    INSERT INTO sharing_counts(owner_id,live) VALUES (entering,1)
      ON CONFLICT (owner_id) DO UPDATE SET live=sharing_counts.live+1 RETURNING live INTO n;
    IF cfg.enabled THEN
        IF n > cfg.documents THEN
            RAISE EXCEPTION 'document limit' USING ERRCODE='MS001', DETAIL=cfg.documents::text;
        END IF;
        SELECT b.size_bytes INTO STRICT bytes FROM versions v JOIN blobs b
          ON (b.tenant_id,b.workspace_id,b.blob_id)=(v.tenant_id,v.workspace_id,v.original)
          WHERE (v.tenant_id,v.workspace_id,v.item_id,v.version_id)=
            (NEW.tenant_id,NEW.workspace_id,NEW.item_id,NEW.head_id);
        IF bytes > cfg.file_bytes THEN
            RAISE EXCEPTION 'file limit' USING ERRCODE='MS002', DETAIL=cfg.file_bytes::text;
        END IF;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER sharing_transition AFTER INSERT OR UPDATE OF owner_id,head_id,trashed_at OR DELETE
 ON drive_items FOR EACH ROW EXECUTE FUNCTION sharing_transition();

-- A publisher must seal the actual original and record its digest at the
-- locked room position. No publisher exists yet. No runtime role gets a
-- write grant or write policy, including the Drive and collaboration roles.
CREATE TABLE public.sharing_publications (
    tenant_id uuid NOT NULL,
    workspace_id uuid NOT NULL,
    item_id uuid NOT NULL,
    version_id uuid NOT NULL,
    room_epoch integer NOT NULL CHECK (room_epoch > 0),
    last_lsn bigint NOT NULL CHECK (last_lsn >= 0),
    original_sha256 bytea NOT NULL CHECK (octet_length(original_sha256)=32),
    PRIMARY KEY (tenant_id,workspace_id,item_id,version_id),
    FOREIGN KEY (tenant_id,workspace_id,item_id,version_id)
        REFERENCES versions (tenant_id,workspace_id,item_id,version_id) ON DELETE CASCADE
);
ALTER TABLE sharing_publications ENABLE ROW LEVEL SECURITY;
ALTER TABLE sharing_publications FORCE ROW LEVEL SECURITY;
REVOKE ALL ON sharing_publications FROM PUBLIC;
GRANT SELECT ON sharing_publications TO maktab_collab_definer;
CREATE POLICY sharing_publication_read ON sharing_publications
    FOR SELECT TO maktab_collab_definer USING (drive_scope(tenant_id,workspace_id));

-- Workspace and item are locked first by the caller. The same row lock as
-- WAL append serializes the final seal check and the loss of the writer lease.
CREATE FUNCTION public.sharing_room_point(p_item uuid, p_fence boolean)
RETURNS TABLE(room_epoch integer, last_lsn bigint, published_digest bytea)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE i drive_items%ROWTYPE;
BEGIN
    SELECT * INTO STRICT i FROM drive_items WHERE item_id=p_item
      AND drive_scope(tenant_id,workspace_id)
      AND owner_id=nullif(current_setting('maktab.actor_id',true),'')::uuid
      AND (trashed_at IS NOT NULL)=p_fence;
    IF p_fence THEN
        UPDATE collab_rooms SET writer_fence=writer_fence+1,lease_owner=NULL,lease_until=NULL
         WHERE (tenant_id,workspace_id,doc_id)=(i.tenant_id,i.workspace_id,p_item);
        -- Notifications are visible outside the workspace. Send no identifiers.
        PERFORM pg_notify('maktab_stop_sharing','');
    END IF;
    RETURN QUERY SELECT r.epoch,r.head_lsn,p.original_sha256
      FROM collab_rooms r LEFT JOIN sharing_publications p
        ON (p.tenant_id,p.workspace_id,p.item_id,p.version_id,p.room_epoch,p.last_lsn)=
           (r.tenant_id,r.workspace_id,r.doc_id,i.head_id,r.epoch,r.head_lsn)
     WHERE (r.tenant_id,r.workspace_id,r.doc_id)=(i.tenant_id,i.workspace_id,p_item)
     FOR UPDATE OF r;
END $$;
REVOKE ALL ON FUNCTION sharing_transition(),sharing_room_point(uuid,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION sharing_room_point(uuid,boolean) TO maktab_drive_app;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
        EXECUTE format('GRANT maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',current_user);
        GRANT CREATE ON SCHEMA public TO maktab_collab_definer;
    END IF;
END $$;
ALTER FUNCTION sharing_transition() OWNER TO maktab_collab_definer;
ALTER FUNCTION sharing_room_point(uuid,boolean) OWNER TO maktab_collab_definer;
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
        REVOKE CREATE ON SCHEMA public FROM maktab_collab_definer;
        EXECUTE format('REVOKE maktab_collab_definer FROM %I GRANTED BY %I',current_user,current_user);
    END IF;
END $$;
COMMIT;

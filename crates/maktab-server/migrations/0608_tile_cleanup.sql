-- 0608_tile_cleanup.sql - S04-05 follow-up: a preview tile goes with its document.
--
-- Applied independently on each regional primary after 0606_quarantine_audit.sql. It needs
-- nothing of 0607.
--
-- A watermarked tile is a blob of its own, tied to its item and original only by its
-- drive_tile_derivatives row. No version names it, so nothing collected it:
-- * Purging an item removed that row (ON DELETE CASCADE) and left the blob `ready`, stored
--   and charged. The purge role may now read the rows, and the purge hands the tiles of
--   the purged items to blob collection with the blobs of their versions.
-- * Withdrawing a publication marked only the original. quarantine_withdraw_orphans now
--   marks, and returns, the item's tiles of that original too.
--
-- The scanner's outbox entries (`upload.scan`, `upload.derive`) are moved only by the
-- restricted functions of 0606: the request and purge roles hold column rights on every
-- outbox row, and could otherwise take or end the lease of a render task, or create the
-- entry themselves so that the real one is never queued.

BEGIN;

CREATE POLICY drive_tile_derivatives_purge ON drive_tile_derivatives FOR SELECT
    TO maktab_drive_purge USING (drive_scope(tenant_id, workspace_id));
GRANT SELECT ON drive_tile_derivatives TO maktab_drive_purge;
CREATE INDEX drive_tile_derivatives_item_idx
    ON drive_tile_derivatives (tenant_id, workspace_id, item_id);

-- The same function as in 0606, with the tiles. Its owner and grants are kept.
DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user) THEN
        EXECUTE format('GRANT maktab_intake_definer TO %I WITH INHERIT FALSE, SET TRUE', current_user);
        GRANT CREATE ON SCHEMA public TO maktab_intake_definer;
        SET LOCAL ROLE maktab_intake_definer;
    END IF;
END
$$;

CREATE OR REPLACE FUNCTION quarantine_withdraw_orphans(p_limit integer)
RETURNS SETOF bytea
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_tenant uuid;
    v_workspace uuid;
    r record;
    -- The withdrawn uploads, audited once every row lock is taken.
    v_actors uuid[] := '{}';
    v_uploads uuid[] := '{}';
    v_ops uuid[] := '{}';
BEGIN
    SELECT s.o_tenant, s.o_workspace INTO v_tenant, v_workspace
      FROM public.quarantine_scope() s;
    PERFORM 1
       FROM workspaces w
      WHERE w.tenant_id = v_tenant AND w.workspace_id = v_workspace
        FOR UPDATE;
    FOR r IN
        SELECT u.upload_id, u.item_id, u.final_ref, u.actor_id, u.op_id
          FROM quarantine_uploads u
          JOIN uploads up
            ON up.tenant_id = u.tenant_id AND up.workspace_id = u.workspace_id
           AND up.op_id = u.op_id
         WHERE u.tenant_id = v_tenant AND u.workspace_id = v_workspace
           AND u.state = 'published'
           AND up.state = 'expired'
           AND NOT EXISTS (
               SELECT 1
                 FROM versions v
                WHERE v.tenant_id = u.tenant_id AND v.workspace_id = u.workspace_id
                  AND v.item_id = u.item_id AND v.seq = u.version
                  AND v.original = u.final_ref)
         ORDER BY u.created_at
         LIMIT greatest(least(coalesce(p_limit, 0), 1000), 0)
           FOR UPDATE OF u
    LOOP
        UPDATE quarantine_uploads
           SET state = 'withdrawn'
         WHERE tenant_id = v_tenant AND upload_id = r.upload_id;
        v_actors := v_actors || r.actor_id;
        v_uploads := v_uploads || r.upload_id;
        v_ops := v_ops || r.op_id;
        IF NOT EXISTS (
            SELECT 1
              FROM versions v
             WHERE v.tenant_id = v_tenant AND v.workspace_id = v_workspace
               AND r.final_ref IN (v.original, v.snapshot, v.manifest, v.projection)
        ) AND NOT EXISTS (
            SELECT 1
              FROM quarantine_uploads o
             WHERE o.tenant_id = v_tenant AND o.workspace_id = v_workspace
               AND o.state = 'published' AND o.final_ref = r.final_ref
        ) THEN
            UPDATE blobs
               SET state = 'deleting'
             WHERE tenant_id = v_tenant AND workspace_id = v_workspace
               AND blob_id = r.final_ref AND state = 'ready';
            IF FOUND THEN
                RETURN NEXT r.final_ref;
            END IF;
        END IF;
        -- The tiles rendered for this item from the withdrawn original go with it, also
        -- when another item still carries that original: a tile serves one item only.
        IF NOT EXISTS (
            SELECT 1
              FROM versions v
             WHERE v.tenant_id = v_tenant AND v.workspace_id = v_workspace
               AND v.item_id = r.item_id AND v.original = r.final_ref
        ) AND NOT EXISTS (
            SELECT 1
              FROM quarantine_uploads o
             WHERE o.tenant_id = v_tenant AND o.workspace_id = v_workspace
               AND o.item_id = r.item_id AND o.state = 'published'
               AND o.final_ref = r.final_ref
        ) THEN
            RETURN QUERY
            UPDATE blobs b
               SET state = 'deleting'
              FROM drive_tile_derivatives t
             WHERE t.tenant_id = v_tenant AND t.workspace_id = v_workspace
               AND t.item_id = r.item_id AND t.original = r.final_ref
               AND b.tenant_id = t.tenant_id AND b.workspace_id = t.workspace_id
               AND b.blob_id = t.tile AND b.state = 'ready'
            RETURNING b.blob_id;
        END IF;
        -- No gateway grant may serve the withdrawn bytes.
        PERFORM public.quarantine_invalidate_gateway(v_tenant, v_workspace, r.item_id);
    END LOOP;
    -- The audit head is taken last, after every row lock (see drive_audit_fold).
    FOR i IN 1 .. coalesce(array_length(v_uploads, 1), 0) LOOP
        PERFORM public.audit_append(v_tenant, v_actors[i], 'upload_expired', v_uploads[i],
                                    'failed', 1, v_ops[i]);
    END LOOP;
    RETURN;
END
$$;

DO $$
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = session_user) THEN
        RESET ROLE;
        REVOKE CREATE ON SCHEMA public FROM maktab_intake_definer;
        EXECUTE format('REVOKE maktab_intake_definer FROM %I GRANTED BY %I', current_user, current_user);
    END IF;
END
$$;

CREATE POLICY outbox_scanner_tasks_update ON outbox AS RESTRICTIVE FOR UPDATE
    TO maktab_drive_app, maktab_drive_purge
    USING (topic NOT IN ('upload.scan', 'upload.derive'));
CREATE POLICY outbox_scanner_tasks_insert ON outbox AS RESTRICTIVE FOR INSERT
    TO maktab_drive_app, maktab_drive_purge
    WITH CHECK (topic NOT IN ('upload.scan', 'upload.derive'));

COMMIT;

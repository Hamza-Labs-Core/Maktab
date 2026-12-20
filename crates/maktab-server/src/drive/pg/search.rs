//! PostgreSQL backend for S06-03 single-SQL index-backed ACL-filtered search, search chunk
//! indexing, the `drive.index.version` outbox worker and the bilingual Templates Gallery.
//!
//! All queries execute inside [`PgDriveTx`] under the scoped `maktab_drive_app` (or purge)
//! role with `maktab.tenant_id`, `maktab.workspace_id` and `maktab.region` bound via
//! parameterized `set_config(..., true)`.

use super::{map_pg_err, PgDriveTx};
use crate::drive::indexer::{OutboxLeaseRow, SearchChunkRow};
use crate::drive::search::{
    SearchBatchHit, SearchTxBackend, SqlSearchParams, FUZZY_STRICT_WORD_THRESHOLD,
    SUGGESTION_STRICT_WORD_THRESHOLD,
};
use crate::drive::templates::{TemplateRow, TemplateTxBackend};
use crate::drive::DriveError;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    DriveErrorCode, DriveScope, EventId, ItemId, ItemKind, Revision, VersionId,
};
use maktab_protocol::search::{SearchField, TemplateCategory, TemplateId};
use maktab_protocol::ActorId;
use postgres::{Client, Row};
use uuid::Uuid;

/// Apply the S06-03 search and templates migration DDL on a PostgreSQL connection.
pub fn apply_search_templates_migration(client: &mut Client) -> Result<(), postgres::Error> {
    if let Err(err) = client.batch_execute(crate::SEARCH_TEMPLATES_MIGRATION_SQL) {
        let _ = client.batch_execute("ROLLBACK;");
        return Err(err);
    }
    Ok(())
}

/// Build the single-SQL index-backed, ACL-filtered search query.
///
/// 1. `matched_chunks` uses `search_ar` (GIN), `search_en` (GIN) and (when `fuzzy_eligible`)
///    `search_trgm` (GIN via `<<%`) directly with inline indexable predicates — never a
///    sequential scan or N+1 per-item round trip.
/// 2. `candidate_items` restricts matched items to live, non-vault, non-folder current heads
///    whose `source_revision = drive_items.content_revision` (unaffected by move, boundary,
///    owner transfer or trash/restore), plus optional `app` and `folder` filters.
/// 3. `permitted_items AS MATERIALIZED` enforces the exact S06-02 ACL path walk (no trashed
///    ancestor, path reaches workspace root, owner or user/group/workspace grant `>= min_role`
///    at or below the shallowest `boundary = 'restricted'` node) BEFORE any scoring, ranking,
///    `DISTINCT ON` or keyset pagination runs.
fn build_acl_search_sql(has_mixed: bool, fuzzy_eligible: bool) -> String {
    let match_call = if has_mixed {
        if fuzzy_eligible {
            "public.search_chunks_match($3, $4, $5, true, $15, $16)"
        } else {
            "public.search_chunks_match($3, $4, $5, false, $15, $16)"
        }
    } else if fuzzy_eligible {
        "public.search_chunks_match($3, $4, $5, true, NULL, NULL)"
    } else {
        "public.search_chunks_match($3, $4, $5, false, NULL, NULL)"
    };

    let mixed_rank = if has_mixed {
        " + ts_rank_cd(mc.ar, plainto_tsquery('pg_catalog.arabic', $15))::float8 \
          + ts_rank_cd(mc.en, plainto_tsquery('pg_catalog.english', $16))::float8"
    } else {
        ""
    };

    let fuzzy_rank = if fuzzy_eligible {
        " + public.strict_word_similarity($4, mc.folded)::float8"
    } else {
        ""
    };

    format!(
        "WITH matched_chunks AS MATERIALIZED ( \
            SELECT item_id, version_id, part, field, locator_json, \
                   original_text, folded, ar, en, source_revision, is_exact_or_stem \
              FROM {match_call} \
        ), candidate_items AS ( \
            SELECT DISTINCT mc.item_id, i.kind \
              FROM matched_chunks mc \
              JOIN drive_items i \
                ON i.tenant_id = $1 \
               AND i.workspace_id = $2 \
               AND i.item_id = mc.item_id \
             WHERE mc.version_id = i.head_id \
               AND mc.source_revision = i.content_revision \
               AND i.kind <> 'folder' \
               AND NOT i.vault \
               AND i.trashed_at IS NULL \
               AND ($6::text IS NULL OR i.kind = $6) \
               AND ($7::uuid IS NULL OR EXISTS ( \
                   SELECT 1 \
                     FROM item_ancestors fa \
                    WHERE fa.tenant_id = $1 \
                      AND fa.workspace_id = $2 \
                      AND fa.ancestor_id = $7 \
                      AND fa.descendant_id = i.item_id \
                      AND fa.depth > 0 \
               )) \
        ), permitted_items AS MATERIALIZED ( \
            SELECT ci.item_id, ci.kind \
              FROM candidate_items ci \
             WHERE NOT EXISTS ( \
                       SELECT 1 \
                         FROM item_ancestors ia \
                         JOIN drive_items anc \
                           ON anc.tenant_id = ia.tenant_id \
                          AND anc.workspace_id = ia.workspace_id \
                          AND anc.item_id = ia.ancestor_id \
                        WHERE ia.tenant_id = $1 \
                          AND ia.workspace_id = $2 \
                          AND ia.descendant_id = ci.item_id \
                          AND anc.trashed_at IS NOT NULL \
                   ) \
               AND EXISTS ( \
                       SELECT 1 \
                         FROM item_ancestors ia \
                         JOIN drive_items anc \
                           ON anc.tenant_id = ia.tenant_id \
                          AND anc.workspace_id = ia.workspace_id \
                          AND anc.item_id = ia.ancestor_id \
                        WHERE ia.tenant_id = $1 \
                          AND ia.workspace_id = $2 \
                          AND ia.descendant_id = ci.item_id \
                          AND anc.parent_id IS NULL \
                   ) \
               AND ( \
                       ($11::smallint <= 4 AND EXISTS ( \
                           SELECT 1 \
                             FROM item_ancestors ia \
                             JOIN drive_items anc \
                               ON anc.tenant_id = ia.tenant_id \
                              AND anc.workspace_id = ia.workspace_id \
                              AND anc.item_id = ia.ancestor_id \
                            WHERE ia.tenant_id = $1 \
                              AND ia.workspace_id = $2 \
                              AND ia.descendant_id = ci.item_id \
                              AND anc.owner_id = $8 \
                              AND ia.depth <= COALESCE(( \
                                  SELECT MIN(ra.depth) \
                                    FROM item_ancestors ra \
                                    JOIN drive_items ri \
                                      ON ri.tenant_id = ra.tenant_id \
                                     AND ri.workspace_id = ra.workspace_id \
                                     AND ri.item_id = ra.ancestor_id \
                                   WHERE ra.tenant_id = $1 \
                                     AND ra.workspace_id = $2 \
                                     AND ra.descendant_id = ci.item_id \
                                     AND ri.boundary = 'restricted' \
                              ), 2147483647) \
                       )) \
                       OR EXISTS ( \
                           SELECT 1 \
                             FROM item_ancestors ia \
                             JOIN acl_entries e \
                               ON e.tenant_id = ia.tenant_id \
                              AND e.workspace_id = ia.workspace_id \
                              AND e.item_id = ia.ancestor_id \
                            WHERE ia.tenant_id = $1 \
                              AND ia.workspace_id = $2 \
                              AND ia.descendant_id = ci.item_id \
                              AND e.role >= $11::smallint \
                              AND ia.depth <= COALESCE(( \
                                  SELECT MIN(ra.depth) \
                                    FROM item_ancestors ra \
                                    JOIN drive_items ri \
                                      ON ri.tenant_id = ra.tenant_id \
                                     AND ri.workspace_id = ra.workspace_id \
                                     AND ri.item_id = ra.ancestor_id \
                                   WHERE ra.tenant_id = $1 \
                                     AND ra.workspace_id = $2 \
                                     AND ra.descendant_id = ci.item_id \
                                     AND ri.boundary = 'restricted' \
                              ), 2147483647) \
                              AND ( \
                                  (e.subject_kind = 'user' AND e.subject_id = $8) \
                                  OR (e.subject_kind = 'group' AND e.subject_id = ANY($9::uuid[])) \
                                  OR ($10::boolean AND e.subject_kind = 'workspace' AND e.subject_id = $2) \
                              ) \
                       ) \
                   ) \
        ), scored AS ( \
            SELECT p.item_id, mc.version_id, p.kind, mc.part, mc.field, \
                   mc.locator_json, mc.original_text, mc.is_exact_or_stem, \
                   ((CASE WHEN mc.field = 'title' THEN 2.0 ELSE 1.0 END) * \
                    (ts_rank_cd(mc.ar, plainto_tsquery('pg_catalog.arabic', $3))::float8 \
                     + ts_rank_cd(mc.en, plainto_tsquery('pg_catalog.english', $4))::float8 \
                     {mixed_rank} \
                     {fuzzy_rank} \
                     + CASE WHEN strpos(mc.folded, $4) > 0 THEN 1.0 ELSE 0.0 END))::float8 AS score \
              FROM permitted_items p \
              JOIN matched_chunks mc ON mc.item_id = p.item_id \
              JOIN drive_items i \
                ON i.tenant_id = $1 \
               AND i.workspace_id = $2 \
               AND i.item_id = p.item_id \
               AND mc.version_id = i.head_id \
               AND mc.source_revision = i.content_revision \
        ), winners AS ( \
            SELECT DISTINCT ON (item_id) \
                   item_id, version_id, kind, part, field, locator_json, \
                   original_text, score, is_exact_or_stem \
              FROM scored \
             ORDER BY item_id, score DESC, part ASC \
        ) \
        SELECT item_id, version_id, kind, part, field, locator_json, \
               original_text, score, is_exact_or_stem \
          FROM winners \
         WHERE ($12::float8 IS NULL \
                OR score < $12 \
                OR (score = $12 AND item_id > $13::uuid)) \
         ORDER BY score DESC, item_id ASC \
         LIMIT $14"
    )
}

/// ACL-filtered suggestion query used strictly when exact/stem hits are absent and fuzzy
/// search returned zero rows, reusing the exact same `permitted_items AS MATERIALIZED` ACL
/// barrier so unauthorized items can never leak vocabulary into "Did you mean ...?".
const ACL_SUGGESTION_SQL: &str = "\
WITH matched_chunks AS MATERIALIZED ( \
    SELECT item_id, version_id, part, original_text, folded, source_revision \
      FROM public.search_chunks_suggest($3, $4) \
), candidate_items AS ( \
    SELECT DISTINCT mc.item_id \
      FROM matched_chunks mc \
      JOIN drive_items i \
        ON i.tenant_id = $1 \
       AND i.workspace_id = $2 \
       AND i.item_id = mc.item_id \
     WHERE mc.version_id = i.head_id \
       AND mc.source_revision = i.content_revision \
       AND i.kind <> 'folder' \
       AND NOT i.vault \
       AND i.trashed_at IS NULL \
       AND ($5::text IS NULL OR i.kind = $5) \
       AND ($6::uuid IS NULL OR EXISTS ( \
           SELECT 1 \
             FROM item_ancestors fa \
            WHERE fa.tenant_id = $1 \
              AND fa.workspace_id = $2 \
              AND fa.ancestor_id = $6 \
              AND fa.descendant_id = i.item_id \
              AND fa.depth > 0 \
       )) \
), permitted_items AS MATERIALIZED ( \
    SELECT ci.item_id \
      FROM candidate_items ci \
     WHERE NOT EXISTS ( \
               SELECT 1 \
                 FROM item_ancestors ia \
                 JOIN drive_items anc \
                   ON anc.tenant_id = ia.tenant_id \
                  AND anc.workspace_id = ia.workspace_id \
                  AND anc.item_id = ia.ancestor_id \
                WHERE ia.tenant_id = $1 \
                  AND ia.workspace_id = $2 \
                  AND ia.descendant_id = ci.item_id \
                  AND anc.trashed_at IS NOT NULL \
           ) \
       AND EXISTS ( \
               SELECT 1 \
                 FROM item_ancestors ia \
                 JOIN drive_items anc \
                   ON anc.tenant_id = ia.tenant_id \
                  AND anc.workspace_id = ia.workspace_id \
                  AND anc.item_id = ia.ancestor_id \
                WHERE ia.tenant_id = $1 \
                  AND ia.workspace_id = $2 \
                  AND ia.descendant_id = ci.item_id \
                  AND anc.parent_id IS NULL \
           ) \
       AND ( \
               ($10::smallint <= 4 AND EXISTS ( \
                   SELECT 1 \
                     FROM item_ancestors ia \
                     JOIN drive_items anc \
                       ON anc.tenant_id = ia.tenant_id \
                      AND anc.workspace_id = ia.workspace_id \
                      AND anc.item_id = ia.ancestor_id \
                    WHERE ia.tenant_id = $1 \
                      AND ia.workspace_id = $2 \
                      AND ia.descendant_id = ci.item_id \
                      AND anc.owner_id = $7 \
                      AND ia.depth <= COALESCE(( \
                          SELECT MIN(ra.depth) \
                            FROM item_ancestors ra \
                            JOIN drive_items ri \
                              ON ri.tenant_id = ra.tenant_id \
                             AND ri.workspace_id = ra.workspace_id \
                             AND ri.item_id = ra.ancestor_id \
                           WHERE ra.tenant_id = $1 \
                             AND ra.workspace_id = $2 \
                             AND ra.descendant_id = ci.item_id \
                             AND ri.boundary = 'restricted' \
                      ), 2147483647) \
               )) \
               OR EXISTS ( \
                   SELECT 1 \
                     FROM item_ancestors ia \
                     JOIN acl_entries e \
                       ON e.tenant_id = ia.tenant_id \
                      AND e.workspace_id = ia.workspace_id \
                      AND e.item_id = ia.ancestor_id \
                    WHERE ia.tenant_id = $1 \
                      AND ia.workspace_id = $2 \
                      AND ia.descendant_id = ci.item_id \
                      AND e.role >= $10::smallint \
                      AND ia.depth <= COALESCE(( \
                          SELECT MIN(ra.depth) \
                            FROM item_ancestors ra \
                            JOIN drive_items ri \
                              ON ri.tenant_id = ra.tenant_id \
                             AND ri.workspace_id = ra.workspace_id \
                             AND ri.item_id = ra.ancestor_id \
                           WHERE ra.tenant_id = $1 \
                             AND ra.workspace_id = $2 \
                             AND ra.descendant_id = ci.item_id \
                             AND ri.boundary = 'restricted' \
                      ), 2147483647) \
                      AND ( \
                          (e.subject_kind = 'user' AND e.subject_id = $7) \
                          OR (e.subject_kind = 'group' AND e.subject_id = ANY($8::uuid[])) \
                          OR ($9::boolean AND e.subject_kind = 'workspace' AND e.subject_id = $2) \
                      ) \
               ) \
           ) \
) \
SELECT p.item_id, mc.original_text \
  FROM permitted_items p \
  JOIN matched_chunks mc ON mc.item_id = p.item_id \
  JOIN drive_items i \
    ON i.tenant_id = $1 \
   AND i.workspace_id = $2 \
   AND i.item_id = p.item_id \
   AND mc.version_id = i.head_id \
   AND mc.source_revision = i.content_revision \
 ORDER BY public.strict_word_similarity($3, mc.folded) DESC, p.item_id ASC, mc.part ASC \
 LIMIT $11";

fn corrupt() -> DriveError {
    DriveError::new(DriveErrorCode::Unavailable)
}

fn time(secs: i64) -> UnixTime {
    UnixTime(u64::try_from(secs).unwrap_or(0))
}

fn opt_time(secs: Option<i64>) -> Option<UnixTime> {
    secs.map(time)
}

fn row_to_template(row: &Row) -> Result<(TemplateRow, ItemKind), DriveError> {
    let cat_s: String = row.get(4);
    let kind_s: String = row.get(12);
    let category = TemplateCategory::from_code(&cat_s).ok_or_else(corrupt)?;
    let app = ItemKind::from_code(&kind_s).ok_or_else(corrupt)?;
    Ok((
        TemplateRow {
            template_id: TemplateId(row.get(0)),
            edition: row.get(1),
            item_id: ItemId(row.get(2)),
            version_id: VersionId(row.get(3)),
            category,
            title_ar: row.get(5),
            title_en: row.get(6),
            description_ar: row.get(7),
            description_en: row.get(8),
            published_at: time(row.get(9)),
            retired_at: opt_time(row.get(10)),
            publisher_id: ActorId(row.get(11)),
        },
        app,
    ))
}

impl SearchTxBackend for PgDriveTx<'_> {
    fn replace_search_chunks(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        chunks: &[SearchChunkRow],
    ) -> Result<(), DriveError> {
        self.tx
            .execute(
                "DELETE FROM search_chunks \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?;

        for chunk in chunks {
            let field_s = chunk.field.as_str();
            self.tx
                .execute(
                    "INSERT INTO search_chunks \
                        (tenant_id, workspace_id, item_id, version_id, part, field, locator, \
                         original_text, ar_light, folded, normalizer_rev, source_revision) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7::text::jsonb, $8, $9, $10, $11, $12)",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &chunk.item_id.0,
                        &chunk.version_id.0,
                        &chunk.part,
                        &field_s,
                        &chunk.locator_json,
                        &chunk.original_text,
                        &chunk.ar_light,
                        &chunk.folded,
                        &chunk.normalizer_rev,
                        &chunk.source_revision.0,
                    ],
                )
                .map_err(map_pg_err)?;
        }
        Ok(())
    }

    fn get_item_content_revision(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Revision, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT content_revision \
                   FROM drive_items \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))?;
        Ok(Revision(row.get(0)))
    }

    fn search_acl_filtered(
        &mut self,
        scope: DriveScope,
        params: &SqlSearchParams<'_>,
    ) -> Result<Vec<SearchBatchHit>, DriveError> {
        if params.fuzzy_eligible {
            self.tx
                .execute(
                    "SELECT pg_catalog.set_config('pg_trgm.strict_word_similarity_threshold', $1, true)",
                    &[&FUZZY_STRICT_WORD_THRESHOLD],
                )
                .map_err(map_pg_err)?;
        }
        let has_mixed = params.mixed_ar.is_some() && params.mixed_en.is_some();
        let sql = build_acl_search_sql(has_mixed, params.fuzzy_eligible);
        let app_s = params.app.map(|k| k.as_str().to_owned());
        let folder_uuid = params.folder.map(|id| id.0);
        let after_item_uuid = params.after_item_id.map(|id| id.0);
        let limit_i64 = i64::from(params.limit);
        let group_slice = params.group_ids;

        let rows = match (params.mixed_ar, params.mixed_en) {
            (Some(ma), Some(me)) => self
                .tx
                .query(
                    &sql,
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &params.ar_light_query,
                        &params.folded_query,
                        &params.normalizer_rev,
                        &app_s,
                        &folder_uuid,
                        &params.actor_id.0,
                        &group_slice,
                        &params.is_member,
                        &params.min_role_rank,
                        &params.after_score,
                        &after_item_uuid,
                        &limit_i64,
                        &ma,
                        &me,
                    ],
                )
                .map_err(map_pg_err)?,
            _ => self
                .tx
                .query(
                    &sql,
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &params.ar_light_query,
                        &params.folded_query,
                        &params.normalizer_rev,
                        &app_s,
                        &folder_uuid,
                        &params.actor_id.0,
                        &group_slice,
                        &params.is_member,
                        &params.min_role_rank,
                        &params.after_score,
                        &after_item_uuid,
                        &limit_i64,
                    ],
                )
                .map_err(map_pg_err)?,
        };

        rows.iter()
            .map(|row| {
                let kind_s: String = row.get(2);
                let field_s: String = row.get(4);
                let kind = ItemKind::from_code(&kind_s).ok_or_else(corrupt)?;
                let field = SearchField::from_code(&field_s).ok_or_else(corrupt)?;
                Ok(SearchBatchHit {
                    item_id: ItemId(row.get(0)),
                    version_id: VersionId(row.get(1)),
                    kind,
                    part: row.get(3),
                    field,
                    locator_json: row.get(5),
                    original_text: row.get(6),
                    score: row.get(7),
                    is_exact_or_stem: row.get(8),
                })
            })
            .collect()
    }

    fn explain_acl_filtered(
        &mut self,
        scope: DriveScope,
        params: &SqlSearchParams<'_>,
    ) -> Result<String, DriveError> {
        if params.fuzzy_eligible {
            self.tx
                .execute(
                    "SELECT pg_catalog.set_config('pg_trgm.strict_word_similarity_threshold', $1, true)",
                    &[&FUZZY_STRICT_WORD_THRESHOLD],
                )
                .map_err(map_pg_err)?;
        }
        let has_mixed = params.mixed_ar.is_some() && params.mixed_en.is_some();
        let sql = build_acl_search_sql(has_mixed, params.fuzzy_eligible);
        let explain_sql = format!("EXPLAIN (FORMAT TEXT) {sql}");
        let app_s = params.app.map(|k| k.as_str().to_owned());
        let folder_uuid = params.folder.map(|id| id.0);
        let after_item_uuid = params.after_item_id.map(|id| id.0);
        let limit_i64 = i64::from(params.limit);
        let group_slice = params.group_ids;

        let rows = match (params.mixed_ar, params.mixed_en) {
            (Some(ma), Some(me)) => self
                .tx
                .query(
                    &explain_sql,
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &params.ar_light_query,
                        &params.folded_query,
                        &params.normalizer_rev,
                        &app_s,
                        &folder_uuid,
                        &params.actor_id.0,
                        &group_slice,
                        &params.is_member,
                        &params.min_role_rank,
                        &params.after_score,
                        &after_item_uuid,
                        &limit_i64,
                        &ma,
                        &me,
                    ],
                )
                .map_err(map_pg_err)?,
            _ => self
                .tx
                .query(
                    &explain_sql,
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &params.ar_light_query,
                        &params.folded_query,
                        &params.normalizer_rev,
                        &app_s,
                        &folder_uuid,
                        &params.actor_id.0,
                        &group_slice,
                        &params.is_member,
                        &params.min_role_rank,
                        &params.after_score,
                        &after_item_uuid,
                        &limit_i64,
                    ],
                )
                .map_err(map_pg_err)?,
        };

        let mut plan = String::new();
        for row in rows {
            let line: String = row.get(0);
            plan.push_str(&line);
            plan.push('\n');
        }
        Ok(plan)
    }

    fn suggest_acl_filtered(
        &mut self,
        scope: DriveScope,
        params: &SqlSearchParams<'_>,
    ) -> Result<Vec<(ItemId, String)>, DriveError> {
        self.tx
            .execute(
                "SELECT pg_catalog.set_config('pg_trgm.strict_word_similarity_threshold', $1, true)",
                &[&SUGGESTION_STRICT_WORD_THRESHOLD],
            )
            .map_err(map_pg_err)?;
        let app_s = params.app.map(|k| k.as_str().to_owned());
        let folder_uuid = params.folder.map(|id| id.0);
        let limit_i64 = i64::from(params.limit);
        let group_slice = params.group_ids;

        let rows = self
            .tx
            .query(
                ACL_SUGGESTION_SQL,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &params.folded_query,
                    &params.normalizer_rev,
                    &app_s,
                    &folder_uuid,
                    &params.actor_id.0,
                    &group_slice,
                    &params.is_member,
                    &params.min_role_rank,
                    &limit_i64,
                ],
            )
            .map_err(map_pg_err)?;

        // Restore the standard fuzzy threshold for any subsequent queries in the same tx.
        self.tx
            .execute(
                "SELECT pg_catalog.set_config('pg_trgm.strict_word_similarity_threshold', $1, true)",
                &[&FUZZY_STRICT_WORD_THRESHOLD],
            )
            .map_err(map_pg_err)?;

        Ok(rows
            .iter()
            .map(|row| (ItemId(row.get(0)), row.get(1)))
            .collect())
    }

    fn list_items_needing_reindex(
        &mut self,
        scope: DriveScope,
        normalizer_rev: i32,
    ) -> Result<Vec<(ItemId, VersionId, Revision)>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT i.item_id, i.head_id, i.content_revision \
                   FROM drive_items i \
                  WHERE i.tenant_id = $1 \
                    AND i.workspace_id = $2 \
                    AND i.kind <> 'folder' \
                    AND NOT i.vault \
                    AND i.head_id IS NOT NULL \
                    AND i.trashed_at IS NULL \
                    AND NOT EXISTS ( \
                        SELECT 1 \
                          FROM item_ancestors ia \
                          JOIN drive_items anc \
                            ON anc.tenant_id = ia.tenant_id \
                           AND anc.workspace_id = ia.workspace_id \
                           AND anc.item_id = ia.ancestor_id \
                         WHERE ia.tenant_id = i.tenant_id \
                           AND ia.workspace_id = i.workspace_id \
                           AND ia.descendant_id = i.item_id \
                           AND anc.trashed_at IS NOT NULL \
                    ) \
                    AND NOT EXISTS ( \
                        SELECT 1 \
                          FROM search_chunks c \
                         WHERE c.tenant_id = i.tenant_id \
                           AND c.workspace_id = i.workspace_id \
                           AND c.item_id = i.item_id \
                           AND c.version_id = i.head_id \
                           AND c.source_revision = i.content_revision \
                           AND c.normalizer_rev = $3 \
                           AND c.part = 0 \
                    ) \
                  ORDER BY i.item_id ASC",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &normalizer_rev],
            )
            .map_err(map_pg_err)?;
        Ok(rows
            .iter()
            .map(|r| (ItemId(r.get(0)), VersionId(r.get(1)), Revision(r.get(2))))
            .collect())
    }

    fn count_item_chunks(&mut self, scope: DriveScope, item_id: ItemId) -> Result<u64, DriveError> {
        let count: i64 = self
            .tx
            .query_one(
                "SELECT COUNT(*)::bigint \
                   FROM search_chunks \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &item_id.0],
            )
            .map_err(map_pg_err)?
            .get(0);
        Ok(u64::try_from(count).unwrap_or(0))
    }

    fn lease_outbox_events(
        &mut self,
        scope: DriveScope,
        topic: &str,
        lease_id: Uuid,
        now: UnixTime,
        lease_until: UnixTime,
        limit: u32,
    ) -> Result<Vec<OutboxLeaseRow>, DriveError> {
        let now_f64 = now.secs() as f64;
        let until_f64 = lease_until.secs() as f64;
        let lim = i64::from(limit);
        let rows = self
            .tx
            .query(
                "WITH due AS ( \
                    SELECT event_id \
                      FROM outbox \
                     WHERE tenant_id = $1 \
                       AND workspace_id = $2 \
                       AND topic = $3 \
                       AND done_at IS NULL \
                       AND dead_at IS NULL \
                       AND due_at <= to_timestamp($4::float8) \
                       AND (lease_until IS NULL OR lease_until <= to_timestamp($4::float8)) \
                     ORDER BY due_at ASC, event_id ASC \
                     LIMIT $6 \
                     FOR UPDATE SKIP LOCKED \
                 ) \
                 UPDATE outbox o \
                    SET attempts = o.attempts + 1, \
                        lease_id = $5, \
                        lease_until = to_timestamp($7::float8) \
                   FROM due \
                  WHERE o.tenant_id = $1 \
                    AND o.workspace_id = $2 \
                    AND o.event_id = due.event_id \
                 RETURNING o.event_id, o.topic, o.payload_cipher, o.attempts",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &topic,
                    &now_f64,
                    &lease_id,
                    &lim,
                    &until_f64,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(rows
            .iter()
            .map(|r| OutboxLeaseRow {
                event_id: EventId(r.get(0)),
                topic: r.get(1),
                payload_cipher: r.get(2),
                attempts: r.get(3),
            })
            .collect())
    }

    fn complete_outbox_event(
        &mut self,
        scope: DriveScope,
        event_id: EventId,
        lease_id: Uuid,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let now_f64 = now.secs() as f64;
        self.tx
            .execute(
                "UPDATE outbox \
                    SET done_at = to_timestamp($5::float8), \
                        lease_id = NULL, \
                        lease_until = NULL \
                  WHERE tenant_id = $1 \
                    AND workspace_id = $2 \
                    AND event_id = $3 \
                    AND lease_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &event_id.0,
                    &lease_id,
                    &now_f64,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn retry_outbox_event(
        &mut self,
        scope: DriveScope,
        event_id: EventId,
        lease_id: Uuid,
        next_due_at: UnixTime,
    ) -> Result<(), DriveError> {
        let due_f64 = next_due_at.secs() as f64;
        self.tx
            .execute(
                "UPDATE outbox \
                    SET due_at = to_timestamp($5::float8), \
                        lease_id = NULL, \
                        lease_until = NULL \
                  WHERE tenant_id = $1 \
                    AND workspace_id = $2 \
                    AND event_id = $3 \
                    AND lease_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &event_id.0,
                    &lease_id,
                    &due_f64,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn dead_letter_outbox_event(
        &mut self,
        scope: DriveScope,
        event_id: EventId,
        lease_id: Uuid,
        now: UnixTime,
    ) -> Result<(), DriveError> {
        let now_f64 = now.secs() as f64;
        self.tx
            .execute(
                "UPDATE outbox \
                    SET dead_at = to_timestamp($5::float8), \
                        lease_id = NULL, \
                        lease_until = NULL \
                  WHERE tenant_id = $1 \
                    AND workspace_id = $2 \
                    AND event_id = $3 \
                    AND lease_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &event_id.0,
                    &lease_id,
                    &now_f64,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }
}

impl TemplateTxBackend for PgDriveTx<'_> {
    fn template_list_published(
        &mut self,
        scope: DriveScope,
        category: Option<TemplateCategory>,
        app: Option<ItemKind>,
    ) -> Result<Vec<(TemplateRow, ItemKind)>, DriveError> {
        let cat_s = category.map(|c| c.as_str().to_owned());
        let app_s = app.map(|k| k.as_str().to_owned());
        let rows = self
            .tx
            .query(
                "SELECT t.template_id, t.edition, t.item_id, t.version_id, t.category, \
                        t.title_ar, t.title_en, t.description_ar, t.description_en, \
                        EXTRACT(EPOCH FROM t.published_at)::bigint, \
                        EXTRACT(EPOCH FROM t.retired_at)::bigint, \
                        t.publisher_id, i.kind \
                   FROM templates t \
                   JOIN drive_items i \
                     ON i.tenant_id = t.tenant_id \
                    AND i.workspace_id = t.workspace_id \
                    AND i.item_id = t.item_id \
                  WHERE t.tenant_id = $1 \
                    AND t.workspace_id = $2 \
                    AND t.retired_at IS NULL \
                    AND NOT i.vault \
                    AND i.trashed_at IS NULL \
                    AND ($3::text IS NULL OR t.category = $3) \
                    AND ($4::text IS NULL OR i.kind = $4) \
                  ORDER BY t.published_at DESC, t.template_id ASC, t.edition DESC",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &cat_s, &app_s],
            )
            .map_err(map_pg_err)?;
        rows.iter().map(row_to_template).collect()
    }

    fn template_get(
        &mut self,
        scope: DriveScope,
        template_id: TemplateId,
        edition: i32,
    ) -> Result<Option<(TemplateRow, ItemKind)>, DriveError> {
        let row = self
            .tx
            .query_opt(
                "SELECT t.template_id, t.edition, t.item_id, t.version_id, t.category, \
                        t.title_ar, t.title_en, t.description_ar, t.description_en, \
                        EXTRACT(EPOCH FROM t.published_at)::bigint, \
                        EXTRACT(EPOCH FROM t.retired_at)::bigint, \
                        t.publisher_id, i.kind \
                   FROM templates t \
                   JOIN drive_items i \
                     ON i.tenant_id = t.tenant_id \
                    AND i.workspace_id = t.workspace_id \
                    AND i.item_id = t.item_id \
                  WHERE t.tenant_id = $1 \
                    AND t.workspace_id = $2 \
                    AND t.template_id = $3 \
                    AND t.edition = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &template_id.0,
                    &edition,
                ],
            )
            .map_err(map_pg_err)?;
        row.as_ref().map(row_to_template).transpose()
    }

    fn template_next_edition(
        &mut self,
        scope: DriveScope,
        template_id: TemplateId,
    ) -> Result<i32, DriveError> {
        let next: i32 = self
            .tx
            .query_one(
                "SELECT (COALESCE(MAX(edition), 0) + 1)::integer \
                   FROM templates \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND template_id = $3",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &template_id.0],
            )
            .map_err(map_pg_err)?
            .get(0);
        Ok(next)
    }

    fn template_insert(&mut self, scope: DriveScope, row: &TemplateRow) -> Result<(), DriveError> {
        let cat_s = row.category.as_str();
        let published = row.published_at.secs() as f64;
        self.tx
            .execute(
                "INSERT INTO templates \
                    (tenant_id, workspace_id, template_id, edition, item_id, version_id, \
                     category, title_ar, title_en, description_ar, description_en, \
                     published_at, retired_at, publisher_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, \
                         to_timestamp($12::float8), NULL, $13)",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &row.template_id.0,
                    &row.edition,
                    &row.item_id.0,
                    &row.version_id.0,
                    &cat_s,
                    &row.title_ar,
                    &row.title_en,
                    &row.description_ar,
                    &row.description_en,
                    &published,
                    &row.publisher_id.0,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(())
    }

    fn template_retire(
        &mut self,
        scope: DriveScope,
        template_id: TemplateId,
        edition: i32,
        retired_at: UnixTime,
    ) -> Result<bool, DriveError> {
        let retired = retired_at.secs() as f64;
        let updated = self
            .tx
            .execute(
                "UPDATE templates \
                    SET retired_at = to_timestamp($5::float8) \
                  WHERE tenant_id = $1 \
                    AND workspace_id = $2 \
                    AND template_id = $3 \
                    AND edition = $4 \
                    AND retired_at IS NULL",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &template_id.0,
                    &edition,
                    &retired,
                ],
            )
            .map_err(map_pg_err)?;
        Ok(updated == 1)
    }
}

//! PostgreSQL backend for S06-03 ACL-first search, search chunk indexing and the bilingual
//! Templates Gallery.
//!
//! All queries execute inside [`PgDriveTx`] under the scoped `maktab_drive_app` (or purge)
//! role with `maktab.tenant_id`, `maktab.workspace_id` and `maktab.region` bound via
//! parameterized `set_config(..., true)`.

use super::{map_pg_err, row_to_item, PgDriveTx};
use crate::drive::indexer::SearchChunkRow;
use crate::drive::search::{SearchBatchHit, SearchTxBackend};
use crate::drive::templates::{TemplateRow, TemplateTxBackend};
use crate::drive::{DriveError, DriveItemRow};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{DriveErrorCode, DriveScope, ItemId, ItemKind, Revision, VersionId};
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

/// Core ACL-first search statement: materializes authorized current rows (`permitted`) BEFORE
/// any text matching, scoring, ranking or snippet selection runs.
const ACL_FIRST_SEARCH_SQL: &str = "\
WITH permitted AS MATERIALIZED ( \
    SELECT c.item_id, c.version_id, c.part, c.field, c.locator::text AS locator_json, \
           c.original_text, c.folded, c.ar, c.en \
      FROM search_chunks c \
      JOIN drive_items i \
        USING (tenant_id, workspace_id, item_id) \
     WHERE c.tenant_id = $1 \
       AND c.workspace_id = $2 \
       AND c.item_id = ANY($3::uuid[]) \
       AND c.version_id = i.head_id \
       AND c.source_revision = i.revision \
       AND c.normalizer_rev = $5 \
       AND NOT i.vault \
       AND i.trashed_at IS NULL \
), q AS ( \
    SELECT plainto_tsquery('pg_catalog.arabic', $4) AS a, \
           plainto_tsquery('pg_catalog.english', $4) AS e, \
           CASE WHEN $6::text IS NOT NULL THEN plainto_tsquery('pg_catalog.arabic', $6) ELSE NULL END AS ma, \
           CASE WHEN $7::text IS NOT NULL THEN plainto_tsquery('pg_catalog.english', $7) ELSE NULL END AS me \
), hits AS ( \
    SELECT item_id, version_id, part, field, locator_json, original_text, \
           ((CASE WHEN field = 'title' THEN 2.0 ELSE 1.0 END) * \
            (ts_rank_cd(ar, q.a)::float8 \
             + ts_rank_cd(en, q.e)::float8 \
             + CASE WHEN q.ma IS NOT NULL AND q.me IS NOT NULL \
                    THEN ts_rank_cd(ar, q.ma)::float8 + ts_rank_cd(en, q.me)::float8 \
                    ELSE 0.0 END \
             + public.word_similarity($4, folded)::float8 \
             + CASE WHEN strpos(folded, $4) > 0 THEN 1.0 ELSE 0.0 END))::float8 AS score \
      FROM permitted CROSS JOIN q \
     WHERE ar @@ q.a \
        OR en @@ q.e \
        OR (q.ma IS NOT NULL AND q.me IS NOT NULL AND ar @@ q.ma AND en @@ q.me) \
        OR strpos(folded, $4) > 0 \
        OR (char_length($4) >= 3 AND public.word_similarity($4, folded) >= 0.6) \
) \
SELECT DISTINCT ON (item_id) \
       item_id, version_id, part, field, locator_json, original_text, score \
  FROM hits \
 ORDER BY item_id, score DESC, part ASC";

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
                         original_text, folded, normalizer_rev, source_revision) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7::text::jsonb, $8, $9, $10, $11)",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &chunk.item_id.0,
                        &chunk.version_id.0,
                        &chunk.part,
                        &field_s,
                        &chunk.locator_json,
                        &chunk.original_text,
                        &chunk.folded,
                        &chunk.normalizer_rev,
                        &chunk.source_revision.0,
                    ],
                )
                .map_err(map_pg_err)?;
        }
        Ok(())
    }

    fn list_searchable_candidates(
        &mut self,
        scope: DriveScope,
        app: Option<ItemKind>,
        folder: Option<ItemId>,
    ) -> Result<Vec<DriveItemRow>, DriveError> {
        let app_s = app.map(|k| k.as_str().to_owned());
        let rows = match folder {
            Some(folder_id) => self
                .tx
                .query(
                    "SELECT i.item_id, i.parent_id, i.kind, i.name, i.owner_id, i.boundary, \
                            i.vault, i.head_id, i.doc_epoch, i.revision, \
                            EXTRACT(EPOCH FROM i.trashed_at)::bigint, \
                            EXTRACT(EPOCH FROM i.purge_after)::bigint, \
                            i.legal_hold \
                       FROM item_ancestors ia \
                       JOIN drive_items i \
                         ON i.tenant_id = ia.tenant_id \
                        AND i.workspace_id = ia.workspace_id \
                        AND i.item_id = ia.descendant_id \
                      WHERE ia.tenant_id = $1 \
                        AND ia.workspace_id = $2 \
                        AND ia.ancestor_id = $3 \
                        AND ia.depth > 0 \
                        AND i.kind <> 'folder' \
                        AND NOT i.vault \
                        AND i.head_id IS NOT NULL \
                        AND i.trashed_at IS NULL \
                        AND ($4::text IS NULL OR i.kind = $4) \
                      ORDER BY i.item_id ASC",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &folder_id.0,
                        &app_s,
                    ],
                )
                .map_err(map_pg_err)?,
            None => self
                .tx
                .query(
                    "SELECT item_id, parent_id, kind, name, owner_id, boundary, \
                            vault, head_id, doc_epoch, revision, \
                            EXTRACT(EPOCH FROM trashed_at)::bigint, \
                            EXTRACT(EPOCH FROM purge_after)::bigint, \
                            legal_hold \
                       FROM drive_items \
                      WHERE tenant_id = $1 \
                        AND workspace_id = $2 \
                        AND kind <> 'folder' \
                        AND NOT vault \
                        AND head_id IS NOT NULL \
                        AND trashed_at IS NULL \
                        AND ($3::text IS NULL OR kind = $3) \
                      ORDER BY item_id ASC",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &app_s],
                )
                .map_err(map_pg_err)?,
        };
        rows.iter().map(row_to_item).collect()
    }

    fn search_permitted_batch(
        &mut self,
        scope: DriveScope,
        permitted_ids: &[ItemId],
        folded_query: &str,
        mixed_ar: Option<&str>,
        mixed_en: Option<&str>,
        normalizer_rev: i32,
    ) -> Result<Vec<SearchBatchHit>, DriveError> {
        if permitted_ids.is_empty() {
            return Ok(Vec::new());
        }
        let uuids: Vec<Uuid> = permitted_ids.iter().map(|id| id.0).collect();
        let rows = self
            .tx
            .query(
                ACL_FIRST_SEARCH_SQL,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &uuids,
                    &folded_query,
                    &normalizer_rev,
                    &mixed_ar,
                    &mixed_en,
                ],
            )
            .map_err(map_pg_err)?;

        rows.iter()
            .map(|row| {
                let field_s: String = row.get(3);
                let field = SearchField::from_code(&field_s).ok_or_else(corrupt)?;
                Ok(SearchBatchHit {
                    item_id: ItemId(row.get(0)),
                    version_id: VersionId(row.get(1)),
                    part: row.get(2),
                    field,
                    locator_json: row.get(4),
                    original_text: row.get(5),
                    score: row.get(6),
                })
            })
            .collect()
    }

    fn explain_permitted_batch(
        &mut self,
        scope: DriveScope,
        permitted_ids: &[ItemId],
        folded_query: &str,
        mixed_ar: Option<&str>,
        mixed_en: Option<&str>,
        normalizer_rev: i32,
    ) -> Result<String, DriveError> {
        let uuids: Vec<Uuid> = permitted_ids.iter().map(|id| id.0).collect();
        let explain_sql = format!("EXPLAIN (FORMAT TEXT) {ACL_FIRST_SEARCH_SQL}");
        let rows = self
            .tx
            .query(
                &explain_sql,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &uuids,
                    &folded_query,
                    &normalizer_rev,
                    &mixed_ar,
                    &mixed_en,
                ],
            )
            .map_err(map_pg_err)?;
        let mut plan = String::new();
        for row in rows {
            let line: String = row.get(0);
            plan.push_str(&line);
            plan.push('\n');
        }
        Ok(plan)
    }

    fn list_items_needing_reindex(
        &mut self,
        scope: DriveScope,
        normalizer_rev: i32,
    ) -> Result<Vec<(ItemId, VersionId, Revision)>, DriveError> {
        let rows = self
            .tx
            .query(
                "SELECT i.item_id, i.head_id, i.revision \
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
                           AND c.source_revision = i.revision \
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

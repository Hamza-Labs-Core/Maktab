//! S06-03 PostgreSQL integration, security & isolation tests:
//!
//! 1. Migration ordering, forced RLS, least-privilege roles (`maktab_drive_app` / `purge` /
//!    zero access for `maktab_drive_locator`), `pg_catalog.arabic` + `pg_trgm` verification,
//!    and DB-level Vault / folder / template immutability guards.
//! 2. Bilingual Arabic/English search: alef/hamza/taa-marbuta/yaa/tatweel/tashkeel folding,
//!    Arabic-Indic & Persian digits, Latin case & `ß` expansion, Arabic & English stemming,
//!    typo (`word_similarity >= 0.6`), literal two-digit hits, mixed-script queries, exact
//!    original UTF-8 highlight ranges, and NO fabricated spans on stem-only/fuzzy hits.
//! 3. Sandboxed extraction (hidden/redacted/comment/secret/formula exclusion, `<= 8 KiB`
//!    chunking, part 0 title boost, partial truncation reporting), stale indexing discarded
//!    against newer heads, Trash immediate suppression, Purge chunk removal, rename/restore
//!    re-indexing and normalizer upgrade reindexing.
//! 4. ACL-first isolation & zero leakage: `EXPLAIN (FORMAT JSON)` proves `permitted`
//!    materializes BEFORE matching/scoring; hidden perfect hit never affects permitted weak
//!    hit's score/ranking/snippets/counts; signer-only & link-only sessions denied; org
//!    ceiling enforced through the same `AclAuthority`; mid-page move under `restricted`
//!    rejects stale cursor; multi-batch merging; cross-tenant & sibling-workspace RLS
//!    isolation with reused UUIDs.
//! 5. Bilingual Templates Gallery: curated bilingual seeding (contract, budget, pitch deck,
//!    flowchart), localized listing & gated preview, sanitization stripping source ACLs /
//!    discussions / external refs / signatures / history, fresh document & CRDT identities,
//!    retirement & source revocation stopping preview & clone while keeping existing copies
//!    independent, quota exhaustion (409), idempotent replay & key-reuse conflict (409),
//!    and regional hash-chained audit trail records.
//!
//! Runs against `DATABASE_URL`. With `MAKTAB_REQUIRE_POSTGRES=1` (Linux CI), a missing
//! `DATABASE_URL` fails instead of skipping.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/search_db.rs"]
mod search_db;

use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, AclEpoch, BlobPurpose, DriveErrorCode, ItemKind, TRASH_RETENTION_SECS,
};
use maktab_protocol::search::{
    normalize_for_search, InstantiateTemplateRequest, ListTemplatesQuery, PublishTemplateRequest,
    SearchField, SearchLocator, SearchMatchKind, SearchRequest, SearchTelemetryOutcome,
    TemplateCategory, TemplateId, TemplateLocale, MAX_SEARCH_CHUNK_BYTES,
};
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::HomeRegion;
use maktab_server::clock::Clock;
use maktab_server::drive::acl::{AclSubject, LinkCap, ShareOrgPolicy};
use maktab_server::drive::indexer::{
    BlockVisibility, DefaultSearchAdapter, ExtractableBlock, FrozenVersion, IndexerService, Limits,
    ProjectionDocument, TOPIC_INDEX_VERSION,
};
use maktab_server::drive::pg::{verify_runtime_login_role, PgDriveTx, TemplateProgress};
use maktab_server::drive::search::SearchService;
use maktab_server::drive::templates::CloneEdition;
use maktab_server::drive::trash::RestoreItem;
use maktab_server::drive::tree::{BootstrapWorkspace, DriveTree, MoveItem, RenameItem, Trash};
use maktab_server::drive::DriveDbRole;
use maktab_server::upload::pg::JobResult;
use maktab_server::worker::budgets::ScanResult;
use maktab_server::MIGRATIONS;
use search_db::files::{rels, slide, zip, P, W, X};
use search_db::{actor, scope, SearchWorld};
use serde_json::Value;

#[test]
fn migration_order_and_postgres_rls_and_trigger_invariants() {
    // The exact full list is checked in epic06_02.rs. Here: only what 0610 relies on.
    let ids: Vec<&str> = MIGRATIONS.iter().map(|m| m.id).collect();
    let at = |id: &str| {
        let found: Vec<usize> = (0..ids.len()).filter(|&i| ids[i] == id).collect();
        assert_eq!(found.len(), 1, "{id} is listed exactly once: {ids:?}");
        found[0]
    };
    for id in &ids {
        at(id);
    }
    let search = at("0610_search_templates");
    assert!(at("0605_storage") < search);
    assert!(at("0606_quarantine_audit") < search);

    let Some(w) = SearchWorld::new("catalog") else {
        return;
    };
    let mut su = w.db.connect_superuser();

    // 1. Regional PostgreSQL has Arabic & English Snowball configs and pg_trgm.
    for cfg in ["arabic", "english"] {
        let ok: bool = su
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_ts_config c \
                  JOIN pg_catalog.pg_namespace n ON n.oid = c.cfgnamespace \
                 WHERE n.nspname = 'pg_catalog' AND c.cfgname = $1)",
                &[&cfg],
            )
            .expect("check ts_config")
            .get(0);
        assert!(ok, "missing pg_catalog.{cfg}");
    }
    let has_trgm: bool = su
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_extension e \
               JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace \
              WHERE e.extname = 'pg_trgm' AND n.nspname = 'public')",
            &[],
        )
        .expect("check pg_trgm in public")
        .get(0);
    assert!(has_trgm, "pg_trgm must be installed in public schema");

    // 2. Both search_chunks and templates have ENABLE + FORCE RLS.
    for table in ["search_chunks", "templates"] {
        let row = su
            .query_one(
                "SELECT relrowsecurity, relforcerowsecurity \
                   FROM pg_catalog.pg_class \
                  WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
                &[&table],
            )
            .expect("check rls flags");
        let enabled: bool = row.get(0);
        let forced: bool = row.get(1);
        assert!(enabled && forced, "{table} must enable and force RLS");
    }

    // 3. maktab_drive_locator has ZERO privileges on search_chunks and templates.
    for table in ["search_chunks", "templates"] {
        let has_select: bool = su
            .query_one(
                "SELECT has_table_privilege('maktab_drive_locator', $1, 'SELECT')",
                &[&table],
            )
            .expect("locator priv")
            .get(0);
        assert!(!has_select, "locator must not read {table}");
    }

    // 4. maktab_drive_app has column-scoped UPDATE (retired_at only) on templates and NO UPDATE on search_chunks.
    let app_upd_chunks: bool = su
        .query_one(
            "SELECT has_table_privilege('maktab_drive_app', 'search_chunks', 'UPDATE')",
            &[],
        )
        .expect("app chunks update")
        .get(0);
    assert!(!app_upd_chunks);
    let app_upd_tpl_retired: bool = su
        .query_one(
            "SELECT has_column_privilege('maktab_drive_app', 'templates', 'retired_at', 'UPDATE')",
            &[],
        )
        .expect("app templates retired_at")
        .get(0);
    let app_upd_tpl_title: bool = su
        .query_one(
            "SELECT has_column_privilege('maktab_drive_app', 'templates', 'title_en', 'UPDATE')",
            &[],
        )
        .expect("app templates title_en")
        .get(0);
    assert!(app_upd_tpl_retired);
    assert!(!app_upd_tpl_title);

    // 4b. maktab_drive_purge has NO DELETE privilege on templates (cleaned up via versions FK cascade).
    let purge_del_templates: bool = su
        .query_one(
            "SELECT has_table_privilege('maktab_drive_purge', 'templates', 'DELETE')",
            &[],
        )
        .expect("purge templates delete")
        .get(0);
    assert!(
        !purge_del_templates,
        "maktab_drive_purge must not have DELETE on templates"
    );
    let purge_del_chunks: bool = su
        .query_one(
            "SELECT has_table_privilege('maktab_drive_purge', 'search_chunks', 'DELETE')",
            &[],
        )
        .expect("purge chunks delete")
        .get(0);
    assert!(purge_del_chunks);

    // 5. DB trigger blocks Private Vault item from entering search_chunks directly.
    let vault_folder = w.folder_with_vault(w.root, "خزنة سرية", true);
    let (vault_doc, vault_ver, vault_rev) = w.create_doc(
        vault_folder,
        ItemKind::Nosos,
        "سري للغاية",
        vec![SearchWorld::simple_block(ItemKind::Nosos, "ciphertext")],
        None,
        true,
        false,
    );
    let mut su_tx = su.transaction().expect("su tx");
    let err = su_tx.execute(
        "INSERT INTO search_chunks \
            (tenant_id, workspace_id, item_id, version_id, part, field, locator, \
             original_text, ar_light, folded, normalizer_rev, source_revision) \
         VALUES ($1, $2, $3, $4, 0, 'title', '{\"kind\":\"title\"}'::jsonb, 'x', 'x', 'x', 1, $5)",
        &[
            &w.sc.tenant_id.0,
            &w.sc.workspace_id.0,
            &vault_doc.0,
            &vault_ver.0,
            &vault_rev.0,
        ],
    );
    assert!(err.is_err(), "DB trigger must reject Vault search_chunks");
    let _ = su_tx.rollback();
}

#[test]
fn bilingual_arabic_english_digits_stemming_typo_mixed_script_and_byte_ranges() {
    let Some(w) = SearchWorld::new("bilingual") else {
        return;
    };
    let folder = w.folder(w.root, "المستندات");

    // 1. Arabic variants, harakat, tatweel, Arabic-Indic & Persian digits.
    let (ar_doc, _, _) = w.create_doc(
        folder,
        ItemKind::Nosos,
        "تقرير مُـدِيـر المشروع",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "مراجعة إِدَارَة ١۲ للربع الرابع وخطط أَحْمَد",
        )],
        None,
        false,
        true,
    );
    // 2. Arabic stemming ("المكتبات") + English plurals ("contracts") + German ß ("Straße") + accent ("Café").
    let (en_doc, _, _) = w.create_doc(
        folder,
        ItemKind::Wathaeq,
        "Annual Governance Management",
        vec![SearchWorld::simple_block(
            ItemKind::Wathaeq,
            "All signed contracts for Straße Cafe\u{0301} operations and المكتبات الرقمية",
        )],
        None,
        false,
        true,
    );
    // 3. Mixed Arabic + English document for mixed-script stemming query.
    let (mixed_doc, _, _) = w.create_doc(
        folder,
        ItemKind::Jadawel,
        "جدول العقود المالية",
        vec![SearchWorld::simple_block(
            ItemKind::Jadawel,
            "ملخص بالشركة المعتمدة agreements for fiscal 2026",
        )],
        None,
        false,
        true,
    );

    let run_search = |q: &str| {
        w.app(|tx| {
            w.search.search(
                tx,
                &w.owner,
                &SearchRequest {
                    q: String::from(q),
                    app: None,
                    folder: None,
                    cursor: None,
                    limit: Some(20),
                },
            )
        })
        .expect("search")
    };

    // Normalized Arabic + digits query matches `إِدَارَة ١۲` with exact original byte range!
    let res = run_search("اداره 12");
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.hits[0].item_id, ar_doc);
    assert_eq!(res.hits[0].snippet.match_kind, SearchMatchKind::Literal);
    assert_eq!(res.hits[0].snippet.original_ranges.len(), 1);
    let r = res.hits[0].snippet.original_ranges[0];
    let orig = "مراجعة إِدَارَة ١۲ للربع الرابع وخطط أَحْمَد";
    assert_eq!(&orig[r.start..r.end], "إِدَارَة ١۲");
    // Snippet highlight range also slices exact original spelling inside escaped/isolated text.
    let sr = res.hits[0].snippet.highlight_ranges[0];
    assert_eq!(&res.hits[0].snippet.text[sr.start..sr.end], "إِدَارَة ١۲");

    // Literal two-digit query `"12"` (Arabic-Indic `"١٢"` or Persian `"۱۲"`) finds `إِدَارَة ١۲`!
    let two_digit = run_search("۱۲");
    assert_eq!(two_digit.hits.len(), 1);
    assert_eq!(two_digit.hits[0].item_id, ar_doc);

    // Tatweel + harakat stripped on title ("تقرير مُـدِيـر المشروع" matched via "مدير").
    let tatweel = run_search("مدير");
    assert_eq!(tatweel.hits.len(), 1);
    assert_eq!(tatweel.hits[0].item_id, ar_doc);
    assert_eq!(tatweel.hits[0].field, SearchField::Title);
    assert_eq!(tatweel.hits[0].locator, SearchLocator::Title);

    // English plural/stem ("contract" matches "contracts") -> stem-only hit has NO fabricated highlight span!
    let stem_en = run_search("contract");
    assert!(stem_en.hits.iter().any(|h| h.item_id == en_doc));
    let hit_en = stem_en.hits.iter().find(|h| h.item_id == en_doc).unwrap();
    // "contract" IS a literal prefix of "contracts" (so strpos finds it); test pure stem-only where
    // query is NOT a literal substring ("contracting" -> stems to "contract"!).
    let _ = hit_en;
    let pure_stem_en = run_search("contracting");
    let hit_pure_stem = pure_stem_en
        .hits
        .iter()
        .find(|h| h.item_id == en_doc)
        .expect("English stem match for contracting -> contracts");
    assert_eq!(
        hit_pure_stem.snippet.match_kind,
        SearchMatchKind::StemOrFuzzy
    );
    assert!(
        hit_pure_stem.snippet.original_ranges.is_empty()
            && hit_pure_stem.snippet.highlight_ranges.is_empty(),
        "stem-only hit must not fabricate exact highlight spans"
    );

    // Case folding + German `ß` expansion + composed accent equivalence.
    let ss_res = run_search("STRASSE");
    assert_eq!(ss_res.hits.len(), 1);
    assert_eq!(ss_res.hits[0].item_id, en_doc);
    assert_eq!(ss_res.hits[0].snippet.match_kind, SearchMatchKind::Literal);

    let cafe_res = run_search("CAFÉ");
    assert_eq!(cafe_res.hits.len(), 1);
    assert_eq!(cafe_res.hits[0].item_id, en_doc);

    // Typo tolerance via pg_trgm `strict_word_similarity` ("managment" & "mangment" -> "management").
    let typo_res = run_search("managment");
    assert!(
        typo_res.hits.iter().any(|h| h.item_id == en_doc),
        "trigram typo search should match Management"
    );
    let typo_hit = typo_res.hits.iter().find(|h| h.item_id == en_doc).unwrap();
    assert_eq!(typo_hit.snippet.match_kind, SearchMatchKind::StemOrFuzzy);
    assert!(typo_hit.snippet.original_ranges.is_empty());

    let mangment_res = run_search("mangment");
    assert!(
        mangment_res.hits.iter().any(|h| h.item_id == en_doc),
        "trigram typo search should catch `mangment` -> `Management`"
    );
    assert_eq!(
        mangment_res
            .suggestion
            .as_ref()
            .map(|s| s.query.to_ascii_lowercase()),
        Some(String::from("management")),
        "sparse/fuzzy-only typo query should offer a `Did you mean` suggestion"
    );

    // Mixed-script query combining Arabic + English stemming ("شركة agreement 2026" -> matches "بالشركة ... agreements ... 2026").
    let mixed_res = run_search("شركة agreement 2026");
    assert!(
        mixed_res.hits.iter().any(|h| h.item_id == mixed_doc),
        "mixed-script bilingual query must stem both Arabic and English tokens"
    );
}

#[test]
fn hidden_perfect_hit_never_leaks_into_plan_scores_counts_or_cursors() {
    let Some(w) = SearchWorld::new("acl_isolation") else {
        return;
    };
    let public_folder = w.folder(w.root, "عام");
    let secret_folder = w.folder(w.root, "سري");
    w.app(|tx| {
        w.perms
            .set_boundary(
                tx,
                &w.owner,
                w.op(),
                secret_folder,
                AccessBoundary::Restricted,
            )
            .map(|_| ())
    })
    .expect("restrict secret folder");

    let reader = w.add_member(0xB0B);
    let signer_only = w.add_member(0x516);
    w.grant(
        public_folder,
        AclSubject::User(reader.actor_id),
        ShareRole::Viewer,
        false,
    );

    // Permitted weak match: appears once in body only.
    let (weak_doc, _, _) = w.create_doc(
        public_folder,
        ItemKind::Nosos,
        "ملاحظات عامة",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "ذكر عابر لمصطلح ميزانية في سياق طويل للغاية مع نصوص أخرى كثيرة",
        )],
        None,
        false,
        true,
    );
    w.grant(
        weak_doc,
        AclSubject::User(signer_only.actor_id),
        ShareRole::None,
        true,
    );

    // Measure baseline result for `reader` BEFORE inserting hidden perfect hit.
    let query_req = SearchRequest {
        q: String::from("ميزانية"),
        app: None,
        folder: None,
        cursor: None,
        limit: Some(10),
    };
    let before = w
        .app(|tx| w.search.search(tx, &reader, &query_req))
        .expect("baseline search");
    assert_eq!(before.hits.len(), 1);
    assert_eq!(before.hits[0].item_id, weak_doc);

    // Insert a HIDDEN perfect hit (exact title + repeated body) under the restricted folder.
    let (hidden_doc, _, _) = w.create_doc(
        secret_folder,
        ItemKind::Nosos,
        "ميزانية ميزانية ميزانية",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "ميزانية سرية مطلقة ميزانية ميزانية",
        )],
        None,
        false,
        true,
    );

    // 1. EXPLAIN confirms `permitted_items` CTE materializes before scoring/ranking.
    let plan_text = w
        .app(|tx| w.search.explain_plan(tx, &reader, &query_req))
        .expect("explain plan");
    assert!(
        plan_text.contains("permitted_items"),
        "query plan must materialize the `permitted_items` CTE: {plan_text}"
    );
    assert!(
        plan_text.contains("CTE Scan"),
        "query plan must scan materialized `permitted_items` CTE: {plan_text}"
    );

    // 2. Reader sees ONLY the permitted weak hit; hidden perfect hit never appears or shifts anything.
    let after = w
        .app(|tx| w.search.search(tx, &reader, &query_req))
        .expect("after search");
    assert_eq!(after.hits, before.hits);
    assert!(after.hits.iter().all(|h| h.item_id != hidden_doc));
    assert_eq!(after.next_cursor, None);

    // 3. Owner sees both, with the perfect hit ranked strictly first.
    let owner_res = w
        .app(|tx| w.search.search(tx, &w.owner, &query_req))
        .expect("owner search");
    assert_eq!(owner_res.hits.len(), 2);
    assert_eq!(owner_res.hits[0].item_id, hidden_doc);
    assert_eq!(owner_res.hits[1].item_id, weak_doc);

    // 4. Signer-only user gets zero search hits.
    let signer_res = w
        .app(|tx| w.search.search(tx, &signer_only, &query_req))
        .expect("signer search");
    assert!(signer_res.hits.is_empty());

    // 5. Link-only session is unconditionally rejected through the same ACL matrix.
    let link_err = w
        .search
        .search_as_link(
            weak_doc,
            LinkCap {
                role: ShareRole::Editor,
                tiles_only: false,
                verified_identity: true,
                epoch: AclEpoch(1),
                generation: 1,
            },
        )
        .expect_err("link session cannot search");
    assert_eq!(link_err.code, DriveErrorCode::Forbidden);

    // 6. Moving a second permitted doc under the restricted folder mid-page invalidates the
    //    page-1 cursor so it can NEVER resurrect the moved document.
    let (second_doc, _, second_rev) = w.create_doc(
        public_folder,
        ItemKind::Nosos,
        "ملف ثانٍ عن ميزانية",
        vec![SearchWorld::simple_block(ItemKind::Nosos, "تفاصيل ميزانية")],
        None,
        false,
        true,
    );
    let page1 = w
        .app(|tx| {
            w.search.search(
                tx,
                &reader,
                &SearchRequest {
                    q: String::from("ميزانية"),
                    app: None,
                    folder: None,
                    cursor: None,
                    limit: Some(1),
                },
            )
        })
        .expect("page 1");
    assert_eq!(page1.hits.len(), 1);
    let cursor = page1.next_cursor.expect("page 1 cursor");

    // Move `second_doc` into `secret_folder` (restricted -> bumps acl_epoch!).
    w.app(|tx| {
        w.tree
            .move_item(
                tx,
                MoveItem {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: second_doc,
                    destination_id: secret_folder,
                    expected_revision: second_rev,
                },
            )
            .map(|_| ())
    })
    .expect("move under restricted");

    // Stale cursor from before the move is rejected with 409 Conflict!
    let stale_err = w
        .app(|tx| {
            w.search.search(
                tx,
                &reader,
                &SearchRequest {
                    q: String::from("ميزانية"),
                    app: None,
                    folder: None,
                    cursor: Some(cursor.clone()),
                    limit: Some(1),
                },
            )
        })
        .expect_err("stale cursor rejected");
    assert_eq!(stale_err.code, DriveErrorCode::Conflict);

    // Tampered cursor or cursor bound to wrong actor/query is rejected with 422 InvalidInput!
    let wrong_actor_err = w
        .app(|tx| {
            w.search.search(
                tx,
                &w.owner,
                &SearchRequest {
                    q: String::from("ميزانية"),
                    app: None,
                    folder: None,
                    cursor: Some(cursor),
                    limit: Some(1),
                },
            )
        })
        .expect_err("cursor bound to actor");
    assert_eq!(wrong_actor_err.code, DriveErrorCode::InvalidInput);
}

#[test]
fn org_search_ceiling_and_group_revocation_and_multi_batch_pagination() {
    // Org policy requires at least Editor to search (Viewers blocked by org ceiling!).
    let policy = ShareOrgPolicy {
        search_min_role: Some(ShareRole::Editor),
        ..ShareOrgPolicy::default()
    };
    let Some(w) = SearchWorld::with_policy("org_ceiling", policy) else {
        return;
    };
    let folder = w.folder(w.root, "مشاريع");
    let viewer = w.add_member(0x1111);
    let editor = w.add_member(0x2222);
    let group = w.add_group(0x6001, &[&editor]);
    w.grant(
        folder,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    w.grant(folder, AclSubject::Group(group), ShareRole::Editor, false);

    // Create 5 docs so we also exercise multi-batch merging (`batch_size = 2`).
    for idx in 1..=5 {
        w.create_doc(
            folder,
            ItemKind::Nosos,
            &format!("تقرير المشروع {idx}"),
            vec![SearchWorld::simple_block(
                ItemKind::Nosos,
                &format!("محتوى تقرير المشروع رقم {idx}"),
            )],
            None,
            false,
            true,
        );
    }

    let req = SearchRequest {
        q: String::from("المشروع"),
        app: None,
        folder: Some(folder),
        cursor: None,
        limit: Some(2),
    };

    // Viewer gets zero results because org ceiling requires Editor.
    let viewer_res = w
        .app(|tx| w.search.search(tx, &viewer, &req))
        .expect("viewer search under org ceiling");
    assert!(viewer_res.hits.is_empty());

    // Paginated search (`limit = 2`) for Editor returns all 5 items across 3 pages cleanly!
    let mut seen_ids = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let page = w
            .app(|tx| {
                w.search.search(
                    tx,
                    &editor,
                    &SearchRequest {
                        cursor: cursor.clone(),
                        ..req.clone()
                    },
                )
            })
            .expect("paginated search");
        seen_ids.extend(page.hits.iter().map(|h| h.item_id));
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen_ids.len(), 5);
    seen_ids.sort();
    seen_ids.dedup();
    assert_eq!(seen_ids.len(), 5);

    // Revoke editor from group -> immediately loses all search results.
    w.admin(|tx| {
        maktab_server::drive::acl::IdentityFence::remove_group_member(
            tx,
            &w.authority,
            group,
            editor.actor_id,
        )
        .map(|_| ())
    })
    .expect("remove from group");
    let after_revoke = w
        .app(|tx| {
            w.search.search(
                tx,
                &editor,
                &SearchRequest {
                    folder: None,
                    ..req
                },
            )
        })
        .expect("post-revoke search");
    assert!(after_revoke.hits.is_empty());
}

#[test]
fn extraction_filters_hidden_blocks_stale_indexing_loses_and_trash_purge_work() {
    let Some(w) = SearchWorld::new("indexer_lifecycle") else {
        return;
    };
    let folder = w.folder(w.root, "أرشيف");

    // 1. Extraction excludes hidden, redacted, comment, secret and raw formula source blocks,
    //    splits oversized text into <= 8 KiB UTF-8 chunks, and reports truncation.
    let long_visible = "فقرة طويلة للبحث ".repeat(600); // > 8 KiB UTF-8
    let blocks = vec![
        ExtractableBlock {
            locator: SearchLocator::Jadawel {
                sheet_id: String::from("s1"),
                cell: String::from("A1"),
            },
            text: String::from("250000"),
            visibility: BlockVisibility::Visible,
        },
        ExtractableBlock {
            locator: SearchLocator::Jadawel {
                sheet_id: String::from("s1"),
                cell: String::from("A1"),
            },
            text: String::from("=SUM(SECRET_SHEET!A1:A9)"),
            visibility: BlockVisibility::FormulaSource,
        },
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("hidden-1"),
            },
            text: String::from("HIDDEN_REDACTION_MARKER"),
            visibility: BlockVisibility::PolicyRedacted,
        },
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("comment-1"),
            },
            text: String::from("PRIVATE_COMMENT_MARKER"),
            visibility: BlockVisibility::Comment,
        },
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("secret-1"),
            },
            text: String::from("TOP_SECRET_MARKER"),
            visibility: BlockVisibility::Secret,
        },
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("long-1"),
            },
            text: long_visible,
            visibility: BlockVisibility::Visible,
        },
    ];

    let (doc_id, v1, r1) = w.create_doc(
        folder,
        ItemKind::Jadawel,
        "ميزانية الربع الأول",
        blocks.clone(),
        None,
        false,
        true,
    );

    // Every stored chunk is <= 8 KiB UTF-8, and none contain forbidden markers.
    let mut su = w.db.connect_superuser();
    let chunk_rows = su
        .query(
            "SELECT part, field, octet_length(original_text), original_text \
               FROM search_chunks WHERE item_id = $1 ORDER BY part",
            &[&doc_id.0],
        )
        .expect("query chunks");
    assert!(
        chunk_rows.len() >= 3,
        "long block should split into multiple <=8 KiB chunks"
    );
    assert_eq!(chunk_rows[0].get::<_, i32>(0), 0);
    assert_eq!(chunk_rows[0].get::<_, String>(1), "title");
    for row in &chunk_rows {
        let len: i32 = row.get(2);
        let text: String = row.get(3);
        assert!((len as usize) <= MAX_SEARCH_CHUNK_BYTES);
        for forbidden in [
            "SECRET_SHEET",
            "HIDDEN_REDACTION_MARKER",
            "PRIVATE_COMMENT_MARKER",
            "TOP_SECRET_MARKER",
        ] {
            assert!(!text.contains(forbidden));
        }
    }

    // Truncation test with tight limits reports `Partial`.
    let adapter = DefaultSearchAdapter;
    let extracted = adapter
        .extract_with_status(
            &FrozenVersion {
                item_id: doc_id,
                version_id: v1,
                source_revision: r1,
                kind: ItemKind::Jadawel,
                title: String::from("ميزانية"),
                projection: ProjectionDocument::new(ItemKind::Jadawel, blocks),
            },
            Limits {
                max_chunk_bytes: 256,
                max_body_chunks: 2,
                max_total_bytes: 512,
            },
        )
        .expect("extract truncated");
    assert!(extracted.truncated);
    assert_eq!(extracted.chunks.len(), 3); // title + 2 body chunks

    // 2. Advance head to v2; a delayed stale index publish for v1 MUST be discarded!
    let (v2, r2) = w.commit_version(
        doc_id,
        ItemKind::Jadawel,
        "ميزانية الربع الأول",
        Some(v1),
        vec![SearchWorld::simple_block(
            ItemKind::Jadawel,
            "كلمة النسخة الحديثة فقط",
        )],
        None,
        false,
        true,
    );
    let stale_report = w
        .app(|tx| {
            w.indexer.publish(
                tx,
                w.op(),
                &FrozenVersion {
                    item_id: doc_id,
                    version_id: v1,
                    source_revision: r1,
                    kind: ItemKind::Jadawel,
                    title: String::from("ميزانية الربع الأول"),
                    projection: ProjectionDocument::new(
                        ItemKind::Jadawel,
                        vec![SearchWorld::simple_block(
                            ItemKind::Jadawel,
                            "محتوى قديم متأخر",
                        )],
                    ),
                },
            )
        })
        .expect("stale publish returns discard report");
    assert_eq!(stale_report.outcome, SearchTelemetryOutcome::StaleDiscarded);

    // Search finds ONLY v2 content, NEVER stale v1 content!
    let v2_hits = w
        .app(|tx| {
            w.search.search(
                tx,
                &w.owner,
                &SearchRequest {
                    q: String::from("الحديثة"),
                    app: None,
                    folder: None,
                    cursor: None,
                    limit: Some(10),
                },
            )
        })
        .expect("search v2");
    assert_eq!(v2_hits.hits.len(), 1);
    assert_eq!(v2_hits.hits[0].version_id, v2);

    // 3. Rename queues `drive.index.version`; Trash suppresses immediately; Restore re-queues; Purge deletes chunks!
    let r3 = w
        .app(|tx| {
            w.tree.rename_item(
                tx,
                RenameItem {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: doc_id,
                    new_name: String::from("ميزانية محدثة"),
                    expected_revision: r2,
                },
            )
        })
        .expect("rename");
    let outbox_count: i64 = su
        .query_one(
            "SELECT COUNT(*) FROM outbox WHERE topic = $1",
            &[&TOPIC_INDEX_VERSION],
        )
        .expect("outbox count")
        .get(0);
    assert!(
        outbox_count >= 3,
        "commit v1, commit v2 and rename must enqueue index events"
    );

    // Re-publish for renamed content_revision.
    let _ = r3;
    let content_rev_after_rename = w.content_revision(doc_id);
    w.app(|tx| {
        w.indexer.publish(
            tx,
            w.op(),
            &FrozenVersion {
                item_id: doc_id,
                version_id: v2,
                source_revision: content_rev_after_rename,
                kind: ItemKind::Jadawel,
                title: String::from("ميزانية محدثة"),
                projection: ProjectionDocument::new(
                    ItemKind::Jadawel,
                    vec![SearchWorld::simple_block(
                        ItemKind::Jadawel,
                        "كلمة النسخة الحديثة فقط",
                    )],
                ),
            },
        )
    })
    .expect("index after rename");

    // Normalizer upgrade (`rev = 2`) detects outdated rev 1 items cleanly.
    let indexer_v2 = IndexerService::new(
        w.clock.clone(),
        std::sync::Arc::new(maktab_crypto::OsRandom),
        w.blob_keys.clone(),
    )
    .with_normalizer_rev(2);
    let queued = w
        .app(|tx| indexer_v2.enqueue_normalizer_upgrade(tx))
        .expect("normalizer upgrade");
    assert_eq!(queued, 1);

    // Trash suppresses immediately!
    let _deadline = w
        .app(|tx| {
            w.tree.trash(
                tx,
                Trash {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: doc_id,
                },
            )
        })
        .expect("trash");
    let trashed_hits = w
        .app(|tx| {
            w.search.search(
                tx,
                &w.owner,
                &SearchRequest {
                    q: String::from("الحديثة"),
                    app: None,
                    folder: None,
                    cursor: None,
                    limit: Some(10),
                },
            )
        })
        .expect("search while trashed");
    assert!(
        trashed_hits.hits.is_empty(),
        "trashed item must be suppressed immediately"
    );

    // Restore makes the item immediately searchable again with NO reindex required.
    let _r4 = w
        .app(|tx| {
            w.trash.restore(
                tx,
                RestoreItem {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: doc_id,
                    target_parent_id: None,
                },
            )
        })
        .expect("restore");
    let restored_hits = w
        .app(|tx| {
            w.search.search(
                tx,
                &w.owner,
                &SearchRequest {
                    q: String::from("الحديثة"),
                    app: None,
                    folder: None,
                    cursor: None,
                    limit: Some(10),
                },
            )
        })
        .expect("search after restore");
    assert_eq!(
        restored_hits.hits.len(),
        1,
        "restored item must be immediately searchable without reindexing"
    );

    // Trash again, advance clock past 720h, and purge -> removes search_chunks completely!
    let deadline = w
        .app(|tx| {
            w.tree.trash(
                tx,
                Trash {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: doc_id,
                },
            )
        })
        .expect("trash before purge");
    w.clock
        .set(UnixTime(deadline.unix_time().secs() + TRASH_RETENTION_SECS));
    let report = w
        .purge(|tx| w.trash.purge_due(tx, w.op()))
        .expect("purge due");
    assert_eq!(report.purged_items, 1);

    let remaining_chunks: i64 = su
        .query_one(
            "SELECT COUNT(*) FROM search_chunks WHERE item_id = $1",
            &[&doc_id.0],
        )
        .expect("count chunks after purge")
        .get(0);
    assert_eq!(remaining_chunks, 0, "purge must remove search_chunks");
}

#[test]
fn bilingual_templates_gallery_seed_sanitize_retire_revoke_quota_and_replay() {
    let Some(w) = SearchWorld::new("templates_gallery") else {
        return;
    };
    let tpl_folder = w.folder(w.root, "معرض القوالب");
    let work_folder = w.folder(w.root, "مشاريع الفريق");
    let author = w.add_member(0xA070);
    let viewer_only = w.add_member(0xF1E0);

    // Author can read templates folder and edit work_folder; viewer_only can read both but cannot edit work_folder.
    w.grant(
        tpl_folder,
        AclSubject::User(author.actor_id),
        ShareRole::Viewer,
        false,
    );
    w.grant(
        work_folder,
        AclSubject::User(author.actor_id),
        ShareRole::Editor,
        false,
    );
    w.grant(
        tpl_folder,
        AclSubject::User(viewer_only.actor_id),
        ShareRole::Viewer,
        false,
    );
    w.grant(
        work_folder,
        AclSubject::User(viewer_only.actor_id),
        ShareRole::Viewer,
        false,
    );

    // 1. Seed the 4 curated bilingual examples (contract, budget, pitch deck, flowchart).
    //    They are scanned like any upload, and seeding again changes nothing.
    let first = w
        .seed_step(tpl_folder, TemplateLocale::Ar)
        .expect("begin seeding");
    assert_eq!(first.len(), 4);
    for progress in &first {
        let TemplateProgress::Pending { upload, .. } = progress else {
            panic!("a curated template skipped the scan: {progress:?}");
        };
        w.scan(*upload, ScanResult::Clean);
    }
    let seeded = ready(w.seed_step(tpl_folder, TemplateLocale::Ar));
    assert_eq!(seeded.len(), 4);
    assert_eq!(ready(w.seed_step(tpl_folder, TemplateLocale::Ar)), seeded);

    // List in Arabic and English with category/app filters.
    let ar_list = w
        .app(|tx| {
            w.templates.list(
                tx,
                &author,
                ListTemplatesQuery {
                    locale: TemplateLocale::Ar,
                    category: None,
                    app: None,
                },
            )
        })
        .expect("list ar templates");
    assert_eq!(ar_list.templates.len(), 4);
    assert!(ar_list
        .templates
        .iter()
        .any(|t| t.title == "عقد خدمات مهنية"));

    let en_budget = w
        .app(|tx| {
            w.templates.list(
                tx,
                &author,
                ListTemplatesQuery {
                    locale: TemplateLocale::En,
                    category: Some(TemplateCategory::Budget),
                    app: Some(ItemKind::Jadawel),
                },
            )
        })
        .expect("list en budget");
    assert_eq!(en_budget.templates.len(), 1);
    assert_eq!(en_budget.templates[0].title, "Annual Project Budget");

    // 2. Publish a source document containing discussions, external refs, signatures & secrets ->
    //    preview and clone MUST strip all of them and assign fresh document & CRDT identities!
    let dirty_meta = serde_json::json!({
        "doc_id": "source-old-doc-id",
        "crdt_id": "source-old-crdt-id",
        "title": "Clean Template Body",
        "discussions": [{"thread": "internal negotiation comment"}],
        "comments": ["do not leak this discussion"],
        "external_refs": ["https://internal.corp/secret"],
        "signatures": [{"signer": "CEO"}],
        "acls": [{"user": "secret-admin"}],
        "history": [{"seq": 1}, {"seq": 2}]
    });
    let (src_item, src_ver, _) = w.create_file(
        tpl_folder,
        ItemKind::Nosos,
        "مصدر عقد نظيف",
        vec![
            SearchWorld::simple_block(ItemKind::Nosos, "بند العقد العام للنسخ"),
            ExtractableBlock {
                locator: SearchLocator::Nosos {
                    block_id: String::from("disc-1"),
                },
                text: String::from("SOURCE_DISCUSSION_SECRET"),
                visibility: BlockVisibility::Comment,
            },
        ],
        Some(dirty_meta),
        search_db::files::docx(
            r#"<w:p><w:r><w:t>بند العقد العام للنسخ</w:t></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:t>SOURCE_DISCUSSION_SECRET</w:t></w:r></w:p>"#,
            "",
        ),
    );
    // Add a direct ACL entry on the source item that must NOT leak onto the cloned document!
    let source_only_user = w.add_member(0x5050);
    w.grant(
        src_item,
        AclSubject::User(source_only_user.actor_id),
        ShareRole::Editor,
        false,
    );

    let custom_tpl_id = TemplateId(w.fresh());
    // Non-owner cannot publish (403 Forbidden).
    let non_owner_pub = w
        .app(|tx| {
            w.templates.publish(
                tx,
                &author,
                w.op(),
                src_item,
                &PublishTemplateRequest {
                    template_id: custom_tpl_id,
                    version_id: Some(src_ver),
                    category: TemplateCategory::Contract,
                    title_ar: String::from("عقد مخصص"),
                    title_en: String::from("Custom Contract"),
                    description_ar: String::from("وصف عربي"),
                    description_en: String::from("English description"),
                },
                TemplateLocale::Ar,
            )
        })
        .expect_err("non-owner cannot publish");
    assert_eq!(non_owner_pub.code, DriveErrorCode::Forbidden);

    // Owner publishes edition 1.
    let published = w
        .app(|tx| {
            w.templates.publish(
                tx,
                &w.owner,
                w.op(),
                src_item,
                &PublishTemplateRequest {
                    template_id: custom_tpl_id,
                    version_id: Some(src_ver),
                    category: TemplateCategory::Contract,
                    title_ar: String::from("عقد مخصص"),
                    title_en: String::from("Custom Contract"),
                    description_ar: String::from("وصف عربي"),
                    description_en: String::from("English description"),
                },
                TemplateLocale::Ar,
            )
        })
        .expect("owner publish");
    assert_eq!(published.edition, 1);

    // Preview strips hidden discussion blocks and pins `src_ver`.
    let preview = w
        .app(|tx| {
            w.templates
                .get_edition(tx, &author, custom_tpl_id, 1, TemplateLocale::Ar)
        })
        .expect("preview edition");
    assert_eq!(preview.pinned_version_id, src_ver);
    assert!(preview.preview_excerpt.contains("بند العقد العام للنسخ"));
    assert!(!preview.preview_excerpt.contains("SOURCE_DISCUSSION_SECRET"));

    // Viewer-only on destination folder cannot instantiate (403 Forbidden).
    let viewer_clone_err = w
        .clone_template(&CloneEdition {
            actor: viewer_only,
            op_id: w.op(),
            template_id: custom_tpl_id,
            edition: 1,
            request: InstantiateTemplateRequest {
                folder: work_folder,
                name: String::from("محاولة غير مصرح بها"),
            },
        })
        .expect_err("viewer cannot instantiate into folder");
    assert_eq!(viewer_clone_err.code, DriveErrorCode::Forbidden);

    // 3. Author instantiates with `Idempotency-Key` -> 201 new independent item with fresh IDs!
    let clone_op = w.op();
    let clone_req = CloneEdition {
        actor: author,
        op_id: clone_op,
        template_id: custom_tpl_id,
        edition: 1,
        request: InstantiateTemplateRequest {
            folder: work_folder,
            name: String::from("عقد عميل ٢٠٢٦"),
        },
    };
    let cloned = w.clone_template(&clone_req).expect("instantiate template");
    assert_ne!(cloned.item_id, src_item);
    assert_ne!(cloned.version_id, src_ver);

    // Verify sanitized manifest/snapshot/projection on the cloned doc: fresh doc_id & crdt_id,
    // ZERO discussions/external_refs/signatures/acls/history!
    let cloned_manifest = w
        .app(|tx| {
            w.blobs.read_version_blob(
                tx,
                author.actor_id,
                cloned.item_id,
                cloned.version_id,
                BlobPurpose::Manifest,
            )
        })
        .expect("read cloned manifest");
    let manifest_val: Value =
        serde_json::from_slice(cloned_manifest.expose()).expect("valid json manifest");
    assert_eq!(manifest_val["doc_id"], cloned.item_id.0.to_string());
    assert_ne!(manifest_val["crdt_id"], "source-old-crdt-id");
    for stripped in [
        "discussions",
        "comments",
        "external_refs",
        "signatures",
        "acls",
        "history",
    ] {
        assert!(
            manifest_val.get(stripped).is_none(),
            "cloned manifest must strip `{stripped}`"
        );
    }

    // The file itself was cleaned too, and carries the visible text.
    let cloned_original = w
        .app(|tx| {
            w.blobs.read_version_blob(
                tx,
                author.actor_id,
                cloned.item_id,
                cloned.version_id,
                BlobPurpose::Original,
            )
        })
        .expect("read cloned original");
    let original_text = String::from_utf8_lossy(cloned_original.expose());
    assert!(original_text.contains("بند العقد العام للنسخ"));
    assert!(!original_text.contains("SOURCE_DISCUSSION_SECRET"));

    let cloned_proj = w
        .app(|tx| {
            w.blobs.read_version_blob(
                tx,
                author.actor_id,
                cloned.item_id,
                cloned.version_id,
                BlobPurpose::Projection,
            )
        })
        .expect("read cloned projection");
    let proj_text = String::from_utf8_lossy(cloned_proj.expose());
    assert!(proj_text.contains("بند العقد العام للنسخ"));
    assert!(!proj_text.contains("SOURCE_DISCUSSION_SECRET"));

    // Verify `source_only_user` has ZERO access to the cloned item (source ACLs dropped!).
    let leaked_acl = w.app(|tx| {
        w.blobs.read_version_blob(
            tx,
            source_only_user.actor_id,
            cloned.item_id,
            cloned.version_id,
            BlobPurpose::Projection,
        )
    });
    assert!(
        leaked_acl.is_err(),
        "source ACLs must not carry over to cloned item"
    );

    // 4. Replay the exact same `Idempotency-Key` -> returns identical item_id & version_id
    //    without charging quota twice!
    let used_before: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT used_bytes FROM workspaces WHERE workspace_id = $1",
                &[&w.sc.workspace_id.0],
            )
            .expect("used_bytes")
            .get(0);
    let replayed = w.clone_template(&clone_req).expect("idempotent replay");
    assert_eq!(replayed, cloned);
    let used_after: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT used_bytes FROM workspaces WHERE workspace_id = $1",
                &[&w.sc.workspace_id.0],
            )
            .expect("used_bytes after")
            .get(0);
    assert_eq!(used_before, used_after);

    // Reusing `clone_op` with different input returns 409 IdempotencyConflict!
    let conflict = w
        .clone_template(&CloneEdition {
            actor: author,
            op_id: clone_op,
            template_id: custom_tpl_id,
            edition: 1,
            request: InstantiateTemplateRequest {
                folder: work_folder,
                name: String::from("اسم مختلف"),
            },
        })
        .expect_err("key reuse with different input -> 409");
    assert_eq!(conflict.code, DriveErrorCode::IdempotencyConflict);

    // 5. Retire the template edition -> preview and clone immediately fail (404), while the
    //    existing cloned document remains independent and readable!
    w.app(|tx| w.templates.retire(tx, &w.owner, w.op(), custom_tpl_id, 1))
        .expect("retire edition");
    let retired_preview = w
        .app(|tx| {
            w.templates
                .get_edition(tx, &author, custom_tpl_id, 1, TemplateLocale::Ar)
        })
        .expect_err("retired preview fails");
    assert_eq!(retired_preview.code, DriveErrorCode::NotFound);

    let retired_clone = w
        .clone_template(&CloneEdition {
            actor: author,
            op_id: w.op(),
            template_id: custom_tpl_id,
            edition: 1,
            request: InstantiateTemplateRequest {
                folder: work_folder,
                name: String::from("نسخة بعد التقاعد"),
            },
        })
        .expect_err("retired clone fails");
    assert_eq!(retired_clone.code, DriveErrorCode::NotFound);

    // Existing copy remains completely independent and readable!
    assert!(w
        .app(|tx| {
            w.blobs.read_version_blob(
                tx,
                author.actor_id,
                cloned.item_id,
                cloned.version_id,
                BlobPurpose::Original,
            )
        })
        .is_ok());

    // 6. Revoking source read access stops preview & clone on curated templates too.
    let contract_tpl = seeded[0].template_id;
    w.app(|tx| {
        w.perms
            .delete(
                tx,
                &w.owner,
                w.op(),
                tpl_folder,
                AclSubject::User(author.actor_id),
            )
            .map(|_| ())
    })
    .expect("revoke read on templates folder");
    let revoked_preview = w
        .app(|tx| {
            w.templates
                .get_edition(tx, &author, contract_tpl, 1, TemplateLocale::En)
        })
        .expect_err("revoked source stops preview");
    assert_eq!(revoked_preview.code, DriveErrorCode::NotFound);

    // 7. Verify regional hash-chained audit trail recorded template.publish, template.clone, template.retire.
    let audit_codes: Vec<String> =
        w.db.connect_superuser()
            .query(
                "SELECT event_code FROM drive_audit_events ORDER BY seq ASC",
                &[],
            )
            .expect("audit events")
            .into_iter()
            .map(|r| r.get(0))
            .collect();
    assert!(audit_codes.contains(&String::from("template.publish")));
    assert!(audit_codes.contains(&String::from("template.clone")));
    assert!(audit_codes.contains(&String::from("template.retire")));
}

#[test]
fn template_clone_exhausting_destination_quota_fails_cleanly_with_409() {
    // Tight workspace quota: enough for the template source, NOT enough for cloning it.
    let Some(w) = SearchWorld::with_quota("template_quota", 1200) else {
        return;
    };
    let folder = w.folder(w.root, "قوالب");
    let (src_item, src_ver, _) = w.create_doc(
        folder,
        ItemKind::Nosos,
        "قالب كبير",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            &"نص ".repeat(80),
        )],
        None,
        false,
        false,
    );
    let tpl_id = TemplateId(w.fresh());
    w.app(|tx| {
        w.templates.publish(
            tx,
            &w.owner,
            w.op(),
            src_item,
            &PublishTemplateRequest {
                template_id: tpl_id,
                version_id: Some(src_ver),
                category: TemplateCategory::General,
                title_ar: String::from("قالب"),
                title_en: String::from("Template"),
                description_ar: String::from("وصف"),
                description_en: String::from("Desc"),
            },
            TemplateLocale::En,
        )
    })
    .expect("publish");

    let err = w
        .clone_template(&CloneEdition {
            actor: w.owner,
            op_id: w.op(),
            template_id: tpl_id,
            edition: 1,
            request: InstantiateTemplateRequest {
                folder,
                name: String::from("نسخة تفوق الحصة"),
            },
        })
        .expect_err("quota exhausted");
    assert_eq!(err.code, DriveErrorCode::QuotaExceeded);
    assert_eq!(err.http_status(), 409);
}

#[test]
fn cross_tenant_and_sibling_workspace_rls_isolates_search_chunks_and_templates() {
    let Some(w) = SearchWorld::new("rls_isolation") else {
        return;
    };
    let folder_a = w.folder(w.root, "مجلد أ");
    let (doc_a, ver_a, _) = w.create_doc(
        folder_a,
        ItemKind::Nosos,
        "وثيقة المستأجر الأول",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "كلمة سرية للمستأجر الأول",
        )],
        None,
        false,
        true,
    );
    let tpl_a = TemplateId(w.fresh());
    w.app(|tx| {
        w.templates.publish(
            tx,
            &w.owner,
            w.op(),
            doc_a,
            &PublishTemplateRequest {
                template_id: tpl_a,
                version_id: Some(ver_a),
                category: TemplateCategory::Contract,
                title_ar: String::from("قالب المستأجر الأول"),
                title_en: String::from("Tenant A Template"),
                description_ar: String::from("وصف"),
                description_en: String::from("Desc"),
            },
            TemplateLocale::En,
        )
    })
    .expect("publish in tenant A");

    // Bootstrap a sibling workspace in a DIFFERENT tenant reusing the same root/owner UUIDs!
    let scope_b = scope(0x6300_9999, 0x0000_0301, HomeRegion::MeKsa);
    let owner_b = actor(0xA11CE);
    {
        let (mut admin_c, admin_v) = w.db.connect_admin();
        let mut tx = PgDriveTx::begin(&mut admin_c, &admin_v, scope_b, false).expect("begin B");
        w.tree
            .bootstrap_workspace(
                &mut tx.scoped(),
                BootstrapWorkspace {
                    root_id: w.root,
                    owner_id: owner_b.actor_id,
                    root_name: String::from("Tenant B Root"),
                    quota_bytes: 1024 * 1024,
                    vault: false,
                },
            )
            .expect("bootstrap B");
        maktab_server::drive::acl::IdentityFence::put_member(
            &mut tx.scoped(),
            &w.authority,
            owner_b.actor_id,
            maktab_server::drive::acl::MemberRow {
                standing: maktab_server::drive::acl::Standing::Member,
                active: true,
                expires_at: None,
            },
        )
        .expect("member B");
        tx.commit().expect("commit B");
    }

    // Querying from Tenant B under `maktab_drive_app` with Tenant A's SearchService keys is
    // refused by the workspace key scope guard; with Tenant B's own keys it sees ZERO chunks
    // and ZERO templates from Tenant A!
    let (mut app_b, app_v) = w.db.connect_app();
    let mut tx_b = PgDriveTx::begin(&mut app_b, &app_v, scope_b, true).expect("begin app B");
    let cross_key_err = w
        .search
        .search(
            &mut tx_b.scoped(),
            &owner_b,
            &SearchRequest {
                q: String::from("المستأجر"),
                app: None,
                folder: None,
                cursor: None,
                limit: Some(10),
            },
        )
        .expect_err("workspace-mismatched search keys must be refused");
    assert_eq!(cross_key_err.code, DriveErrorCode::Forbidden);

    let root_b = maktab_crypto::SecretBytes::random(&maktab_crypto::OsRandom, 32).expect("secret");
    let keys_b = maktab_crypto::blob::WorkspaceBlobKeys::derive_from_regional_root(
        scope_b.region,
        scope_b.tenant_id,
        scope_b.workspace_id,
        &root_b,
    )
    .expect("keys B");
    let search_b = SearchService::new(w.authority.clone(), w.clock.clone(), keys_b);
    let res_b = search_b
        .search(
            &mut tx_b.scoped(),
            &owner_b,
            &SearchRequest {
                q: String::from("المستأجر"),
                app: None,
                folder: None,
                cursor: None,
                limit: Some(10),
            },
        )
        .expect("search in tenant B");
    assert!(res_b.hits.is_empty());

    let tpls_b = w
        .templates
        .list(&mut tx_b.scoped(), &owner_b, ListTemplatesQuery::default())
        .expect("templates in tenant B");
    assert!(tpls_b.templates.is_empty());
    tx_b.commit().expect("commit app B");

    // Wrong region scope is rejected before data access!
    let wrong_region_scope = scope(
        w.sc.tenant_id.0.as_u128(),
        w.sc.workspace_id.0.as_u128(),
        HomeRegion::Eu,
    );
    let mut app_r = w.db.connect_app().0;
    let verified_r = verify_runtime_login_role(&mut app_r, DriveDbRole::App).expect("verify");
    let wrong_reg = PgDriveTx::begin(&mut app_r, &verified_r, wrong_region_scope, true);
    assert!(wrong_reg.is_err(), "wrong region must be rejected by RLS");

    // Sanity check normalize_for_search never equals raw un-normalized identity checks.
    assert_ne!("إِدَارَة ١۲", "اداره 12");
    assert_eq!(
        normalize_for_search("إِدَارَة ١۲").0,
        normalize_for_search("اداره 12").0
    );
}

// ---------------------------------------------------------------------------
// Reviewer regression probes & P1/P2/P3 hardening tests
// ---------------------------------------------------------------------------

fn ready<T: std::fmt::Debug, E: std::fmt::Debug>(
    result: Result<Vec<TemplateProgress<T>>, E>,
) -> Vec<T> {
    result
        .expect("every template moves on")
        .into_iter()
        .map(|progress| match progress {
            TemplateProgress::Ready(value) => value,
            pending => panic!("not ready: {pending:?}"),
        })
        .collect()
}

fn search_req(q: &str) -> SearchRequest {
    SearchRequest {
        q: q.into(),
        app: None,
        folder: None,
        cursor: None,
        limit: Some(20),
    }
}

fn owner_hit_ids(w: &SearchWorld, q: &str) -> Vec<maktab_protocol::drive::ItemId> {
    w.app(|tx| w.search.search(tx, &w.owner, &search_req(q)))
        .expect("search")
        .hits
        .into_iter()
        .map(|h| h.item_id)
        .collect()
}

#[test]
fn probe_move_drops_item_from_search() {
    let Some(w) = SearchWorld::new("rv_move") else {
        return;
    };
    let a = w.folder(w.root, "A");
    let b = w.folder(w.root, "B");
    let (doc, _, rev) = w.create_doc(
        a,
        ItemKind::Nosos,
        "Quarterly zebra plan",
        vec![SearchWorld::simple_block(ItemKind::Nosos, "zebra budget")],
        None,
        false,
        true,
    );
    assert!(
        owner_hit_ids(&w, "zebra").contains(&doc),
        "found before move"
    );
    w.app(|tx| {
        w.tree
            .move_item(
                tx,
                MoveItem {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: doc,
                    destination_id: b,
                    expected_revision: rev,
                },
            )
            .map(|_| ())
    })
    .expect("move");
    let after = owner_hit_ids(&w, "zebra");
    assert!(
        after.contains(&doc),
        "owner must still find a doc after a plain move without reindexing"
    );
}

#[test]
fn probe_boundary_on_file_drops_item_for_owner_and_owner_transfer_preserves_search() {
    let Some(w) = SearchWorld::new("rv_bnd") else {
        return;
    };
    let (doc, _, _) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "okapi memo",
        vec![SearchWorld::simple_block(ItemKind::Nosos, "okapi")],
        None,
        false,
        true,
    );
    assert!(owner_hit_ids(&w, "okapi").contains(&doc));
    w.app(|tx| {
        w.perms
            .set_boundary(tx, &w.owner, w.op(), doc, AccessBoundary::Restricted)
            .map(|_| ())
    })
    .expect("restrict");
    let after = owner_hit_ids(&w, "okapi");
    assert!(
        after.contains(&doc),
        "owner must not lose own doc from search after restricting boundary"
    );

    // Ownership transfer bumps drive_items.revision without changing content_revision:
    // the new owner must find the document immediately without reindexing.
    let new_owner = w.add_member(0xBEEF);
    w.grant(
        doc,
        AclSubject::User(new_owner.actor_id),
        ShareRole::Editor,
        false,
    );
    w.app(|tx| {
        w.perms
            .offer_transfer(tx, &w.owner, w.op(), doc, new_owner.actor_id)
            .map(|_| ())
    })
    .expect("offer transfer");
    w.app(|tx| w.perms.accept_transfer(tx, &new_owner, w.op(), doc))
        .expect("accept transfer");
    let new_owner_hits = w
        .app(|tx| w.search.search(tx, &new_owner, &search_req("okapi")))
        .expect("new owner search");
    assert!(
        new_owner_hits.hits.iter().any(|h| h.item_id == doc),
        "new owner must find transferred item immediately without reindexing"
    );
}

#[test]
fn probe_arabic_stem_after_folding() {
    let Some(w) = SearchWorld::new("rv_ar") else {
        return;
    };
    let (doc_school, _, _) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "ملف",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "زرنا مدرستنا أمس",
        )],
        None,
        false,
        true,
    );
    let (doc_admin, _, _) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "تعميم",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "قرار الإدارة العامة للعمليات",
        )],
        None,
        false,
        true,
    );
    let (doc_company, _, _) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "بيان",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "العمل بالشركة مستمر طوال العام",
        )],
        None,
        false,
        true,
    );

    for (query, expected_doc, expect_stem_only, label) in [
        ("المدرسة", doc_school, true, "المدرسة -> مدرستنا"),
        ("إدارة", doc_admin, false, "إدارة -> الإدارة العامة"),
        ("شركة", doc_company, false, "شركة -> بالشركة"),
    ] {
        let res = w
            .app(|tx| w.search.search(tx, &w.owner, &search_req(query)))
            .expect("arabic stem search");
        let hit = res
            .hits
            .iter()
            .find(|h| h.item_id == expected_doc)
            .unwrap_or_else(|| panic!("Arabic stem match lost for {label}"));
        if expect_stem_only {
            assert_eq!(
                hit.snippet.match_kind,
                SearchMatchKind::StemOrFuzzy,
                "stem-only Arabic hit must not claim literal match ({label})"
            );
            assert!(
                hit.snippet.highlight_ranges.is_empty() && hit.snippet.original_ranges.is_empty(),
                "stem-only Arabic hit must never fabricate highlight spans ({label})"
            );
        }
    }
}

#[test]
fn probe_year_typo_flood_short_tokens_real_typos_and_acl_safe_suggestions() {
    let Some(w) = SearchWorld::new("rv_year") else {
        return;
    };
    let pub_folder = w.folder(w.root, "Public");
    let secret_folder = w.folder(w.root, "Secret");
    w.app(|tx| {
        w.perms
            .set_boundary(
                tx,
                &w.owner,
                w.op(),
                secret_folder,
                AccessBoundary::Restricted,
            )
            .map(|_| ())
    })
    .expect("restrict secret folder");

    let reader = w.add_member(0xF00D);
    w.grant(
        pub_folder,
        AclSubject::User(reader.actor_id),
        ShareRole::Viewer,
        false,
    );

    let (d23, _, _) = w.create_doc(
        pub_folder,
        ItemKind::Nosos,
        "Report 2023",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "annual contract figures 2023 import summary",
        )],
        None,
        false,
        true,
    );
    let (mgmt_doc, _, _) = w.create_doc(
        pub_folder,
        ItemKind::Nosos,
        "Operations Guide",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "project management charter and deliverables",
        )],
        None,
        false,
        true,
    );
    // Secret item containing a unique term that reader must NEVER see via hits OR suggestions!
    let (_secret_doc, _, _) = w.create_doc(
        secret_folder,
        ItemKind::Nosos,
        "Confidential Acquisition",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "clandestine acquisition blueprint",
        )],
        None,
        false,
        true,
    );

    // 1. All-digit token "2024" must NEVER fuzzy-match "2023".
    assert!(
        !owner_hit_ids(&w, "2024").contains(&d23),
        "searching 2024 must not return 2023 report"
    );
    assert!(
        !owner_hit_ids(&w, "report 2024").contains(&d23),
        "query with year 2024 must not fuzzy-match 2023"
    );

    // 2. Short token (< 4 chars) "con" must NOT fuzzy-match "contract".
    assert!(
        !owner_hit_ids(&w, "con").contains(&d23),
        "short 3-char token `con` must not flood `contract`"
    );

    // 3. Unrelated words ("report" vs "import") must not false-hit.
    let unrelated = owner_hit_ids(&w, "export");
    assert!(
        !unrelated.contains(&d23),
        "unrelated word `export` must not fuzzy-match `import`/`report`"
    );

    // 4. Real typo ("mangment") MUST match "management" AND offer "Did you mean" suggestion.
    let typo = w
        .app(|tx| w.search.search(tx, &reader, &search_req("mangment")))
        .expect("typo search");
    assert!(
        typo.hits.iter().any(|h| h.item_id == mgmt_doc),
        "real typo `mangment` must match `management`"
    );
    assert_eq!(
        typo.suggestion
            .as_ref()
            .map(|s| s.query.to_ascii_lowercase()),
        Some(String::from("management"))
    );

    // 5. ACL-safe suggestions: a typo near the hidden term ("acquistion") returns a suggestion
    //    for the owner, but NEVER leaks "acquisition" to the unauthorized reader!
    let owner_sug = w
        .app(|tx| w.search.search(tx, &w.owner, &search_req("acquistion")))
        .expect("owner suggestion search");
    assert_eq!(
        owner_sug
            .suggestion
            .as_ref()
            .map(|s| s.query.to_ascii_lowercase()),
        Some(String::from("acquisition"))
    );
    let reader_sug = w
        .app(|tx| w.search.search(tx, &reader, &search_req("acquistion")))
        .expect("reader suggestion search");
    assert!(reader_sug.hits.is_empty());
    assert!(
        reader_sug.suggestion.is_none(),
        "unauthorized item vocabulary must NEVER leak via Did-you-mean suggestions: {:?}",
        reader_sug.suggestion
    );
}

#[test]
fn probe_child_of_trashed_folder_hidden() {
    let Some(w) = SearchWorld::new("rv_trash") else {
        return;
    };
    let f = w.folder(w.root, "F");
    let (doc, _, _) = w.create_doc(
        f,
        ItemKind::Nosos,
        "walrus",
        vec![SearchWorld::simple_block(ItemKind::Nosos, "walrus")],
        None,
        false,
        true,
    );
    w.app(|tx| {
        w.tree
            .trash(
                tx,
                Trash {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: f,
                },
            )
            .map(|_| ())
    })
    .expect("trash folder");
    let r = w
        .app(|tx| w.search.search(tx, &w.owner, &search_req("walrus")))
        .unwrap();
    assert!(!r.hits.iter().any(|h| h.item_id == doc));
    assert!(r.next_cursor.is_none());
}

#[test]
fn probe_sanitizer_fail_open_and_allowlist_ooxml_engines() {
    use maktab_server::drive::templates::{sanitize_template_blob, sanitize_template_bytes};

    // 1. Corrupt non-JSON / fake ZIP MUST be refused (fail closed, never pass through).
    let docx_like = b"PK\x03\x04<w:comment w:author=\"Alice\">fire Bob</w:comment>".to_vec();
    assert!(
        sanitize_template_bytes(ItemKind::Nosos, &docx_like, None, None).is_err(),
        "corrupt/fake non-JSON bytes must be refused"
    );
    assert!(
        sanitize_template_bytes(ItemKind::File, br#"{"blocks":[]}"#, None, None).is_err(),
        "unsupported ItemKind::File must be refused"
    );
    assert!(
        sanitize_template_bytes(ItemKind::Wathaeq, b"%PDF-1.7 raw binary", None, None).is_err(),
        "raw unsanitizable PDF bytes must be refused"
    );

    // 2. JSON allowlist strips author, last_modified_by, tracked_changes, suggestions,
    //    hidden blocks, and blocks missing an explicit `visibility: "visible"`.
    let json = br#"{"author":"Alice","last_modified_by":"Bob","lastModifiedBy":"Eve","core_properties":{"creator":"Alice"},"app_properties":{"company":"Acme"},"tracked_changes":[{"del":"secret"}],"suggestions":["x"],"signatures":["sig"],"external_links":["https://evil.example"],"custom_xml":"<x>pii</x>","blocks":[{"text":"hid","hidden":true},{"text":"no_vis"},{"text":"keep me","visibility":"visible","locator":{"kind":"nosos","block_id":"p1"},"author":"Alice"}]}"#;
    let out = String::from_utf8(
        sanitize_template_bytes(ItemKind::Nosos, json, None, None).expect("sanitize json"),
    )
    .unwrap();
    for leaked in [
        "Alice",
        "Bob",
        "Eve",
        "Acme",
        "secret",
        "suggestions",
        "signatures",
        "evil.example",
        "custom_xml",
        "pii",
        "hid",
        "no_vis",
    ] {
        assert!(!out.contains(leaked), "leaked `{leaked}` in {out}");
    }
    assert!(out.contains("keep me"), "visible block must survive: {out}");

    // 3. Real OOXML .docx allowlist sanitization strips docProps, comments, tracked deletions,
    //    author attributes, vanished runs, external links, customXml and XML signatures.
    let document = format!(
        r#"<w:document {W}><w:body><w:p><w:r><w:t>Public Clause</w:t></w:r><w:del w:author="Alice"><w:r><w:t>SECRET_DELETION</w:t></w:r></w:del><w:ins w:author="Bob"><w:r><w:t> Accepted</w:t></w:r></w:ins><w:r><w:rPr><w:vanish/></w:rPr><w:t>HIDDEN_VANISH</w:t></w:r><w:commentRangeStart w:id="1"/><w:r><w:commentReference w:id="1"/></w:r></w:p></w:body></w:document>"#
    );
    let package_rels = rels(&[
        ("rId1", "officeDocument", "word/document.xml"),
        ("rId2", "extended-properties", "docProps/core.xml"),
        ("rId3", "hyperlink", "https://evil.example"),
    ]);
    let document_rels = rels(&[
        ("rId1", "comments", "comments.xml"),
        ("rId2", "hyperlink", "https://evil.example"),
    ]);
    let docx = zip(&[
        (
            "[Content_Types].xml",
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="a"/><Override PartName="/word/comments.xml" ContentType="b"/><Override PartName="/docProps/core.xml" ContentType="c"/></Types>"#,
        ),
        ("_rels/.rels", package_rels.as_bytes()),
        ("word/_rels/document.xml.rels", document_rels.as_bytes()),
        (
            "docProps/core.xml",
            br#"<cp:coreProperties><dc:creator>Alice</dc:creator><cp:lastModifiedBy>Bob</cp:lastModifiedBy></cp:coreProperties>"#,
        ),
        ("word/comments.xml", br#"<w:comments><w:comment w:author="Alice">fire Bob</w:comment></w:comments>"#),
        ("customXml/item1.xml", br#"<pii>SSN-999-99-9999</pii>"#),
        ("_xmlsignatures/sig1.xml", br#"<Signature>sig-secret</Signature>"#),
        ("word/document.xml", document.as_bytes()),
    ]);
    let clean_docx =
        sanitize_template_bytes(ItemKind::Nosos, &docx, None, None).expect("sanitize docx");
    let clean_docx_str = String::from_utf8_lossy(&clean_docx);
    assert!(clean_docx_str.contains("Public Clause"));
    assert!(clean_docx_str.contains("Accepted"));
    for leaked in [
        "Alice",
        "Bob",
        "fire Bob",
        "SECRET_DELETION",
        "HIDDEN_VANISH",
        "SSN-999-99-9999",
        "sig-secret",
        "evil.example",
        "docProps/core.xml",
        "word/comments.xml",
    ] {
        assert!(
            !clean_docx_str.contains(leaked),
            "docx sanitizer leaked `{leaked}`"
        );
    }

    // 4. Real OOXML .xlsx allowlist drops hidden sheets, comments, externalLinks and docProps.
    let workbook = format!(
        r#"<workbook {X}><sheets><sheet name="Public" sheetId="1" r:id="rId1"/><sheet name="Salaries" sheetId="2" state="veryHidden" r:id="rId2"/></sheets><externalReferences><externalReference r:id="rId9"/></externalReferences></workbook>"#
    );
    let workbook_rels = rels(&[
        ("rId1", "worksheet", "worksheets/sheet1.xml"),
        ("rId2", "worksheet", "worksheets/sheet2.xml"),
        ("rId9", "externalLink", "externalLinks/externalLink1.xml"),
    ]);
    let sheet1 = format!(
        r#"<worksheet {X}><sheetData><row r="1"><c t="str"><v>VisibleBudget</v></c></row><row r="2" hidden="1"><c t="str"><v>HIDDEN_ROW_SECRET</v></c></row></sheetData><hyperlinks><hyperlink ref="A1" r:id="rExt"/></hyperlinks></worksheet>"#
    );
    let sheet2 = format!(
        r#"<worksheet {X}><sheetData><row r="1"><c t="str"><v>EXECUTIVE_COMP_SECRET</v></c></row></sheetData></worksheet>"#
    );
    let sheet1_rels = rels(&[
        ("rExt", "hyperlink", "https://evil.example"),
        ("rId1", "comments", "../comments1.xml"),
    ]);
    let xlsx = zip(&[
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet1_rels.as_bytes(),
        ),
        ("xl/worksheets/sheet2.xml", sheet2.as_bytes()),
        (
            "xl/comments1.xml",
            br#"<comments><text>private note</text></comments>"#,
        ),
        ("docProps/core.xml", br#"<dc:creator>CFO</dc:creator>"#),
    ]);
    let clean_xlsx =
        sanitize_template_bytes(ItemKind::Jadawel, &xlsx, None, None).expect("sanitize xlsx");
    let clean_xlsx_str = String::from_utf8_lossy(&clean_xlsx);
    assert!(clean_xlsx_str.contains("VisibleBudget"));
    for leaked in [
        "Salaries",
        "HIDDEN_ROW_SECRET",
        "EXECUTIVE_COMP_SECRET",
        "private note",
        "CFO",
        "externalLinks",
    ] {
        assert!(
            !clean_xlsx_str.contains(leaked),
            "xlsx sanitizer leaked `{leaked}`"
        );
    }

    // 5. Real OOXML .pptx allowlist drops hidden slides, speaker notes and comments.
    let presentation = format!(
        r#"<p:presentation {P}><p:sldIdLst><p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#
    );
    let presentation_rels = rels(&[
        ("rId1", "slide", "slides/slide1.xml"),
        ("rId2", "slide", "slides/slide2.xml"),
    ]);
    let slide1_rels = rels(&[
        ("rId1", "notesSlide", "../notesSlides/notesSlide1.xml"),
        ("rId2", "comments", "../comments/comment1.xml"),
    ]);
    let slide1 = slide("Public Slide", "", "");
    let slide2 = slide("HIDDEN_SLIDE_SECRET", r#"show="0""#, "");
    let pptx = zip(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        (
            "ppt/_rels/presentation.xml.rels",
            presentation_rels.as_bytes(),
        ),
        ("ppt/slides/slide1.xml", slide1.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide1_rels.as_bytes()),
        ("ppt/slides/slide2.xml", slide2.as_bytes()),
        (
            "ppt/notesSlides/notesSlide1.xml",
            br#"<p:notes><a:t>SPEAKER_NOTES_SECRET</a:t></p:notes>"#,
        ),
        (
            "ppt/comments/comment1.xml",
            br#"<p:cm>COMMENT_SECRET</p:cm>"#,
        ),
    ]);
    let clean_pptx =
        sanitize_template_bytes(ItemKind::Shara2e7, &pptx, None, None).expect("sanitize pptx");
    let clean_pptx_str = String::from_utf8_lossy(&clean_pptx);
    assert!(clean_pptx_str.contains("Public Slide"));
    for leaked in [
        "HIDDEN_SLIDE_SECRET",
        "SPEAKER_NOTES_SECRET",
        "COMMENT_SECRET",
    ] {
        assert!(
            !clean_pptx_str.contains(leaked),
            "pptx sanitizer leaked `{leaked}`"
        );
    }

    // 6. Projection blob fails closed on raw non-JSON bytes (never UTF-8 lossy fallback).
    assert!(sanitize_template_blob(
        ItemKind::Nosos,
        BlobPurpose::Projection,
        b"raw bytes",
        None,
        None
    )
    .is_err());
}

#[test]
fn probe_snippet_fuzz_boundaries() {
    use maktab_protocol::search::{escape_and_isolate_snippet, find_literal_byte_ranges};
    let atoms = [
        "a",
        "B",
        "é",
        "e\u{301}",
        "ß",
        "إِ",
        "دَ",
        "ا",
        "ر",
        "ة",
        "ـ",
        "١",
        "۲",
        "<",
        "&",
        "\"",
        "\u{202E}",
        "\u{2067}",
        "\u{200F}",
        " ",
        "\n",
        "ﻻ",
        "😀",
        "\u{64B}\u{651}",
        "ﷺ",
        "İ",
        "ﬁ",
    ];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let n = (next() % 24) as usize + 1;
        let s: String = (0..n)
            .map(|_| atoms[(next() % atoms.len() as u64) as usize])
            .collect();
        let qn = (next() % 3) as usize + 1;
        let q: String = (0..qn)
            .map(|_| atoms[(next() % atoms.len() as u64) as usize])
            .collect();
        let Some(fq) = maktab_protocol::search::fold_query(&q) else {
            continue;
        };
        let ranges = find_literal_byte_ranges(&s, &fq, 16);
        for r in &ranges {
            assert!(
                s.is_char_boundary(r.start) && s.is_char_boundary(r.end),
                "{s:?} {q:?} {r:?}"
            );
            assert!(r.start < r.end && r.end <= s.len());
        }
        let (out, hr) = escape_and_isolate_snippet(&s, &ranges);
        assert!(!out.contains('<') && !out.contains('>') && !out.contains('"'));
        assert!(
            !out[3..out.len() - 3].contains(['\u{202E}', '\u{2067}', '\u{2068}', '\u{2069}']),
            "{out:?}"
        );
        for r in &hr {
            assert!(
                out.is_char_boundary(r.start) && out.is_char_boundary(r.end),
                "{out:?} {r:?}"
            );
        }
    }
}

#[test]
fn index_worker_processes_outbox_with_no_manual_publish_and_retries_with_backoff() {
    use maktab_server::drive::indexer::{IndexWorker, IndexWorkerConfig};
    let Some(w) = SearchWorld::new("worker") else {
        return;
    };

    // 1. Commit a document with `publish_index = false` (ONLY the outbox event is queued).
    let (doc_id, _v1, _r1) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "تقرير العمل التلقائي",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "بيانات فهرسة تلقائية بدون نشر يدوي",
        )],
        None,
        false,
        false,
    );
    assert!(
        owner_hit_ids(&w, "تلقائية").is_empty(),
        "must not be indexed before worker runs"
    );

    // 2. Run the real `IndexWorker::process_batch` -> becomes searchable with NO manual publish!
    let report = w
        .app(|tx| w.worker.process_batch(tx))
        .expect("worker batch");
    assert_eq!(report.leased, 1);
    assert_eq!(report.published, 1);
    assert_eq!(report.retried, 0);
    assert_eq!(report.dead_lettered, 0);

    let found = owner_hit_ids(&w, "تلقائية");
    assert_eq!(found, vec![doc_id]);

    // 3. Inject an undecryptable/failing `drive.index.version` event -> retries with
    //    exponential backoff and dead-letters after `max_attempts`.
    let failing_event_id = maktab_protocol::drive::EventId(w.fresh());
    let now = w.clock.now();
    let now_f64 = now.secs() as f64;
    let bad_dedupe = vec![0xAAu8; 32];
    let bad_cipher = vec![0xDEu8, 0xAD, 0xBE, 0xEF];
    let mut su = w.db.connect_superuser();
    su.execute(
        "INSERT INTO outbox (tenant_id, workspace_id, event_id, topic, dedupe, payload_cipher, due_at) \
         VALUES ($1, $2, $3, $4, $5, $6, to_timestamp($7::float8))",
        &[
            &w.sc.tenant_id.0,
            &w.sc.workspace_id.0,
            &failing_event_id.0,
            &TOPIC_INDEX_VERSION,
            &bad_dedupe,
            &bad_cipher,
            &now_f64,
        ],
    )
    .expect("enqueue bad event");

    let retry_worker = IndexWorker::new(
        w.indexer.clone(),
        w.blobs.clone(),
        w.clock.clone(),
        std::sync::Arc::new(maktab_crypto::OsRandom),
        w.blob_keys.clone(),
    )
    .with_config(IndexWorkerConfig {
        batch_size: 8,
        lease_secs: 30,
        base_backoff_secs: 10,
        max_backoff_secs: 60,
        max_attempts: 3,
    });

    // Attempt 1 -> retried with +10s backoff (not immediately due).
    let r1 = w
        .app(|tx| retry_worker.process_batch(tx))
        .expect("attempt 1");
    assert_eq!(r1.retried, 1);
    let r1_early = w
        .app(|tx| retry_worker.process_batch(tx))
        .expect("before backoff elapses");
    assert_eq!(r1_early.leased, 0, "backoff must delay next retry");

    // Attempt 2 after +10s -> retried with +20s backoff.
    w.clock.advance(10);
    let r2 = w
        .app(|tx| retry_worker.process_batch(tx))
        .expect("attempt 2");
    assert_eq!(r2.retried, 1);
    w.clock.advance(15);
    assert_eq!(
        w.app(|tx| retry_worker.process_batch(tx)).unwrap().leased,
        0,
        "second backoff (+20s) must still be active at +15s"
    );

    // Attempt 3 after +20s -> dead-lettered!
    w.clock.advance(5);
    let r3 = w
        .app(|tx| retry_worker.process_batch(tx))
        .expect("attempt 3");
    assert_eq!(r3.dead_lettered, 1);

    let dead: bool = su
        .query_one(
            "SELECT dead_at IS NOT NULL FROM outbox WHERE event_id = $1",
            &[&failing_event_id.0],
        )
        .expect("check dead_at")
        .get(0);
    assert!(
        dead,
        "failing event must be dead-lettered after max_attempts"
    );
}

#[test]
fn custom_adapter_cannot_bypass_visibility_filter() {
    use maktab_server::drive::indexer::{Chunk, IndexError, SearchAdapter};

    struct NaiveEchoAdapter;
    impl SearchAdapter for NaiveEchoAdapter {
        fn chunks(
            &self,
            source: &FrozenVersion,
            _limits: Limits,
        ) -> Result<Vec<Chunk>, IndexError> {
            let mut out = vec![Chunk {
                part: 0,
                field: SearchField::Title,
                locator: SearchLocator::Title,
                original_text: source.title.clone(),
                ar_light: String::new(),
                folded: String::new(),
            }];
            for (i, b) in source.projection.blocks.iter().enumerate() {
                out.push(Chunk {
                    part: (i + 1) as i32,
                    field: SearchField::Body,
                    locator: b.locator.clone(),
                    original_text: b.text.clone(),
                    ar_light: String::new(),
                    folded: String::new(),
                });
            }
            Ok(out)
        }
        fn fold(&self, text: &str) -> (String, Vec<(usize, usize)>) {
            normalize_for_search(text)
        }
    }

    let Some(w) = SearchWorld::new("custom_adapter") else {
        return;
    };
    let custom_indexer = IndexerService::new(
        w.clock.clone(),
        std::sync::Arc::new(maktab_crypto::OsRandom),
        w.blob_keys.clone(),
    )
    .with_adapter(std::sync::Arc::new(NaiveEchoAdapter));

    let blocks = vec![
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("v1"),
            },
            text: String::from("VISIBLE_ALPHA_ZEBRA"),
            visibility: BlockVisibility::Visible,
        },
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("h1"),
            },
            text: String::from("QUARTZ_CLANDESTINE_SECRET"),
            visibility: BlockVisibility::Hidden,
        },
        ExtractableBlock {
            locator: SearchLocator::Nosos {
                block_id: String::from("c1"),
            },
            text: String::from("TOPAZ_PRIVATE_COMMENT"),
            visibility: BlockVisibility::Comment,
        },
    ];
    let (doc_id, v1, _) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "Custom Adapter Doc",
        blocks.clone(),
        None,
        false,
        false,
    );
    let crev = w.content_revision(doc_id);
    w.app(|tx| {
        custom_indexer.publish(
            tx,
            w.op(),
            &FrozenVersion {
                item_id: doc_id,
                version_id: v1,
                source_revision: crev,
                kind: ItemKind::Nosos,
                title: String::from("Custom Adapter Doc"),
                projection: ProjectionDocument::new(ItemKind::Nosos, blocks),
            },
        )
    })
    .expect("custom adapter publish");

    assert_eq!(owner_hit_ids(&w, "VISIBLE_ALPHA_ZEBRA"), vec![doc_id]);
    assert!(
        owner_hit_ids(&w, "QUARTZ_CLANDESTINE_SECRET").is_empty(),
        "custom adapter must never see or index hidden blocks"
    );
    assert!(
        owner_hit_ids(&w, "TOPAZ_PRIVATE_COMMENT").is_empty(),
        "custom adapter must never see or index comment blocks"
    );
    let mut su = w.db.connect_superuser();
    let stored: Vec<String> = su
        .query(
            "SELECT original_text FROM search_chunks WHERE item_id = $1",
            &[&doc_id.0],
        )
        .expect("read chunks")
        .into_iter()
        .map(|r| r.get(0))
        .collect();
    assert!(stored
        .iter()
        .all(|t| !t.contains("QUARTZ_CLANDESTINE_SECRET") && !t.contains("TOPAZ_PRIVATE_COMMENT")));
}

#[test]
fn search_uses_gin_indexes_and_purge_cascades_templates_without_delete_grant() {
    let Some(w) = SearchWorld::new("gin_plan") else {
        return;
    };

    // Seed enough rows that PostgreSQL chooses GIN index scans instead of tiny-table seq scan,
    // and publish one item as a template so we also verify purge cascades templates via versions FK.
    let (tpl_doc, tpl_ver, _) = w.create_doc(
        w.root,
        ItemKind::Nosos,
        "needle_unique_plan_token",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "unique_index_probe_term_alpha",
        )],
        None,
        false,
        true,
    );
    let tpl_id = TemplateId(w.fresh());
    w.app(|tx| {
        w.templates.publish(
            tx,
            &w.owner,
            w.op(),
            tpl_doc,
            &PublishTemplateRequest {
                template_id: tpl_id,
                version_id: Some(tpl_ver),
                category: TemplateCategory::General,
                title_ar: String::from("قالب تجريبي"),
                title_en: String::from("Test Template"),
                description_ar: String::from("وصف"),
                description_en: String::from("Description"),
            },
            TemplateLocale::En,
        )
    })
    .expect("publish template");

    // Populate 5,000 filler rows in search_chunks so PostgreSQL planner statistics
    // choose GIN `Bitmap Index Scan` over `Seq Scan`.
    let mut su = w.db.connect_superuser();
    su.execute(
        "INSERT INTO search_chunks \
            (tenant_id, workspace_id, item_id, version_id, part, field, locator, \
             original_text, ar_light, folded, normalizer_rev, source_revision) \
         SELECT $1, $2, $3, $4, g, 'body', '{\"kind\":\"nosos\",\"block_id\":\"f\"}'::jsonb, \
                'filler document paragraph number ' || g, \
                'filler document paragraph number ' || g, \
                'filler document paragraph number ' || g, \
                1, $5 \
           FROM generate_series(10, 5010) AS g",
        &[
            &w.sc.tenant_id.0,
            &w.sc.workspace_id.0,
            &tpl_doc.0,
            &tpl_ver.0,
            &w.content_revision(tpl_doc).0,
        ],
    )
    .expect("bulk insert filler chunks");
    su.batch_execute("VACUUM ANALYZE search_chunks;")
        .expect("vacuum analyze search_chunks");

    // 1. Outer EXPLAIN confirms single-SQL `search_chunks_match` + `permitted_items` CTE barrier.
    let plan = w
        .app(|tx| {
            w.search
                .explain_plan(tx, &w.owner, &search_req("unique_index_probe_term_alpha"))
        })
        .expect("explain gin plan");
    assert!(
        plan.contains("search_chunks_match"),
        "EXPLAIN must invoke scoped GIN-indexed search_chunks_match:\n{plan}"
    );
    assert!(
        plan.contains("permitted_items"),
        "EXPLAIN must materialize permitted_items:\n{plan}"
    );

    // 2. Inner EXPLAIN on the exact `search_chunks_match` query confirms PostgreSQL uses
    //    ALL THREE GIN indexes (`search_ar`, `search_en`, `search_trgm`) via `BitmapOr`
    //    and does NOT fall back to a `Seq Scan on search_chunks`.
    let inner_rows = su
        .query(
            "EXPLAIN (FORMAT TEXT) \
             SELECT c.item_id \
               FROM public.search_chunks c \
              WHERE c.tenant_id = $1 \
                AND c.workspace_id = $2 \
                AND c.normalizer_rev = 1 \
                AND (c.ar @@ plainto_tsquery('pg_catalog.arabic', 'needleword') \
                     OR c.en @@ plainto_tsquery('pg_catalog.english', 'needleword') \
                     OR 'needleword'::text OPERATOR(public.<<%) c.folded)",
            &[&w.sc.tenant_id.0, &w.sc.workspace_id.0],
        )
        .expect("explain inner gin query");
    let inner_plan: String = inner_rows
        .into_iter()
        .map(|r| r.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        inner_plan.contains("search_ar")
            && inner_plan.contains("search_en")
            && inner_plan.contains("search_trgm"),
        "inner query plan must scan all three GIN indexes:\n{inner_plan}"
    );
    assert!(
        !inner_plan.contains("Seq Scan on search_chunks"),
        "inner query plan must not seq-scan search_chunks:\n{inner_plan}"
    );

    // 3. Live `maktab_drive_app` search finds the exact document across 5,000+ chunks.
    let live_hits = owner_hit_ids(&w, "unique_index_probe_term_alpha");
    assert_eq!(live_hits, vec![tpl_doc]);

    // Trash & purge the template source item under `maktab_drive_purge` (which has NO DELETE
    // grant on `templates`) — must succeed and cascade-remove the `templates` row!
    let deadline = w
        .app(|tx| {
            w.tree.trash(
                tx,
                Trash {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: tpl_doc,
                },
            )
        })
        .expect("trash template source");
    w.clock
        .set(UnixTime(deadline.unix_time().secs() + TRASH_RETENTION_SECS));
    let purge_report = w
        .purge(|tx| w.trash.purge_due(tx, w.op()))
        .expect("purge must succeed without DELETE grant on templates");
    assert_eq!(purge_report.purged_items, 1);

    let remaining_tpls: i64 = su
        .query_one(
            "SELECT COUNT(*) FROM templates WHERE template_id = $1",
            &[&tpl_id.0],
        )
        .expect("count templates after purge")
        .get(0);
    assert_eq!(
        remaining_tpls, 0,
        "versions ON DELETE CASCADE must remove template rows on purge"
    );
}

// ---------------------------------------------------------------------------
// Template copies and upload quarantine
// ---------------------------------------------------------------------------

const CLAUSE: &str = "<w:p><w:r><w:t>Clause one</w:t></w:r></w:p>";

/// A published Word template of the owner, in a folder of its own, and a place to copy to.
fn template_to_copy(w: &SearchWorld) -> (TemplateId, maktab_protocol::drive::ItemId) {
    let folder = w.folder(w.root, "قوالب");
    let (item, version, _) = w.create_file(
        folder,
        ItemKind::Nosos,
        "قالب",
        vec![SearchWorld::simple_block(ItemKind::Nosos, "Clause one")],
        None,
        search_db::files::docx(CLAUSE, ""),
    );
    let template_id = TemplateId(w.fresh());
    w.app(|tx| {
        w.templates.publish(
            tx,
            &w.owner,
            w.op(),
            item,
            &PublishTemplateRequest {
                template_id,
                version_id: Some(version),
                category: TemplateCategory::Contract,
                title_ar: String::from("قالب"),
                title_en: String::from("Template"),
                description_ar: String::from("وصف"),
                description_en: String::from("Description"),
            },
            TemplateLocale::En,
        )
    })
    .expect("publish template");
    (template_id, w.folder(w.root, "نسخ"))
}

fn copy_of(
    w: &SearchWorld,
    template_id: TemplateId,
    folder: maktab_protocol::drive::ItemId,
) -> CloneEdition {
    CloneEdition {
        actor: w.owner,
        op_id: w.op(),
        template_id,
        edition: 1,
        request: InstantiateTemplateRequest {
            folder,
            name: String::from("نسخة"),
        },
    }
}

fn pending(
    progress: Result<
        TemplateProgress<maktab_protocol::search::InstantiateTemplateResponse>,
        maktab_server::drive::DriveError,
    >,
) -> (
    maktab_protocol::drive::ItemId,
    maktab_protocol::upload::UploadId,
) {
    match progress.expect("the copy is accepted") {
        TemplateProgress::Pending { item_id, upload } => (item_id, upload),
        ready => panic!("the copy skipped the scan: {ready:?}"),
    }
}

/// Versions, trashed state, used bytes and reserved bytes.
fn footprint(w: &SearchWorld, item: maktab_protocol::drive::ItemId) -> (i64, bool, i64, i64) {
    let row =
        w.db.connect_superuser()
            .query_one(
                "SELECT (SELECT count(*) FROM versions v WHERE v.item_id = i.item_id), \
                    i.trashed_at IS NOT NULL, w.used_bytes, w.reserved_bytes \
               FROM drive_items i JOIN workspaces w USING (tenant_id, workspace_id) \
              WHERE i.item_id = $1",
                &[&item.0],
            )
            .expect("the copy's row");
    (row.get(0), row.get(1), row.get(2), row.get(3))
}

#[test]
fn a_template_copy_has_no_version_until_the_scanner_published_its_original() {
    let Some(w) = SearchWorld::new("tpl_gate") else {
        return;
    };
    let (template_id, folder) = template_to_copy(&w);
    let cmd = copy_of(&w, template_id, folder);
    let (item, upload) = pending(w.clone_step(&cmd));
    let (versions, trashed, used, reserved) = footprint(&w, item);
    assert!(versions == 0 && !trashed && reserved > 0);

    // Asking again neither skips the scan nor starts a second one.
    assert_eq!(pending(w.clone_step(&cmd)), (item, upload));
    assert_eq!(footprint(&w, item), (0, false, used, reserved));

    // The last step alone is refused while the original is unscanned.
    let early = w.app(|tx| w.templates.finish_clone(tx, &cmd));
    assert_eq!(early.unwrap_err().code, DriveErrorCode::Conflict);
    assert_eq!(footprint(&w, item), (0, false, used, reserved));

    // Another request under the same key is refused, and does not disturb the first.
    let mut other = cmd.clone();
    other.request.name = String::from("اسم آخر");
    let refused = w.clone_step(&other).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::IdempotencyConflict);
    assert_eq!(footprint(&w, item), (0, false, used, reserved));

    assert!(matches!(
        w.scan(upload, ScanResult::Clean),
        JobResult::Published { .. }
    ));
    let copy = w.clone_template(&cmd).expect("finish the copy");
    assert_eq!(copy.item_id, item);
    let (versions, trashed, used_after, reserved) = footprint(&w, item);
    assert_eq!((versions, trashed, reserved), (1, false, 0));
    assert!(used_after > used, "the copy is charged");
    // Replaying charges nothing.
    assert_eq!(w.clone_template(&cmd).expect("replay"), copy);
    assert_eq!(footprint(&w, item), (1, false, used_after, 0));

    // A second copy of the same template is scanned again.
    let again = copy_of(&w, template_id, folder);
    let (second, _) = pending(w.clone_step(&again));
    assert_ne!(second, item);
    assert_ne!(w.clone_template(&again).expect("second copy"), copy);
}

#[test]
fn a_template_copy_the_scanner_rejects_leaves_no_version() {
    let Some(w) = SearchWorld::new("tpl_reject") else {
        return;
    };
    let (template_id, folder) = template_to_copy(&w);
    let cmd = copy_of(&w, template_id, folder);
    let (item, upload) = pending(w.clone_step(&cmd));
    assert!(matches!(
        w.scan(upload, ScanResult::Infected),
        JobResult::Rejected(_)
    ));
    for _ in 0..2 {
        let refused = w.clone_step(&cmd).unwrap_err();
        assert_ne!(refused.code, DriveErrorCode::Unavailable);
        let (versions, trashed, ..) = footprint(&w, item);
        assert_eq!(
            (versions, trashed),
            (0, true),
            "only an empty file in Trash"
        );
    }

    // Access taken away while the scan runs: the copy is not finished either.
    let editor = w.add_member(0xED17);
    for target in [w.root, folder] {
        w.grant(
            target,
            AclSubject::User(editor.actor_id),
            ShareRole::Editor,
            false,
        );
    }
    let mut cmd = copy_of(&w, template_id, folder);
    cmd.actor = editor;
    let (item, upload) = pending(w.clone_step(&cmd));
    w.scan(upload, ScanResult::Clean);
    w.app(|tx| w.templates.retire(tx, &w.owner, w.op(), template_id, 1))
        .expect("retire");
    let refused = w.clone_step(&cmd).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::NotFound);
    let (versions, trashed, ..) = footprint(&w, item);
    assert_eq!((versions, trashed), (0, true));
}

#[test]
fn a_template_is_never_copied_into_the_vault_and_the_application_cannot_open_the_gate() {
    let Some(w) = SearchWorld::new("tpl_vault") else {
        return;
    };
    let (template_id, folder) = template_to_copy(&w);
    let vault = w.folder_with_vault(w.root, "خزنة", true);
    let refused = w.clone_step(&copy_of(&w, template_id, vault)).unwrap_err();
    assert_eq!(refused.code, DriveErrorCode::VaultBoundaryViolation);

    let cmd = copy_of(&w, template_id, folder);
    let (item, upload) = pending(w.clone_step(&cmd));
    let (mut client, _) = w.db.connect_app();
    for step in [
        "SELECT public.quarantine_lease($1, 1, $1)",
        "SELECT public.quarantine_complete($1, $1, 'complete', 'none')",
        "UPDATE quarantine_uploads SET state = 'published' WHERE upload_id = $1",
    ] {
        let mut tx = search_db::intake::request_tx(&mut client, w.sc, Some(w.owner.actor_id.0));
        let error = tx.execute(step, &[&upload.0]).expect_err(step);
        assert_eq!(
            error.code(),
            Some(&postgres::error::SqlState::INSUFFICIENT_PRIVILEGE),
            "{step}"
        );
    }

    // Naming the source's published original, as the application role, does not help: it
    // was published for another document.
    let mut tx = search_db::intake::request_tx(&mut client, w.sc, Some(w.owner.actor_id.0));
    let error = tx
        .execute(
            "INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, \
                                   op_id, frontier, kind, original, snapshot, manifest, projection) \
             SELECT v.tenant_id, v.workspace_id, $1, $2, 1, v.author_id, $3, v.frontier, \
                    'template', v.original, v.snapshot, v.manifest, v.projection \
               FROM versions v WHERE v.item_id <> $1 LIMIT 1",
            &[&item.0, &w.fresh(), &cmd.op_id.0],
        )
        .expect_err("an original of another document");
    assert!(error.code().is_some(), "{error}");
    drop(tx);
    assert_eq!(footprint(&w, item).0, 0);
}

#[test]
fn interrupted_seeding_goes_on_and_one_that_ran_out_of_time_starts_again() {
    let Some(w) = SearchWorld::new("tpl_seed") else {
        return;
    };
    let folder = w.folder(w.root, "قوالب");
    let steps = |progress: Vec<TemplateProgress<_>>| -> Vec<_> {
        progress
            .into_iter()
            .map(|step| match step {
                TemplateProgress::Pending { item_id, upload } => (item_id, upload),
                TemplateProgress::Ready(edition) => panic!("ready unscanned: {edition:?}"),
            })
            .collect()
    };
    let first = steps(w.seed_step(folder, TemplateLocale::En).expect("begin"));
    assert_eq!(
        steps(w.seed_step(folder, TemplateLocale::En).expect("again")),
        first
    );
    w.clock.advance(16 * 60);
    let second = steps(w.seed_step(folder, TemplateLocale::En).expect("later"));
    for ((old, _), (new, upload)) in first.iter().zip(&second) {
        assert_ne!(old, new);
        assert_eq!(footprint(&w, *old).0, 0);
        assert!(footprint(&w, *old).1, "the first attempt is in Trash");
        w.scan(*upload, ScanResult::Clean);
    }
    let editions = ready(w.seed_step(folder, TemplateLocale::En));
    assert_eq!(editions.len(), 4);
}

// ---------------------------------------------------------------------------
// Indexing after a restore, jobs that fail alone, and what the lookup may see
// ---------------------------------------------------------------------------

#[test]
fn files_restored_from_trash_are_indexed_again() {
    let Some(w) = SearchWorld::new("restore_index") else {
        return;
    };
    let folder = w.folder(w.root, "outer");
    let inner = w.folder(folder, "inner");
    let doc = |parent, word: &str| {
        let block = SearchWorld::simple_block(ItemKind::Nosos, word);
        w.create_doc(
            parent,
            ItemKind::Nosos,
            word,
            vec![block],
            None,
            false,
            false,
        )
        .0
    };
    let single = doc(w.root, "walrus");
    let nested = doc(inner, "ostrich");
    let apart = doc(inner, "pelican");
    let trash = |item_id| {
        w.app(|tx| {
            w.tree.trash(
                tx,
                Trash {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id,
                },
            )
        })
        .expect("trash");
    };
    let restore = |item_id, target_parent_id| {
        w.app(|tx| {
            w.trash.restore(
                tx,
                RestoreItem {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id,
                    target_parent_id,
                },
            )
        })
        .expect("restore");
    };
    let work = || w.app(|tx| w.worker.process_batch(tx)).expect("worker");

    // `apart` was put in Trash by itself, before the folder around it.
    trash(apart);
    trash(single);
    trash(folder);
    let idle = work();
    assert_eq!((idle.leased, idle.published, idle.discarded), (3, 0, 3));

    restore(single, None);
    restore(folder, None);
    assert_eq!(work().published, 2);
    assert_eq!(owner_hit_ids(&w, "walrus"), vec![single]);
    assert_eq!(owner_hit_ids(&w, "ostrich"), vec![nested]);
    assert!(owner_hit_ids(&w, "pelican").is_empty(), "still in Trash");

    restore(apart, Some(w.root));
    assert_eq!(work().published, 1);
    assert_eq!(owner_hit_ids(&w, "pelican"), vec![apart]);

    // Every restore queues again, although the content never changed.
    trash(folder);
    restore(folder, None);
    assert_eq!(work().published, 1);
    assert_eq!(owner_hit_ids(&w, "ostrich"), vec![nested]);
}

#[test]
fn a_job_with_a_database_error_does_not_undo_the_others() {
    let Some(w) = SearchWorld::new("job_isolation") else {
        return;
    };
    let docs: Vec<_> = ["walrus", "ostrich", "pelican"]
        .into_iter()
        .map(|word| {
            let block = SearchWorld::simple_block(ItemKind::Nosos, word);
            w.create_doc(
                w.root,
                ItemKind::Nosos,
                word,
                vec![block],
                None,
                false,
                false,
            )
            .0
        })
        .collect();
    let mut su = w.db.connect_superuser();
    su.batch_execute(&format!(
        "CREATE FUNCTION fail_one() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF NEW.item_id = '{}' THEN RAISE EXCEPTION 'no'; END IF; RETURN NEW; END $$; \
         CREATE TRIGGER fail_one BEFORE INSERT ON search_chunks \
           FOR EACH ROW EXECUTE FUNCTION fail_one();",
        docs[1].0
    ))
    .expect("break one item");

    let report = w.app(|tx| w.worker.process_batch(tx)).expect("the batch");
    assert_eq!((report.leased, report.published, report.retried), (3, 2, 1));
    assert_eq!(owner_hit_ids(&w, "walrus"), vec![docs[0]]);
    assert_eq!(owner_hit_ids(&w, "pelican"), vec![docs[2]]);
    let attempts = |su: &mut postgres::Client| -> Vec<(i32, bool)> {
        su.query(
            "SELECT attempts, dead_at IS NOT NULL FROM outbox \
              WHERE topic = $1 AND done_at IS NULL",
            &[&TOPIC_INDEX_VERSION],
        )
        .expect("open jobs")
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
    };
    assert_eq!(
        attempts(&mut su),
        vec![(1, false)],
        "the attempt is counted"
    );

    for _ in 0..4 {
        w.clock.advance(400);
        w.app(|tx| w.worker.process_batch(tx)).expect("later pass");
    }
    assert_eq!(attempts(&mut su), vec![(5, true)], "and it ends");
}

#[test]
fn text_of_items_the_caller_may_not_read_is_never_matched() {
    let Some(w) = SearchWorld::new("match_scope") else {
        return;
    };
    let doc = |title: &str| {
        let block = SearchWorld::simple_block(ItemKind::Nosos, "ostrich budget");
        w.create_doc(
            w.root,
            ItemKind::Nosos,
            title,
            vec![block],
            None,
            false,
            true,
        )
        .0
    };
    let (open, hidden) = (doc("open"), doc("hidden"));

    // The lookup itself returns nothing outside the list it is given.
    let (mut client, _) = w.db.connect_app();
    let mut tx = search_db::intake::request_tx(&mut client, w.sc, Some(w.owner.actor_id.0));
    for call in [
        "SELECT DISTINCT item_id FROM search_chunks_match($1, 'ostrich', 'ostrich', 1, true)",
        "SELECT DISTINCT item_id FROM search_chunks_suggest($1, 'ostrich', 1)",
    ] {
        let mut found = |items: Vec<uuid::Uuid>| -> Vec<uuid::Uuid> {
            let rows = tx.query(call, &[&items]).expect(call);
            rows.iter().map(|row| row.get(0)).collect()
        };
        assert_eq!(found(vec![open.0]), vec![open.0], "{call}");
        assert_eq!(found(vec![hidden.0, open.0]).len(), 2, "{call}");
        assert!(found(vec![]).is_empty(), "{call}");
    }
    drop(tx);

    // And the query hands it the permitted items only: they are worked out first.
    let plan = w
        .app(|tx| w.search.explain_plan(tx, &w.owner, &search_req("ostrich")))
        .expect("plan");
    let at = |what: &str| plan.find(what).unwrap_or_else(|| panic!("{what}: {plan}"));
    assert!(
        at("CTE permitted_items") < at("CTE matched_chunks"),
        "{plan}"
    );
}

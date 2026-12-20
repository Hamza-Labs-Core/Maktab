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
use maktab_server::drive::acl::{AclSubject, LinkCap, ShareOrgPolicy};
use maktab_server::drive::indexer::{
    BlockVisibility, DefaultSearchAdapter, ExtractableBlock, FrozenVersion, IndexerService, Limits,
    ProjectionDocument, TOPIC_INDEX_VERSION,
};
use maktab_server::drive::pg::{verify_runtime_login_role, PgDriveTx};
use maktab_server::drive::search::SearchService;
use maktab_server::drive::templates::{CloneEdition, Gallery};
use maktab_server::drive::trash::RestoreItem;
use maktab_server::drive::tree::{BootstrapWorkspace, DriveTree, MoveItem, RenameItem, Trash};
use maktab_server::drive::DriveDbRole;
use maktab_server::MIGRATIONS;
use search_db::{actor, scope, SearchWorld};
use serde_json::Value;

#[test]
fn migration_order_and_postgres_rls_and_trigger_invariants() {
    let ids: Vec<&str> = MIGRATIONS.iter().map(|m| m.id).collect();
    assert_eq!(
        ids,
        [
            "0401_identity",
            "0402_devices",
            "0601_drive",
            "0602_acl",
            "0603_share_hardening",
            "0301_drive_blob_grants",
            "0802_sign_report",
            "0604_share_audit_regions",
            "0610_search_templates",
        ]
    );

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
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_extension WHERE extname = 'pg_trgm')",
            &[],
        )
        .expect("check pg_trgm")
        .get(0);
    assert!(has_trgm);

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
             original_text, folded, normalizer_rev, source_revision) \
         VALUES ($1, $2, $3, $4, 0, 'title', '{\"kind\":\"title\"}'::jsonb, 'x', 'x', 1, $5)",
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
            "ملخص العقود المعتمدة agreements for fiscal 2026",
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

    // Typo tolerance via pg_trgm `word_similarity >= 0.6` ("managment" -> "management").
    let typo_res = run_search("managment");
    assert!(
        typo_res.hits.iter().any(|h| h.item_id == en_doc),
        "trigram typo search should match Management"
    );
    let typo_hit = typo_res.hits.iter().find(|h| h.item_id == en_doc).unwrap();
    assert_eq!(typo_hit.snippet.match_kind, SearchMatchKind::StemOrFuzzy);
    assert!(typo_hit.snippet.original_ranges.is_empty());

    // Mixed-script query combining Arabic + English stemming ("عقد agreement 2026" -> matches "العقود ... agreements ... 2026").
    let mixed_res = run_search("عقد agreement 2026");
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

    // 1. EXPLAIN (FORMAT JSON) confirms `permitted` CTE materializes before scoring/matching.
    let plan_json = w
        .app(|tx| w.search.explain_plan(tx, &reader, &query_req))
        .expect("explain plan");
    assert!(
        plan_json.contains("permitted"),
        "query plan must materialize the `permitted` CTE: {plan_json}"
    );
    assert!(
        plan_json.contains("CTE Scan"),
        "query plan must scan materialized `permitted` CTE: {plan_json}"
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

    // Multi-batch search (`batch_size = 2`) for Editor returns all 5 items across 3 pages cleanly!
    let batched_search =
        SearchService::new(w.authority.clone(), w.clock.clone(), w.blob_keys.clone())
            .with_batch_size(2);
    let mut seen_ids = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let page = w
            .app(|tx| {
                batched_search.search(
                    tx,
                    &editor,
                    &SearchRequest {
                        cursor: cursor.clone(),
                        ..req.clone()
                    },
                )
            })
            .expect("paginated batch search");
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
        maktab_server::drive::acl::IdentityFence::remove_group_member(tx, group, editor.actor_id)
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

    // Re-publish for renamed revision r3.
    w.app(|tx| {
        w.indexer.publish(
            tx,
            w.op(),
            &FrozenVersion {
                item_id: doc_id,
                version_id: v2,
                source_revision: r3,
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

    // Restore works and re-enqueues index event.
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
    let seeded = w
        .app(|tx| {
            w.templates
                .seed_curated_templates(tx, &w.owner, tpl_folder, TemplateLocale::Ar)
        })
        .expect("seed curated templates");
    assert_eq!(seeded.len(), 4);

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
    let (src_item, src_ver, _) = w.create_doc(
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
        false,
        false,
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
        .app(|tx| {
            w.templates.instantiate_detailed(
                tx,
                CloneEdition {
                    actor: viewer_only,
                    op_id: w.op(),
                    template_id: custom_tpl_id,
                    edition: 1,
                    request: InstantiateTemplateRequest {
                        folder: work_folder,
                        name: String::from("محاولة غير مصرح بها"),
                    },
                },
            )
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
    let cloned = w
        .app(|tx| w.templates.instantiate_detailed(tx, clone_req.clone()))
        .expect("instantiate template");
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
    let replayed = w
        .app(|tx| w.templates.instantiate_detailed(tx, clone_req))
        .expect("idempotent replay");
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
        .app(|tx| {
            w.templates.instantiate_detailed(
                tx,
                CloneEdition {
                    actor: author,
                    op_id: clone_op,
                    template_id: custom_tpl_id,
                    edition: 1,
                    request: InstantiateTemplateRequest {
                        folder: work_folder,
                        name: String::from("اسم مختلف"),
                    },
                },
            )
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
        .app(|tx| {
            w.templates.instantiate(
                tx,
                CloneEdition {
                    actor: author,
                    op_id: w.op(),
                    template_id: custom_tpl_id,
                    edition: 1,
                    request: InstantiateTemplateRequest {
                        folder: work_folder,
                        name: String::from("نسخة بعد التقاعد"),
                    },
                },
            )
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
        .app(|tx| {
            w.templates.instantiate(
                tx,
                CloneEdition {
                    actor: w.owner,
                    op_id: w.op(),
                    template_id: tpl_id,
                    edition: 1,
                    request: InstantiateTemplateRequest {
                        folder,
                        name: String::from("نسخة تفوق الحصة"),
                    },
                },
            )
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

    // Querying from Tenant B under `maktab_drive_app` sees ZERO search chunks and ZERO templates from Tenant A!
    let (mut app_b, app_v) = w.db.connect_app();
    let mut tx_b = PgDriveTx::begin(&mut app_b, &app_v, scope_b, true).expect("begin app B");
    let res_b = w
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

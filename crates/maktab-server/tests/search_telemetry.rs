//! Dedicated integration binary for S06-03 search, indexing and template clone telemetry.
//!
//! Runs in its own process so the global subscriber is this test's rotating daily JSON file
//! sink. Drives real `index.publish`, `search.authorize`, `search.rank` and `template.clone`
//! flows with canary queries, filenames, document bodies and template titles (when
//! PostgreSQL is available), plus hostile fields on both S06-03 and non-S06-03 events, and
//! verifies that ZERO canaries reach disk and ONLY allowlisted fields appear.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/search_db.rs"]
mod search_db;

use maktab_protocol::drive::ItemKind;
use maktab_protocol::search::{
    InstantiateTemplateRequest, PublishTemplateRequest, SearchRequest, TemplateCategory,
    TemplateId, TemplateLocale,
};
use maktab_server::drive::templates::CloneEdition;
use maktab_telemetry::TelemetryConfig;
use search_db::SearchWorld;
use serde_json::Value;
use std::fs;

const TITLE_CANARY: &str = "CANARY-DOC-TITLE-9182";
const BODY_CANARY: &str = "CANARY-BODY-SECRET-7361";
const QUERY_CANARY: &str = "CANARY-QUERY-4829";
const TEMPLATE_TITLE_CANARY: &str = "CANARY-TEMPLATE-TITLE-5510";
const FIELD_CANARY: &str = "CANARY_HOSTILE_FIELD_6611";

fn drive_real_services(w: &SearchWorld) {
    let folder = w.folder(w.root, "مجلد القوالب");
    let (doc_id, _, _) = w.create_doc(
        folder,
        ItemKind::Nosos,
        TITLE_CANARY,
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            &format!("{BODY_CANARY} {QUERY_CANARY}"),
        )],
        None,
        false,
        true,
    );

    // Real search flow with query canary.
    let res = w
        .app(|tx| {
            w.search.search(
                tx,
                &w.owner,
                &SearchRequest {
                    q: String::from(QUERY_CANARY),
                    app: None,
                    folder: None,
                    cursor: None,
                    limit: Some(10),
                },
            )
        })
        .expect("search with canary query");
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.hits[0].item_id, doc_id);

    // A template source with a real original, so its copy passes the scanner.
    let (source, ver_id, _) = w.create_file(
        folder,
        ItemKind::Nosos,
        TITLE_CANARY,
        vec![SearchWorld::simple_block(ItemKind::Nosos, BODY_CANARY)],
        None,
        search_db::files::docx(
            &format!("<w:p><w:r><w:t>{BODY_CANARY}</w:t></w:r></w:p>"),
            "",
        ),
    );

    // Real template publish + clone flow with template title canary.
    let tpl_id = TemplateId(w.fresh());
    w.app(|tx| {
        w.templates.publish(
            tx,
            &w.owner,
            w.op(),
            source,
            &PublishTemplateRequest {
                template_id: tpl_id,
                version_id: Some(ver_id),
                category: TemplateCategory::Contract,
                title_ar: format!("قالب {TEMPLATE_TITLE_CANARY}"),
                title_en: String::from(TEMPLATE_TITLE_CANARY),
                description_ar: String::from("وصف قالب"),
                description_en: String::from("Template description"),
            },
            TemplateLocale::Ar,
        )
    })
    .expect("publish template");

    let dest = w.folder(w.root, "الوجهة");
    w.clone_template(&CloneEdition {
        actor: w.owner,
        op_id: w.op(),
        template_id: tpl_id,
        edition: 1,
        request: InstantiateTemplateRequest {
            folder: dest,
            name: format!("نسخة {TITLE_CANARY}"),
        },
    })
    .expect("clone template");
}

#[test]
fn search_and_template_telemetry_allows_only_allowlisted_fields_and_drops_canaries() {
    let dir = tempfile::tempdir().expect("log dir");
    let log_dir = dir.path().join("search");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .expect("init telemetry");

    let world = SearchWorld::new("telemetry");
    let with_database = world.is_some();
    if let Some(ref w) = world {
        drive_real_services(w);
    }
    drop(world);

    // Emit hostile fields on the exact four S06-03 events.
    tracing::info!(
        name: "index.publish",
        region = "me-ksa",
        index_revision = 1u64,
        elapsed_bucket = "lt_16ms",
        outcome = "published",
        title = FIELD_CANARY,
        body = FIELD_CANARY,
        folded = FIELD_CANARY,
    );
    tracing::info!(
        name: "search.authorize",
        region = "me-ksa",
        index_revision = 1u64,
        elapsed_bucket = "lt_16ms",
        outcome = "authorized",
        query = FIELD_CANARY,
        q = FIELD_CANARY,
        cursor = FIELD_CANARY,
    );
    tracing::info!(
        name: "search.rank",
        region = "me-ksa",
        index_revision = 1u64,
        elapsed_bucket = "lt_100ms",
        returned_count = 3u64,
        outcome = "ranked",
        snippet = FIELD_CANARY,
        excluded_count = 99u64,
    );
    tracing::info!(
        name: "template.clone",
        region = "me-ksa",
        elapsed_bucket = "lt_16ms",
        clone_outcome = "cloned",
        template_title = FIELD_CANARY,
        name = FIELD_CANARY,
    );
    // Search-only fields must be dropped on unrelated events.
    tracing::info!(
        name: "other.event",
        region = "me-ksa",
        index_revision = 7u64,
        returned_count = 9u64,
        elapsed_bucket = "lt_16ms",
        clone_outcome = "cloned",
    );

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).expect("read log dir") {
        output.push_str(&fs::read_to_string(entry.expect("entry").path()).expect("read log"));
    }

    for canary in [
        TITLE_CANARY,
        BODY_CANARY,
        QUERY_CANARY,
        TEMPLATE_TITLE_CANARY,
        FIELD_CANARY,
    ] {
        assert!(
            !output.contains(canary),
            "canary `{canary}` leaked into telemetry log"
        );
    }

    const S06_03_EVENTS: [&str; 4] = [
        "index.publish",
        "search.authorize",
        "search.rank",
        "template.clone",
    ];
    const ALLOWED_KEYS: [&str; 16] = [
        "timestamp_ms",
        "level",
        "event",
        "request_id",
        "tenant_id",
        "workspace_id",
        "doc_id",
        "actor_id",
        "op_id",
        "region",
        "duration_ms",
        "index_revision",
        "elapsed_bucket",
        "returned_count",
        "clone_outcome",
        "outcome",
    ];

    let mut seen_events = Vec::new();
    for line in output.lines() {
        let val: Value = serde_json::from_str(line).expect("valid json line");
        let obj = val.as_object().expect("json object");
        let event = val["event"].as_str().unwrap_or_default().to_owned();
        if S06_03_EVENTS.contains(&event.as_str()) {
            for key in obj.keys() {
                assert!(
                    ALLOWED_KEYS.contains(&key.as_str()),
                    "unexpected field `{key}` on `{event}`"
                );
            }
        } else if event == "other.event" {
            for key in [
                "index_revision",
                "returned_count",
                "elapsed_bucket",
                "clone_outcome",
            ] {
                assert!(
                    !obj.contains_key(key),
                    "S06-03 field `{key}` leaked onto unrelated event"
                );
            }
        }
        seen_events.push(event);
    }

    for expected in S06_03_EVENTS {
        assert!(
            seen_events.iter().any(|e| e == expected),
            "missing telemetry event `{expected}`"
        );
    }
    if with_database {
        assert!(seen_events.iter().filter(|e| *e == "index.publish").count() >= 2);
        assert!(
            seen_events
                .iter()
                .filter(|e| *e == "search.authorize")
                .count()
                >= 2
        );
        assert!(seen_events.iter().filter(|e| *e == "search.rank").count() >= 2);
        assert!(
            seen_events
                .iter()
                .filter(|e| *e == "template.clone")
                .count()
                >= 2
        );
    }
}

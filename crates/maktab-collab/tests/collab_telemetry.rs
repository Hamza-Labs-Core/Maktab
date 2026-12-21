//! Dedicated integration binary for S05-01 collaboration telemetry redaction verification.
//!
//! Runs in its own process so no concurrent unsubscribed test threads can race on
//! `tracing-core` static callsite interest registration.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_collab::preservation::inventory::{inventory_source, SandboxBudgets};
use maktab_collab::preservation::projection::{build_export, plan_export, ProjectionRequest};
use maktab_collab::preservation::verify::verify_export;
use maktab_collab::preservation::zip_sandbox::build_zip_archive;
use maktab_protocol::collab::{
    ActionSource, BlobId, Codec, Digest, EntityId, Intent, LocalOrigin, NativeKind, PeerId,
    COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, OperationId, RequestId, TenantId, WorkspaceId,
};
use maktab_telemetry::{RequestContext, TelemetryConfig};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use uuid::Uuid;

fn make_canary(tag: u32) -> String {
    format!("maktab-probe-{tag}-عَقْد")
}

#[test]
fn collab_telemetry_emits_only_allowlisted_fields_and_never_leaks_canaries() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("collab");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();

    // Neutral dynamically constructed sentinels representing user content, native paths,
    // credentials, OTPs, bearer values, share capabilities, and encryption material.
    let canary_a = make_canary(101);
    let canary_path = format!("word/maktab_probe_{}.xml", 102);
    let canary_b = make_canary(103);
    let canary_c = make_canary(104);
    let canary_d = make_canary(105);
    let canary_e = make_canary(106);
    let canary_f = make_canary(107);

    let doc = DocumentId(Uuid::from_u128(0x5555_0001));
    let actor = ActorId(Uuid::from_u128(0xAAAA_0001));
    let ctx = RequestContext {
        request_id: RequestId(Uuid::from_u128(0x1111)),
        region: HomeRegion::MeKsa,
        tenant_id: TenantId(Uuid::from_u128(0x2222)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x3333)),
        doc_id: doc,
        actor_id: actor,
        op_id: OperationId(Uuid::from_u128(0x4444)),
    };
    let _entered = ctx.span().entered();

    // 1. Engine commit, import, and undo carrying sentinel payloads.
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    };
    let mut eng_a = open_engine(
        EngineConfig {
            doc_id: doc,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(10),
            manifest: Digest([0x33; 32]),
        },
        caps,
    )
    .unwrap();
    let mut eng_b = open_engine(
        EngineConfig {
            doc_id: doc,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(20),
            manifest: Digest([0x33; 32]),
        },
        caps,
    )
    .unwrap();

    let node = EntityId(Uuid::from_u128(0xEEEE_0001));
    let o_create = LocalOrigin {
        doc_id: doc,
        account_id: actor,
        peer: PeerId(10),
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Owner,
    };
    let b1 = eng_a
        .transact(
            o_create,
            Intent::CreateNode {
                id: node,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::from([
                    (String::from("field_b"), canary_b.clone()),
                    (String::from("field_c"), canary_c.clone()),
                ]),
            },
        )
        .unwrap();
    eng_b.import(&b1.raw).unwrap();

    let o_text = LocalOrigin {
        action_group: Uuid::from_u128(2),
        ..o_create
    };
    let b2 = eng_a
        .transact(
            o_text,
            Intent::TextInsert {
                target: node,
                pos: 0,
                text: format!("{canary_a} {canary_d} {canary_e} {canary_f}"),
            },
        )
        .unwrap();
    eng_b.import(&b2.raw).unwrap();

    let _b_undo = eng_a
        .undo(LocalOrigin {
            source: ActionSource::Undo,
            action_group: Uuid::from_u128(3),
            ..o_create
        })
        .unwrap();

    // 2. Preservation inventory + verify carrying sentinel path and XML body.
    let xml = format!("<w:document><w:body><w:t>{canary_a}</w:t></w:body></w:document>");
    let zip = build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        ("word/document.xml", xml.as_bytes()),
        (canary_path.as_str(), canary_f.as_bytes()),
    ])
    .unwrap();
    let inv = inventory_source(
        doc,
        BlobId(Uuid::from_u128(0xBBBB_0001)),
        NativeKind::Docx,
        &zip,
        SandboxBudgets::default(),
    )
    .unwrap();
    let req = ProjectionRequest {
        doc_id: doc,
        source_bytes: &zip,
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &inv.baseline_doc,
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
    };
    let plan = plan_export(&req).unwrap();
    let out = build_export(&req, &plan).unwrap();
    verify_export(&req, &plan, &out).unwrap();

    // 3. Emit an explicit genesis event carrying unallowlisted extra fields and confirm
    //    the telemetry layer drops every unallowlisted field and non-code value.
    tracing::info!(
        name: "collab.genesis",
        codec = "loro_v1",
        schema = 1u64,
        epoch = 1u64,
        pending_count = 0u64,
        changed_parts = 0u64,
        outcome = "genesis_committed",
        reason = "none",
        probe_path = canary_path.as_str(),
        probe_a = canary_a.as_str(),
        probe_b = canary_b.as_str(),
        probe_c = canary_c.as_str(),
        probe_d = canary_d.as_str(),
        probe_e = canary_e.as_str(),
        probe_f = canary_f.as_str(),
        "genesis completed"
    );

    // 4. A non-collab event must drop every collab-specific field.
    tracing::info!(
        name: "unrelated.event",
        codec = "loro_v1",
        export_route = "original",
        schema = 1u64,
        epoch = 1u64,
        pending_count = 3u64,
        changed_parts = 2u64,
        outcome = "genesis_committed",
        reason = "wrong_codec",
        "non collab event"
    );

    let mut log_contents = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        log_contents.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }

    let source_digest_hex = inv.manifest.source.sha256.to_hex();
    let canaries = [
        canary_a.as_str(),
        canary_path.as_str(),
        canary_b.as_str(),
        canary_c.as_str(),
        canary_d.as_str(),
        canary_e.as_str(),
        canary_f.as_str(),
        "maktab-probe-",
        source_digest_hex.as_str(),
    ];
    for (idx, canary) in canaries.iter().enumerate() {
        assert!(
            !log_contents.contains(canary),
            "telemetry leaked probe sentinel at index {idx}"
        );
    }

    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "request_id",
        "region",
        "tenant_id",
        "workspace_id",
        "doc_id",
        "actor_id",
        "op_id",
        "codec",
        "schema",
        "epoch",
        "pending_count",
        "changed_parts",
        "export_route",
        "outcome",
        "reason",
        "duration_ms",
    ];
    let mut events = Vec::new();
    let mut saw_unrelated = false;
    for line in log_contents.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        let obj = entry.as_object().unwrap();
        for key in obj.keys() {
            assert!(
                allowed.contains(&key.as_str()),
                "unexpected telemetry field {key}"
            );
        }
        let ev = entry["event"].as_str().unwrap_or_default().to_owned();
        if ev == "unrelated.event" {
            saw_unrelated = true;
            for collab_only in [
                "codec",
                "export_route",
                "schema",
                "epoch",
                "pending_count",
                "changed_parts",
                "outcome",
                "reason",
            ] {
                assert!(
                    !obj.contains_key(collab_only),
                    "non-collab event must drop collab field `{collab_only}`"
                );
            }
        }
        events.push(ev);
    }
    assert!(saw_unrelated, "expected unrelated.event entry in log");

    for required in [
        "collab.genesis",
        "engine.commit",
        "engine.import",
        "engine.undo",
        "preservation.verify",
    ] {
        assert!(
            events.iter().any(|e| e == required),
            "expected telemetry event `{required}`"
        );
    }
}

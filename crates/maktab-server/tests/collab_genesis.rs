//! S05-01 server-side immutable genesis tests (including chaos interruption at every stage).

use maktab_collab::engine::EngineCapabilities;
use maktab_collab::preservation::inventory::{sha256_bytes, SandboxBudgets};
use maktab_collab::preservation::zip_sandbox::build_zip_archive;
use maktab_protocol::collab::{BlobId, Codec, CollabError, NativeKind};
use maktab_protocol::{ActorId, DocumentId, TenantId, WorkspaceId};
use maktab_server::collab::{
    GenesisFailureStage, GenesisImportRequest, GenesisScope, GenesisService, GenesisStore,
    InMemoryGenesisStore,
};
use uuid::Uuid;

fn sample_docx() -> Vec<u8> {
    build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        (
            "word/document.xml",
            b"<w:document><w:body><w:p><w:t>Hello</w:t></w:p></w:body></w:document>",
        ),
    ])
    .unwrap()
}

fn scope(n: u128) -> GenesisScope {
    GenesisScope {
        tenant_id: TenantId(Uuid::from_u128(0x1000 + n)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x2000 + n)),
        doc_id: DocumentId(Uuid::from_u128(0x3000 + n)),
    }
}

#[test]
fn genesis_import_publishes_atomically_and_rejects_partial_or_duplicate_writes() {
    let bytes = sample_docx();
    let digest = sha256_bytes(&bytes);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut svc = GenesisService::new(InMemoryGenesisStore::new(), caps);

    // 1. Interrupt every write boundary -> ZERO partial records published!
    for stage in [
        GenesisFailureStage::SourceWrite,
        GenesisFailureStage::ManifestWrite,
        GenesisFailureStage::CheckpointWrite,
        GenesisFailureStage::ProjectionWrite,
    ] {
        svc.store_mut().fail_stage = Some(stage);
        let res = svc.import_source(GenesisImportRequest {
            scope: scope(1),
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xB1)),
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: digest,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        });
        assert!(res.is_err(), "interrupted {stage:?} must fail");
        assert_eq!(svc.store().record_count(), 0, "no partial publication");
    }

    // 2. Digest mismatch fails before touching store.
    assert!(svc
        .import_source(GenesisImportRequest {
            scope: scope(1),
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xB1)),
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: sha256_bytes(b"wrong"),
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        })
        .is_err());
    assert_eq!(svc.store().record_count(), 0);

    // 3. Clean import succeeds and binds workspace-scoped storage key + manifest digest.
    let published = svc
        .import_source(GenesisImportRequest {
            scope: scope(1),
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xB1)),
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: digest,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        })
        .expect("clean genesis publish");
    assert_eq!(svc.store().record_count(), 1);
    assert!(published
        .storage_key
        .contains(&scope(1).workspace_id.0.to_string()));
    assert_eq!(published.checkpoint.manifest, published.manifest_digest);
    assert!(svc.store().load_genesis(scope(1), 1).unwrap().is_some());
    assert!(svc.store().load_genesis(scope(1), 2).unwrap().is_none());

    // 4. Attempting to overwrite immutable epoch 1 fails closed.
    let dup = svc.import_source(GenesisImportRequest {
        scope: scope(1),
        actor_id: ActorId(Uuid::from_u128(1)),
        blob_id: BlobId(Uuid::from_u128(0xB2)),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: digest,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert!(matches!(dup, Err(CollabError::StaleEpoch { .. })));
}

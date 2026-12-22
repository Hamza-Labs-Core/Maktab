//! S05-01 & S05-02 server-side immutable genesis tests (including chaos interruption at
//! every stage AND enforcement that genesis requires a scanned, published Drive original
//! in the same workspace).

use maktab_collab::engine::EngineCapabilities;
use maktab_collab::preservation::inventory::{sha256_bytes, SandboxBudgets};
use maktab_collab::preservation::zip_sandbox::build_zip_archive;
use maktab_protocol::collab::{BlobId, Codec, CollabError, CorruptInputCode, Digest, NativeKind};
use maktab_protocol::{ActorId, DocumentId, HomeRegion, KeyId, TenantId, WorkspaceId};
use maktab_server::collab::{
    GenesisFailureStage, GenesisImportRequest, GenesisScope, GenesisService, GenesisStore,
    InMemoryGenesisStore, PublishedUploadSource, RoomCipherKey, UploadScanState,
    SEALED_MANIFEST_MARKER_JSON,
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

fn pub_source(n: u128) -> PublishedUploadSource {
    PublishedUploadSource {
        item_id: Uuid::from_u128(0x3000 + n),
        version_seq: 1,
        upload_id: Uuid::from_u128(0x7000 + n),
        final_ref: Digest([0x5a; 32]),
        home_region: HomeRegion::MeKsa,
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
    let mut store = InMemoryGenesisStore::new();
    let sc1 = scope(1);
    let src1 = pub_source(1);
    store.register_published_upload(sc1.tenant_id, sc1.workspace_id, src1);
    let mut svc = GenesisService::new(store, caps);

    // 1. Interrupt every write boundary -> ZERO partial records published!
    for stage in [
        GenesisFailureStage::SourceWrite,
        GenesisFailureStage::ManifestWrite,
        GenesisFailureStage::CheckpointWrite,
        GenesisFailureStage::ProjectionWrite,
    ] {
        svc.store_mut().fail_stage = Some(stage);
        let res = svc.import_source(GenesisImportRequest {
            scope: sc1,
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xB1)),
            published_source: src1,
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
            scope: sc1,
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xB1)),
            published_source: src1,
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
            scope: sc1,
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xB1)),
            published_source: src1,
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
        .contains(&sc1.workspace_id.0.to_string()));
    assert_eq!(published.checkpoint.manifest, published.manifest_digest);
    assert!(svc.store().load_genesis(sc1, 1).unwrap().is_some());
    assert!(svc.store().load_genesis(sc1, 2).unwrap().is_none());

    // 4. Attempting to overwrite immutable epoch 1 fails closed.
    let dup = svc.import_source(GenesisImportRequest {
        scope: sc1,
        actor_id: ActorId(Uuid::from_u128(1)),
        blob_id: BlobId(Uuid::from_u128(0xB2)),
        published_source: src1,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: digest,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert!(matches!(dup, Err(CollabError::StaleEpoch { .. })));
}

#[test]
fn genesis_rejects_quarantined_rejected_unuploaded_and_cross_workspace_sources() {
    let bytes = sample_docx();
    let digest = sha256_bytes(&bytes);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let sc_target = scope(10);
    let sc_other_ws = scope(20);

    let mut store = InMemoryGenesisStore::new();
    let quarantined_src = pub_source(11);
    store.register_upload(
        sc_target.tenant_id,
        sc_target.workspace_id,
        quarantined_src.item_id,
        quarantined_src.upload_id,
        UploadScanState::Quarantined,
    );
    let rejected_src = pub_source(12);
    store.register_upload(
        sc_target.tenant_id,
        sc_target.workspace_id,
        rejected_src.item_id,
        rejected_src.upload_id,
        UploadScanState::Rejected,
    );
    let other_ws_src = pub_source(13);
    store.register_published_upload(
        sc_other_ws.tenant_id,
        sc_other_ws.workspace_id,
        other_ws_src,
    );
    let never_uploaded_src = pub_source(14);

    let mut svc = GenesisService::new(store, caps);
    for (idx, bad_src) in [
        quarantined_src,
        rejected_src,
        never_uploaded_src,
        other_ws_src,
    ]
    .into_iter()
    .enumerate()
    {
        let res = svc.import_source(GenesisImportRequest {
            scope: sc_target,
            actor_id: ActorId(Uuid::from_u128(1)),
            blob_id: BlobId(Uuid::from_u128(0xC0 + idx as u128)),
            published_source: bad_src,
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: digest,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        });
        assert_eq!(res.err(), Some(CollabError::PermissionDenied));
        assert_eq!(svc.store().record_count(), 0);
        assert_eq!(svc.store().source_count(), 0);
    }
}

#[test]
fn genesis_rejects_mismatched_doc_id_and_unauthorized_source_reader() {
    let bytes = sample_docx();
    let digest = sha256_bytes(&bytes);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let sc_doc_x = scope(30);
    let src_item_y = pub_source(31); // item_id != sc_doc_x.doc_id
    let src_item_x = pub_source(30); // item_id == sc_doc_x.doc_id
    let owner = ActorId(Uuid::from_u128(0xAA30));
    let outsider = ActorId(Uuid::from_u128(0xBB30));

    let mut store = InMemoryGenesisStore::new();
    store.register_published_upload(sc_doc_x.tenant_id, sc_doc_x.workspace_id, src_item_y);
    store.register_published_upload(sc_doc_x.tenant_id, sc_doc_x.workspace_id, src_item_x);
    store.set_item_readers(
        sc_doc_x.tenant_id,
        sc_doc_x.workspace_id,
        src_item_x.item_id,
        [owner],
    );

    let mut svc = GenesisService::new(store, caps);

    // 1. Document X cannot be created from source file Y (doc_id != source_item_id).
    let mismatch = svc.import_source(GenesisImportRequest {
        scope: sc_doc_x,
        actor_id: owner,
        blob_id: BlobId(Uuid::from_u128(0xE031)),
        published_source: src_item_y,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: digest,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(mismatch.err(), Some(CollabError::PermissionDenied));
    assert_eq!(svc.store().record_count(), 0);

    // 2. Outsider who cannot read source file X is denied even when doc_id == source_item_id.
    let denied_reader = svc.import_source(GenesisImportRequest {
        scope: sc_doc_x,
        actor_id: outsider,
        blob_id: BlobId(Uuid::from_u128(0xE032)),
        published_source: src_item_x,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: digest,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(denied_reader.err(), Some(CollabError::PermissionDenied));
    assert_eq!(svc.store().record_count(), 0);

    // 3. Authorized reader with matching doc_id == source_item_id succeeds.
    svc.import_source(GenesisImportRequest {
        scope: sc_doc_x,
        actor_id: owner,
        blob_id: BlobId(Uuid::from_u128(0xE033)),
        published_source: src_item_x,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: digest,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    })
    .expect("authorized reader with matching doc_id must succeed");
}

#[test]
fn genesis_seals_checkpoint_and_manifest_rejects_tamper_wrong_scope_key_and_supports_rotation() {
    let body_canary = "CANARY_GENESIS_BODY_تَقْرِير_SECRET_99";
    let part_canary = "CANARY_CUSTOM_PART_NAME_99";
    let doc_xml =
        format!("<w:document><w:body><w:p><w:t>{body_canary}</w:t></w:p></w:body></w:document>");
    let part_path = format!("word/customXml/{part_canary}.xml");
    let bytes = build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        ("word/document.xml", doc_xml.as_bytes()),
        (part_path.as_str(), b"<custom/>"),
    ])
    .unwrap();
    let digest = sha256_bytes(&bytes);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    let k1 = RoomCipherKey::new(
        HomeRegion::MeKsa,
        KeyId(Uuid::from_u128(0xD601)),
        [0x31; 32],
    );
    let k2 = k1.rotate(KeyId(Uuid::from_u128(0xD602)), [0x42; 32]);
    let wrong_key = RoomCipherKey::new(
        HomeRegion::MeKsa,
        KeyId(Uuid::from_u128(0xD601)),
        [0x99; 32],
    );

    let sc = scope(40);
    let src = pub_source(40);
    let mut store = InMemoryGenesisStore::with_cipher_key(k1.clone());
    store.register_published_upload(sc.tenant_id, sc.workspace_id, src);
    let mut svc = GenesisService::new(store, caps);

    let published = svc
        .import_source(GenesisImportRequest {
            scope: sc,
            actor_id: ActorId(Uuid::from_u128(0xA40)),
            blob_id: BlobId(Uuid::from_u128(0xB40)),
            published_source: src,
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: digest,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        })
        .expect("sealed genesis import");

    // 1. Neither the body canary nor the custom part path canary appears in raw stored bytes or marker.
    let (raw_cp, raw_manifest, marker) = svc.store().raw_stored_bytes(sc, 1).unwrap();
    assert_eq!(marker, SEALED_MANIFEST_MARKER_JSON);
    assert!(raw_cp.starts_with(b"\x87dMKS1"));
    assert!(raw_manifest.starts_with(b"\x87dMKS1"));
    assert!(
        !raw_cp
            .windows(body_canary.len())
            .any(|w| w == body_canary.as_bytes()),
        "sealed genesis checkpoint leaked document text"
    );
    assert!(
        !raw_manifest
            .windows(part_canary.len())
            .any(|w| w == part_canary.as_bytes()),
        "sealed manifest leaked custom part path"
    );
    assert!(!marker.contains(part_canary));

    // 2. Clean load succeeds and matches published snapshot + manifest.
    let loaded = svc.store().load_genesis(sc, 1).unwrap().unwrap();
    assert_eq!(loaded.checkpoint.snapshot, published.checkpoint.snapshot);
    assert_eq!(loaded.manifest, published.manifest);

    // 3. Reads still succeed after workspace DEK rotation (k2 retains k1).
    svc.store_mut().rotate_cipher_key(k2.clone());
    let loaded_rot = svc.store().load_genesis(sc, 1).unwrap().unwrap();
    assert_eq!(
        loaded_rot.checkpoint.snapshot,
        published.checkpoint.snapshot
    );

    // 4. Wrong key fails closed.
    svc.store_mut().replace_cipher_key(wrong_key);
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
    svc.store_mut().rotate_cipher_key(k2);

    // 5. Cross-doc and cross-epoch substitution fails closed (AAD binding).
    let wrong_doc = scope(41);
    svc.store_mut().transplant_row(sc, 1, wrong_doc, 1);
    assert_eq!(
        svc.store().load_genesis(wrong_doc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
    svc.store_mut().transplant_row(sc, 1, sc, 2);
    assert_eq!(
        svc.store().load_genesis(sc, 2).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );

    // 6. Tampering either checkpoint or manifest ciphertext fails closed.
    svc.store_mut().tamper_manifest_bytes(sc, 1);
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
    svc.store_mut().tamper_manifest_bytes(sc, 1); // undo bit flip
    svc.store_mut().tamper_checkpoint_bytes(sc, 1);
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );

    // 7. Legacy pre-existing unsealed plaintext row (NULL dek_id) fails closed, never silently read.
    svc.store_mut()
        .inject_legacy_plaintext_row(sc, 1, published.checkpoint.snapshot);
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
}

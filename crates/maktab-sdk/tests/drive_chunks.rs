//! End-to-end Rust SDK `MKS1` chunked streaming tests (`S03-01` + `S06-01`):
//! - 64 MiB (16 x 4 MiB) `MKS1` encrypted download verifying every chunk's AES-256-GCM tag
//!   against `CBOR([H, index])` before emitting plaintext, bounded `<= 4 MiB` range requests,
//!   required full-object SHA-256 verification, staged sink discard on mismatch, transient 503
//!   retry with fresh grant, and zero object bytes in API authorization requests/responses.
//! - Real two-phase `MKS1` upload -> finalize (Worker assembles `workspaces/{ws}/blobs/{mac}`
//!   + commits) -> GET read-back!
//! - Mid-transfer per-share revocation leaves owner access intact.
//! - Viewer watermarked-tile-only isolation & KSA residency refusal.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::blob::{
    seal_standard_envelope, BlobEnvelopeContext, WorkspaceBlobKeys, DEK_LEN, MKS1_MAX_CHUNK_BYTES,
    MKS1_SCHEMA_VER,
};
use maktab_crypto::blob_grant::{sha256_hex, Es256KeyPair};
use maktab_crypto::{base64url_encode, random_array, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{BlobPurpose, DekId, ObjectId};
use maktab_protocol::drive_gateway::{
    AuthorizeBlobRequest, BlobDenyReason, BlobRegion, CommitBlobRequest, RolloutMode,
    CHANNEL_AUTH_HEADER, INTERNAL_AUTHORIZE_PATH, INTERNAL_COMMIT_PATH, MAX_BLOB_OBJECT_BYTES,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, RequestId, TenantId, WorkspaceId,
};
use maktab_sdk::drive::chunks::{
    BlobGatewayTransport, ChunkedBlobClient, ClientGrantRequest, ClientGrantResponse,
    EncryptedObjectDescriptor, GatewayChunkRequest, GatewayChunkResponse, SdkChunkError, SdkClock,
    StagedDownloadSink, StagedUploadDescriptor, CHUNK_WIRE_MAX_BYTES,
};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::drive::gateway::authorize_blob::BlobAuthorizer;
use maktab_server::drive::gateway::grants::{
    AuthenticatedCaller, BlobGrantIssuer, IssueGrantRequest,
};
use maktab_server::drive::gateway::{
    AccessGrantRow, BlobDocumentRow, GrantKeyRing, InMemoryDriveStore, ObjectLockedLedgerSink,
    RlsScope,
};
use maktab_server::http::{Method, RequestHead};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;

struct ClockAdapter(Arc<ManualClock>);
impl SdkClock for ClockAdapter {
    fn now(&self) -> UnixTime {
        self.0.now()
    }
}

struct MemoryStagedSink {
    staged: Vec<u8>,
    committed: Arc<Mutex<Option<Vec<u8>>>>,
    aborted: Arc<AtomicBool>,
}

impl Write for MemoryStagedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.staged.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl StagedDownloadSink for MemoryStagedSink {
    fn commit(self) -> Result<(), SdkChunkError> {
        *self.committed.lock().unwrap() = Some(self.staged);
        Ok(())
    }
    fn abort(self) {
        self.aborted.store(true, Ordering::SeqCst);
        // `self.staged` dropped without publishing to `self.committed`.
    }
}

struct InProcessGatewayTransport {
    region: BlobRegion,
    scope: RlsScope,
    owner: ActorId,
    subject_actors: HashMap<String, ActorId>,
    issuer: BlobGrantIssuer,
    authorizer: BlobAuthorizer,
    channel_secret: String,
    r2: Mutex<HashMap<String, Vec<u8>>>,
    r2_calls: AtomicUsize,
    fail_once_503: AtomicBool,
    tamper_chunk_index: Mutex<Option<usize>>,
    revoke_subject_after_r2_calls: Mutex<Option<(usize, String)>>,
    control_payload_bytes: Mutex<Vec<usize>>,
    body_canary: String,
}

impl BlobGatewayTransport for InProcessGatewayTransport {
    fn request_grant(
        &self,
        request: &ClientGrantRequest,
    ) -> Result<ClientGrantResponse, SdkChunkError> {
        let actor_id = *self
            .subject_actors
            .get(&request.subject_id)
            .unwrap_or(&self.owner);
        let caller = AuthenticatedCaller {
            request_id: RequestId(Uuid::from_u128(0x9999)),
            scope: self.scope,
            actor_id,
            subject_id: request.subject_id.clone(),
        };
        let issued = self
            .issuer
            .issue(
                &caller,
                &IssueGrantRequest {
                    doc_id: request.doc_id,
                    method: request.method,
                    representation: request.representation,
                    range: request.range,
                    cnf_jkt: request.cnf_jkt.clone(),
                    expected_sha256: request.expected_sha256.clone(),
                    upload_id: request.upload_id.clone(),
                    target_version: request.target_version.clone(),
                },
            )
            .map_err(SdkChunkError::Denied)?;
        Ok(ClientGrantResponse {
            grant_token: issued.grant_token,
            gateway_url: issued.gateway_url,
            range: issued.range,
            expires_at: issued.expires_at,
        })
    }

    fn execute_gateway(
        &self,
        request: &GatewayChunkRequest,
    ) -> Result<GatewayChunkResponse, SdkChunkError> {
        if self.fail_once_503.swap(false, Ordering::SeqCst) {
            return Ok(GatewayChunkResponse {
                status: 503,
                content_range: None,
                cache_control: Some(String::from("private, no-store")),
                decision_id: None,
                body: Vec::new(),
            });
        }

        let decision_id =
            Uuid::from_u128(0x7000_0000 + (self.r2_calls.load(Ordering::SeqCst) as u128) + 1)
                .to_string();
        let auth_req = AuthorizeBlobRequest {
            decision_id: decision_id.clone(),
            region: self.region,
            grant_token: request.grant_token.clone(),
            proof_token: request.proof_token.clone(),
            http_method: String::from(request.http_method),
            range: request.range,
            content_length: if request.body.is_empty() {
                None
            } else {
                Some(request.body.len() as u64)
            },
            content_sha256: request.chunk_sha256.clone(),
            staged_parts: request.staged_parts.clone(),
        };
        let req_json = serde_json::to_string(&auth_req).unwrap();
        assert!(
            !req_json.contains(&self.body_canary),
            "control request leaked object body"
        );
        self.control_payload_bytes
            .lock()
            .unwrap()
            .push(req_json.len());

        let auth_head = RequestHead::new(Method::Post, INTERNAL_AUTHORIZE_PATH)
            .with_header("host", self.region.home_region().hostname())
            .with_header(CHANNEL_AUTH_HEADER, &self.channel_secret);
        let auth_resp = self.authorizer.handle_authorize(&auth_head, &auth_req);
        let resp_json = serde_json::to_string(&auth_resp).unwrap();
        assert!(
            !resp_json.contains(&self.body_canary),
            "control response leaked object body"
        );
        assert!(req_json.len() < 8192 && resp_json.len() < 4096);

        if !auth_resp.allowed {
            return Ok(GatewayChunkResponse {
                status: 403,
                content_range: None,
                cache_control: Some(String::from("private, no-store")),
                decision_id: Some(decision_id),
                body: Vec::new(),
            });
        }

        let storage_key = auth_resp.storage_key.unwrap();
        assert!(
            storage_key.starts_with(&format!("workspaces/{}/", self.scope.workspace_id.0)),
            "expected workspace-scoped key layout, got {storage_key}"
        );
        let call_no = self.r2_calls.fetch_add(1, Ordering::SeqCst);

        match request.http_method {
            "GET" => {
                let range = request.range.unwrap();
                let mut slice = {
                    let store = self.r2.lock().unwrap();
                    let bytes = store
                        .get(&storage_key)
                        .expect("published object present in R2");
                    assert_eq!(bytes.len() as u64, auth_resp.total_bytes.unwrap());
                    bytes[range.start as usize..=range.end_inclusive as usize].to_vec()
                };
                if self.tamper_chunk_index.lock().unwrap().as_ref() == Some(&call_no) {
                    let last = slice.len() - 1;
                    slice[last] ^= 0xff;
                }
                let maybe_revoke = self
                    .revoke_subject_after_r2_calls
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|(n, subj)| (*n == call_no + 1).then(|| subj.clone()));
                if let Some(subj) = maybe_revoke {
                    let _ = self.authorizer.revoke_subject(
                        &self.scope,
                        DocumentId(Uuid::from_u128(0x3001)),
                        &subj,
                        self.owner,
                    );
                }
                Ok(GatewayChunkResponse {
                    status: 206,
                    content_range: Some(range.format_content_range(auth_resp.total_bytes.unwrap())),
                    cache_control: Some(String::from("private, no-store")),
                    decision_id: Some(decision_id),
                    body: slice,
                })
            }
            "PUT" => {
                self.r2
                    .lock()
                    .unwrap()
                    .insert(storage_key, request.body.clone());
                Ok(GatewayChunkResponse {
                    status: 201,
                    content_range: None,
                    cache_control: Some(String::from("private, no-store")),
                    decision_id: Some(decision_id),
                    body: Vec::new(),
                })
            }
            "POST" => {
                // Phase-2 Worker finalize: assemble staged parts into `workspaces/{ws}/blobs/{mac}`,
                // then call `POST /internal/blob/commit` ONLY AFTER R2 storage write succeeds!
                assert!(storage_key
                    .starts_with(&format!("workspaces/{}/blobs/", self.scope.workspace_id.0)));
                let staged_keys = auth_resp.staged_storage_keys.unwrap_or_default();
                let total_bytes = auth_resp.total_bytes.unwrap();
                let manifest_sha = auth_resp.expected_sha256.unwrap();
                let mut assembled = Vec::with_capacity(total_bytes as usize);
                {
                    let store = self.r2.lock().unwrap();
                    for k in &staged_keys {
                        let part = store.get(k).expect("staged part exists in R2");
                        assembled.extend_from_slice(part);
                    }
                }
                assert_eq!(assembled.len() as u64, total_bytes);
                self.r2
                    .lock()
                    .unwrap()
                    .insert(storage_key.clone(), assembled);

                let commit_head = RequestHead::new(Method::Post, INTERNAL_COMMIT_PATH)
                    .with_header("host", self.region.home_region().hostname())
                    .with_header(CHANNEL_AUTH_HEADER, &self.channel_secret);
                let commit_resp = self.authorizer.handle_commit(
                    &commit_head,
                    &CommitBlobRequest {
                        decision_id: decision_id.clone(),
                        region: self.region,
                        storage_key,
                        total_bytes,
                        manifest_sha256: manifest_sha,
                    },
                );
                let status = if commit_resp.committed { 200 } else { 403 };
                Ok(GatewayChunkResponse {
                    status,
                    content_range: None,
                    cache_control: Some(String::from("private, no-store")),
                    decision_id: Some(decision_id),
                    body: Vec::new(),
                })
            }
            _ => unreachable!(),
        }
    }
}

struct StreamFixture {
    client: ChunkedBlobClient,
    transport: Arc<InProcessGatewayTransport>,
    desc: EncryptedObjectDescriptor,
    dek: SecretBytes,
    expected_sha: String,
    scope: RlsScope,
}

fn setup_stream_fixture(region: BlobRegion, mks1_chunks: usize) -> StreamFixture {
    let clock = Arc::new(ManualClock::new(UnixTime(1_900_000_000)));
    let signing = Es256KeyPair::generate(&OsRandom, "eu-stream-k1").unwrap();
    let keys = Arc::new(RwLock::new(GrantKeyRing::new(signing)));
    let regional_root = SecretBytes::random(&OsRandom, 32).unwrap();
    let ledger = Arc::new(ObjectLockedLedgerSink::new(region));
    let store = Arc::new(InMemoryDriveStore::with_regional_root(
        region,
        regional_root.clone(),
        ledger,
    ));
    store.set_rollout(RolloutMode::Enabled, true);

    let channel_secret = base64url_encode(&OsRandom.generate(32).unwrap());
    let dek = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();

    let scope = RlsScope {
        tenant_id: TenantId(Uuid::from_u128(0x1001)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x2001)),
        region: region.home_region(),
    };
    let doc_id = DocumentId(Uuid::from_u128(0x3001));
    let owner = ActorId(Uuid::from_u128(0x4001));
    let share_user = ActorId(Uuid::from_u128(0x4002));
    let canary = String::from("CANARY_64MIB_OBJECT_PLAINTEXT_MARKER");

    let chunk_size = MKS1_MAX_CHUNK_BYTES; // 4 MiB chunks matching S06-01 MKS1 spec
    let mut plaintext = vec![0u8; mks1_chunks * chunk_size];
    for idx in 0..mks1_chunks {
        let off = idx * chunk_size;
        plaintext[off..off + chunk_size].fill(((idx * 29 + 5) & 0xff) as u8);
        plaintext[off..off + canary.len()].copy_from_slice(canary.as_bytes());
    }
    let expected_plaintext_sha256 = sha256_hex(&plaintext);

    let envelope_ctx = BlobEnvelopeContext {
        region: region.home_region(),
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        object_id: ObjectId(Uuid::from_u128(0x5001)),
        object_version: 1,
        purpose: BlobPurpose::Original,
        schema_ver: MKS1_SCHEMA_VER,
        dek_id: DekId(Uuid::from_u128(0x6001)),
    };
    let salt: [u8; 32] = random_array(&OsRandom).unwrap();
    let sealed_mks1 =
        seal_standard_envelope(&dek, salt, &envelope_ctx, &plaintext, chunk_size).unwrap();
    let total_wire_bytes = sealed_mks1.len() as u64;

    let ws_keys = WorkspaceBlobKeys::derive_from_regional_root(
        region.home_region(),
        scope.tenant_id,
        scope.workspace_id,
        &regional_root,
    )
    .unwrap();
    let blob_id = ws_keys.compute_blob_id(BlobPurpose::Original, &plaintext);
    let storage_mac = ws_keys.compute_storage_mac(&sealed_mks1);
    let storage_key = ws_keys.storage_object_key(&storage_mac);

    let tile_bytes = b"SERVER_WATERMARKED_TILE_ONLY".to_vec();
    let tile_blob_id = ws_keys.compute_blob_id(BlobPurpose::Projection, &tile_bytes);
    let tile_storage_mac = ws_keys.compute_storage_mac(&tile_bytes);
    let tile_key = ws_keys.storage_object_key(&tile_storage_mac);

    store.upsert_document(BlobDocumentRow {
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        doc_id,
        object_version: String::from("ver-0001"),
        home_region: region.home_region(),
        blob_id,
        storage_mac,
        total_bytes: total_wire_bytes,
        watermarked_tile_blob_id: Some(tile_blob_id),
        watermarked_tile_storage_mac: Some(tile_storage_mac),
        watermarked_tile_bytes: Some(tile_bytes.len() as u64),
    });
    store.upsert_access_grant(AccessGrantRow {
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        doc_id,
        subject_id: String::from("owner:4001"),
        actor_id: owner,
        role: DocumentRole::Owner,
        view_only: false,
        generation: 1,
        revoked: false,
        share_expires_at: None,
    });
    store.upsert_access_grant(AccessGrantRow {
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        doc_id,
        subject_id: String::from("share:4002"),
        actor_id: share_user,
        role: DocumentRole::Editor,
        view_only: false,
        generation: 1,
        revoked: false,
        share_expires_at: None,
    });

    let issuer = BlobGrantIssuer::new(
        region.home_region(),
        keys.clone(),
        store.clone(),
        clock.clone(),
        Arc::new(OsRandom),
    )
    .unwrap();
    let authorizer = BlobAuthorizer::new(
        region.home_region(),
        SecretBytes::from_slice(channel_secret.as_bytes()),
        keys,
        store,
        clock.clone(),
    )
    .unwrap();

    let mut r2_map = HashMap::new();
    r2_map.insert(storage_key, sealed_mks1);
    r2_map.insert(tile_key, tile_bytes);

    let mut subject_actors = HashMap::new();
    subject_actors.insert(String::from("owner:4001"), owner);
    subject_actors.insert(String::from("share:4002"), share_user);

    let transport = Arc::new(InProcessGatewayTransport {
        region,
        scope,
        owner,
        subject_actors,
        issuer,
        authorizer,
        channel_secret,
        r2: Mutex::new(r2_map),
        r2_calls: AtomicUsize::new(0),
        fail_once_503: AtomicBool::new(false),
        tamper_chunk_index: Mutex::new(None),
        revoke_subject_after_r2_calls: Mutex::new(None),
        control_payload_bytes: Mutex::new(Vec::new()),
        body_canary: canary,
    });

    let proof_key = Es256KeyPair::generate(&OsRandom, "sdk-client-1").unwrap();
    let client = ChunkedBlobClient::new(
        region.home_region(),
        proof_key,
        transport.clone(),
        Arc::new(ClockAdapter(clock)),
        Arc::new(OsRandom),
    )
    .unwrap();

    let desc = EncryptedObjectDescriptor {
        doc_id,
        subject_id: String::from("owner:4001"),
        envelope_ctx,
        expected_salt: Some(salt),
        total_wire_bytes,
        expected_plaintext_sha256: expected_plaintext_sha256.clone(),
    };

    StreamFixture {
        client,
        transport,
        desc,
        dek,
        expected_sha: expected_plaintext_sha256,
        scope,
    }
}

#[test]
fn sdk_rejects_ksa_and_ae_regions_before_any_gateway_call() {
    let StreamFixture { transport, .. } = setup_stream_fixture(BlobRegion::Eu, 1);
    let clock = Arc::new(ClockAdapter(Arc::new(ManualClock::new(UnixTime(
        1_900_000_000,
    )))));
    for forbidden in [HomeRegion::MeKsa, HomeRegion::Ae] {
        let key = Es256KeyPair::generate(&OsRandom, "k").unwrap();
        assert_eq!(
            ChunkedBlobClient::new(
                forbidden,
                key,
                transport.clone(),
                clock.clone(),
                Arc::new(OsRandom),
            )
            .err(),
            Some(SdkChunkError::ResidencyViolation)
        );
    }
    assert_eq!(transport.r2_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn sdk_streams_64_mib_mks1_envelope_verifies_digest_retries_503_and_discards_on_mismatch() {
    let StreamFixture {
        client,
        transport,
        desc,
        dek,
        expected_sha,
        ..
    } = setup_stream_fixture(BlobRegion::Eu, 16);
    transport.fail_once_503.store(true, Ordering::SeqCst);

    let mut sink = std::io::sink();
    let summary = client
        .download_encrypted_to_writer(&desc, &dek, false, &mut sink)
        .unwrap();

    // 16 x 4 MiB plaintext + MKS1 CBOR/tag framing = 17 aligned <=4 MiB R2 range fetches.
    assert_eq!(summary.plaintext_bytes, (16 * MKS1_MAX_CHUNK_BYTES) as u64);
    assert_eq!(summary.wire_bytes, desc.total_wire_bytes);
    assert_eq!(summary.sha256_hex, expected_sha);
    assert_eq!(summary.peak_chunk_buffer_bytes, CHUNK_WIRE_MAX_BYTES);
    assert_eq!(summary.retries_used, 1);
    assert_eq!(
        transport.r2_calls.load(Ordering::SeqCst),
        summary.chunks_transferred as usize
    );

    // Tampered MKS1 byte fails AES-256-GCM authentication and aborts staged sink.
    let StreamFixture {
        client: c_tamper,
        transport: t_tamper,
        desc: d_tamper,
        dek: dek_tamper,
        ..
    } = setup_stream_fixture(BlobRegion::Eu, 1);
    *t_tamper.tamper_chunk_index.lock().unwrap() = Some(0);
    let committed_t = Arc::new(Mutex::new(None));
    let aborted_t = Arc::new(AtomicBool::new(false));
    assert_eq!(
        c_tamper
            .download_encrypted_to_staged_sink(
                &d_tamper,
                &dek_tamper,
                false,
                MemoryStagedSink {
                    staged: Vec::new(),
                    committed: committed_t.clone(),
                    aborted: aborted_t.clone(),
                },
            )
            .unwrap_err(),
        SdkChunkError::AuthenticationFailed
    );
    assert!(aborted_t.load(Ordering::SeqCst));
    assert!(committed_t.lock().unwrap().is_none());

    // Digest mismatch against a staged sink MUST abort and discard all output!
    let StreamFixture {
        client: c_mis,
        desc: mut d_mis,
        dek: dek_mis,
        ..
    } = setup_stream_fixture(BlobRegion::Eu, 1);
    d_mis.expected_plaintext_sha256 = sha256_hex(b"wrong-digest");
    let committed = Arc::new(Mutex::new(None));
    let aborted = Arc::new(AtomicBool::new(false));
    assert_eq!(
        c_mis
            .download_encrypted_to_staged_sink(
                &d_mis,
                &dek_mis,
                false,
                MemoryStagedSink {
                    staged: Vec::new(),
                    committed: committed.clone(),
                    aborted: aborted.clone(),
                },
            )
            .unwrap_err(),
        SdkChunkError::DigestMismatch
    );
    assert!(aborted.load(Ordering::SeqCst));
    assert!(committed.lock().unwrap().is_none());

    // View-only caller cannot download source ciphertext, but can fetch watermarked tile.
    assert_eq!(
        client
            .download_encrypted_to_writer(&desc, &dek, true, &mut sink)
            .unwrap_err(),
        SdkChunkError::ViewerSourceForbidden
    );
    let tile = client
        .fetch_watermarked_tile(
            desc.doc_id,
            "owner:4001",
            b"SERVER_WATERMARKED_TILE_ONLY".len() as u64,
        )
        .unwrap();
    assert_eq!(tile, b"SERVER_WATERMARKED_TILE_ONLY");
}

#[test]
fn sdk_mks1_upload_finalize_then_get_reads_back_exact_bytes_and_per_share_revocation_preserves_owner(
) {
    let StreamFixture {
        client,
        desc,
        dek,
        scope,
        ..
    } = setup_stream_fixture(BlobRegion::Us, 1);

    // Seal > 4 MiB plaintext into MKS1 (2 aligned staged parts) -> two-phase finalize ->
    // GET reads back the EXACT uploaded plaintext byte-for-byte!
    let mut expected_uploaded = vec![0x5a_u8; MKS1_MAX_CHUNK_BYTES];
    expected_uploaded.extend_from_slice(b"MKS1_UPLOADED_TAIL_CHUNK_READBACK_OK");
    let expected_uploaded_sha = sha256_hex(&expected_uploaded);

    let v2_ctx = BlobEnvelopeContext {
        region: HomeRegion::Us,
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        object_id: ObjectId(Uuid::from_u128(0x5002)),
        object_version: 2,
        purpose: BlobPurpose::Original,
        schema_ver: MKS1_SCHEMA_VER,
        dek_id: DekId(Uuid::from_u128(0x6001)),
    };

    let uploaded = client
        .upload_encrypted_staged(
            &StagedUploadDescriptor {
                doc_id: desc.doc_id,
                subject_id: String::from("owner:4001"),
                upload_id: String::from("up-sdk-mks1"),
                target_version: String::from("ver-0002"),
                envelope_ctx: v2_ctx,
            },
            &dek,
            &expected_uploaded,
            MKS1_MAX_CHUNK_BYTES,
        )
        .unwrap();
    assert_eq!(uploaded.staged_refs.len(), 2);

    let readback_desc = EncryptedObjectDescriptor {
        doc_id: desc.doc_id,
        subject_id: String::from("owner:4001"),
        envelope_ctx: v2_ctx,
        expected_salt: Some(uploaded.salt),
        total_wire_bytes: uploaded.total_wire_bytes,
        expected_plaintext_sha256: expected_uploaded_sha.clone(),
    };
    let mut readback_bytes = Vec::new();
    let readback_summary = client
        .download_encrypted_to_writer(&readback_desc, &dek, false, &mut readback_bytes)
        .unwrap();
    assert_eq!(readback_summary.sha256_hex, expected_uploaded_sha);
    assert_eq!(readback_bytes, expected_uploaded);

    // Mid-transfer per-share revocation: share recipient's chunk 0 finishes, chunk 1 fails,
    // while owner can STILL read the document afterwards!
    let StreamFixture {
        client: client2,
        transport: transport2,
        desc: owner_desc2,
        dek: dek2,
        ..
    } = setup_stream_fixture(BlobRegion::Eu, 2);
    let share_desc2 = EncryptedObjectDescriptor {
        subject_id: String::from("share:4002"),
        ..owner_desc2.clone()
    };
    *transport2.revoke_subject_after_r2_calls.lock().unwrap() =
        Some((1, String::from("share:4002")));
    let mut sink = std::io::sink();
    assert!(matches!(
        client2.download_encrypted_to_writer(&share_desc2, &dek2, false, &mut sink),
        Err(SdkChunkError::Denied(_))
    ));
    assert_eq!(transport2.r2_calls.load(Ordering::SeqCst), 1);

    // Owner still downloads all chunks cleanly!
    *transport2.revoke_subject_after_r2_calls.lock().unwrap() = None;
    let owner_summary = client2
        .download_encrypted_to_writer(&owner_desc2, &dek2, false, &mut sink)
        .unwrap();
    assert_eq!(
        owner_summary.plaintext_bytes,
        (2 * MKS1_MAX_CHUNK_BYTES) as u64
    );

    // Streaming uploader computes exact MKS1 wire size (header + per-chunk CBOR + tags) up front
    // and rejects even plaintext == MAX_BLOB_OBJECT_BYTES (whose sealed wire size exceeds the cap)
    // BEFORE issuing any grant or staging a single byte.
    let calls_before = transport2.r2_calls.load(Ordering::SeqCst);
    let mut empty_reader = std::io::empty();
    for oversized_plaintext in [MAX_BLOB_OBJECT_BYTES, MAX_BLOB_OBJECT_BYTES + 1] {
        assert_eq!(
            client2
                .upload_encrypted_reader(
                    &StagedUploadDescriptor {
                        doc_id: owner_desc2.doc_id,
                        subject_id: String::from("owner:4001"),
                        upload_id: String::from("up-too-big"),
                        target_version: String::from("ver-too-big"),
                        envelope_ctx: owner_desc2.envelope_ctx,
                    },
                    &dek2,
                    &mut empty_reader,
                    oversized_plaintext,
                    MKS1_MAX_CHUNK_BYTES,
                )
                .unwrap_err(),
            SdkChunkError::Denied(BlobDenyReason::OversizedBody)
        );
    }
    assert_eq!(transport2.r2_calls.load(Ordering::SeqCst), calls_before);
}

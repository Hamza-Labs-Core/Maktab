//! S06-02 over the S03-01 blob gateway: the Drive ACL and the share links are the one
//! authority for blob grants, and sharing audit records join the tenant's hash chain.
//!
//! Runs against the PostgreSQL named by `DATABASE_URL`. With `MAKTAB_REQUIRE_POSTGRES=1`
//! (Linux CI) a missing `DATABASE_URL` fails the tests instead of skipping them.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/share_db.rs"]
mod share_db;

use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::blob_grant::{grant_token_hash, Es256KeyPair};
use maktab_crypto::{base64url_encode, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::acl::Permissions;
use maktab_protocol::drive::{BlobId, BlobPurpose, ItemId, StorageMac};
use maktab_protocol::drive_gateway::{
    AuthorizeBlobRequest, AuthorizeBlobResponse, BlobDenyReason, BlobMethod, BlobProofClaims,
    BlobRegion, BlobRepresentation, ByteInterval, RolloutMode, CHANNEL_AUTH_HEADER,
    INTERNAL_AUTHORIZE_PATH,
};
use maktab_protocol::sharing::{LinkAudience, LinkId, ShareRole};
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion, RequestId};
use maktab_server::clock::Clock;
use maktab_server::drive::acl::{AclSubject, Actor, Denied, IdentityFence};
use maktab_server::drive::gateway::authorize_blob::BlobAuthorizer;
use maktab_server::drive::gateway::grants::{
    AuthenticatedCaller, BlobGrantIssuer, IssueGrantRequest, IssuedBlobGrant, LinkBlobCaller,
};
use maktab_server::drive::gateway::pg_store::{PgDriveStore, PgDriveStoreBuilder};
use maktab_server::drive::gateway::{
    verify_audit_chain, AccessGrantRow, BlobDocumentRow, DriveStore, GrantKeyRing,
    ObjectLockedLedgerSink, RevocationLedgerEntry, RlsScope,
};
use maktab_server::drive::share_blob::{
    admit_link_blob, link_subject, user_subject, LinkBlobIntent,
};
use maktab_server::drive::share_gateway::{LinkLocation, OpaqueSession};
use maktab_server::http::{Method, RequestHead};
use share_db::{intake, try_tx, World};
use std::marker::PhantomData;
use std::sync::{Arc, Barrier, RwLock};
use uuid::Uuid;

/// The blob gateway of the region, wired to the same database and the same ACL authority
/// as the sharing services.
struct BlobSide {
    store: Arc<PgDriveStore>,
    issuer: BlobGrantIssuer,
    authorizer: BlobAuthorizer,
    client_key: Es256KeyPair,
    channel: String,
    rls: RlsScope,
}

impl BlobSide {
    /// Connect the store, make the ACL its authority and give `file` stored bytes: the
    /// original of its latest committed version, and a watermarked tile rendered from it.
    /// A Standard item is served only from such an original and such a tile.
    fn new(w: &World, file: ItemId) -> Self {
        let (original, original_mac) = committed_blob(w, file, "original");
        let (tile, tile_mac) = rendered_tile(w, file, original);
        let root = SecretBytes::random(&OsRandom, 32).expect("regional root");
        let store = Arc::new(
            PgDriveStore::connect(
                BlobRegion::Eu,
                w.db.app_url(),
                root.clone(),
                Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu)),
            )
            .expect("blob store")
            .with_acl_authority(w.authority.clone())
            .expect("acl authority"),
        );
        store
            .ensure_region_epoch(RolloutMode::Enabled, true)
            .expect("region epoch");
        store
            .upsert_document(&BlobDocumentRow {
                tenant_id: w.sc.tenant_id,
                workspace_id: w.sc.workspace_id,
                doc_id: DocumentId(file.0),
                object_version: String::from("ver-1"),
                home_region: HomeRegion::Eu,
                blob_id: original,
                storage_mac: original_mac,
                total_bytes: 2048,
                watermarked_tile_blob_id: Some(tile),
                watermarked_tile_storage_mac: Some(tile_mac),
                watermarked_tile_bytes: Some(512),
            })
            .expect("document storage row");
        let signing = Es256KeyPair::generate(&OsRandom, "fold-eu-k1").expect("signing key");
        let keys = Arc::new(RwLock::new(GrantKeyRing::new(signing)));
        let channel = base64url_encode(&OsRandom.generate(32).expect("channel value"));
        let issuer = BlobGrantIssuer::new(
            HomeRegion::Eu,
            keys.clone(),
            store.clone(),
            w.clock.clone(),
            Arc::new(OsRandom),
        )
        .expect("issuer");
        let authorizer = BlobAuthorizer::new(
            HomeRegion::Eu,
            SecretBytes::from_slice(channel.as_bytes()),
            keys,
            store.clone(),
            w.clock.clone(),
        )
        .expect("authorizer");
        Self {
            store,
            issuer,
            authorizer,
            client_key: Es256KeyPair::generate(&OsRandom, "fold-client").expect("client key"),
            channel,
            rls: RlsScope {
                tenant_id: w.sc.tenant_id,
                workspace_id: w.sc.workspace_id,
                region: HomeRegion::Eu,
            },
        }
    }

    /// A read of the first chunk of the native bytes, or of the tile.
    fn read(&self, doc: DocumentId, representation: BlobRepresentation) -> IssueGrantRequest {
        let last = if representation == BlobRepresentation::WatermarkedTile {
            511
        } else {
            1023
        };
        IssueGrantRequest {
            doc_id: doc,
            method: BlobMethod::Get,
            representation,
            range: ByteInterval::new(0, last).expect("range"),
            cnf_jkt: self.client_key.jwk_thumbprint(),
            expected_sha256: None,
            upload_id: None,
            target_version: None,
        }
    }

    fn caller(&self, actor_id: ActorId, subject_id: String) -> AuthenticatedCaller {
        AuthenticatedCaller {
            request_id: RequestId(Uuid::from_u128(0xB10B)),
            scope: self.rls,
            actor_id,
            subject_id,
        }
    }

    /// A signed-in account asking for itself.
    fn account(&self, who: &Actor) -> AuthenticatedCaller {
        self.caller(who.actor_id, user_subject(who.actor_id))
    }

    fn issue(
        &self,
        caller: &AuthenticatedCaller,
        request: &IssueGrantRequest,
    ) -> Result<IssuedBlobGrant, BlobDenyReason> {
        self.issuer.issue(caller, request)
    }

    /// The Worker's step: present the grant and a fresh proof to the regional API.
    fn authorize(&self, w: &World, grant: &IssuedBlobGrant, n: u128) -> AuthorizeBlobResponse {
        let proof = self
            .client_key
            .sign_blob_proof(&BlobProofClaims {
                jti: format!("fold-proof-{n}"),
                htm: String::from(BlobMethod::Get.http_method()),
                htu: BlobRegion::Eu.blob_url(BlobMethod::Get),
                iat: w.clock.now(),
                grant_hash: grant_token_hash(&grant.grant_token),
            })
            .expect("proof");
        let head = RequestHead::new(Method::Post, INTERNAL_AUTHORIZE_PATH)
            .with_header("host", HomeRegion::Eu.hostname())
            .with_header(CHANNEL_AUTH_HEADER, &self.channel);
        self.authorizer.handle_authorize(
            &head,
            &AuthorizeBlobRequest {
                decision_id: Uuid::from_u128(0xF01D_0000 + n).to_string(),
                region: BlobRegion::Eu,
                grant_token: grant.grant_token.clone(),
                proof_token: proof,
                http_method: String::from("GET"),
                range: Some(grant.range),
                content_length: None,
                content_sha256: None,
                staged_parts: None,
            },
        )
    }
}

/// The original of the latest committed version of `item`, and its storage name.
fn committed_blob(w: &World, item: ItemId, slot: &str) -> (BlobId, StorageMac) {
    assert!(
        matches!(slot, "original" | "projection"),
        "a version blob slot"
    );
    let mut raw = w.db.connect_superuser();
    let row = raw
        .query_one(
            &format!(
                "SELECT v.{slot}, b.storage_mac \
                   FROM versions v \
                   JOIN blobs b \
                     ON b.tenant_id = v.tenant_id AND b.workspace_id = v.workspace_id \
                    AND b.blob_id = v.{slot} \
                  WHERE v.tenant_id = $1 AND v.workspace_id = $2 AND v.item_id = $3 \
                  ORDER BY v.seq DESC \
                  LIMIT 1"
            ),
            &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &item.0],
        )
        .expect("a committed version");
    let blob: Vec<u8> = row.get(0);
    let mac: Vec<u8> = row.get(1);
    (
        BlobId::from_bytes(<[u8; 32]>::try_from(blob.as_slice()).expect("blob id")),
        StorageMac::from_bytes(<[u8; 32]>::try_from(mac.as_slice()).expect("storage mac")),
    )
}

/// The original of the item's first committed version.
fn earliest_original(w: &World, item: ItemId) -> (BlobId, StorageMac) {
    let row =
        w.db.connect_superuser()
            .query_one(
                "SELECT v.original, b.storage_mac \
               FROM versions v \
               JOIN blobs b \
                 ON b.tenant_id = v.tenant_id AND b.workspace_id = v.workspace_id \
                AND b.blob_id = v.original \
              WHERE v.tenant_id = $1 AND v.workspace_id = $2 AND v.item_id = $3 \
              ORDER BY v.seq \
              LIMIT 1",
                &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &item.0],
            )
            .expect("a first version");
    let blob: Vec<u8> = row.get(0);
    let mac: Vec<u8> = row.get(1);
    (
        BlobId::from_bytes(<[u8; 32]>::try_from(blob.as_slice()).expect("blob id")),
        StorageMac::from_bytes(<[u8; 32]>::try_from(mac.as_slice()).expect("storage mac")),
    )
}

/// A watermarked tile of `item`, rendered from `original` by the scanner/render worker,
/// as production stores one: the envelope is reserved first, then the scanner leases the
/// derive task of the upload that published `original` and registers the tile through
/// `quarantine_register_tile`, which writes the `tile` blob and its derivation together.
fn rendered_tile(w: &World, item: ItemId, original: BlobId) -> (BlobId, StorageMac) {
    let tile: [u8; 32] = maktab_crypto::random_array(&OsRandom).expect("tile id");
    let mac: [u8; 32] = maktab_crypto::random_array(&OsRandom).expect("tile mac");
    let salt: [u8; 32] = maktab_crypto::random_array(&OsRandom).expect("tile salt");
    let digest: [u8; 32] = maktab_crypto::random_array(&OsRandom).expect("tile digest");
    let object = Uuid::from_bytes(maktab_crypto::random_array(&OsRandom).expect("object id"));
    let original_id: &[u8] = original.as_bytes();
    let mut raw = w.db.connect_superuser();
    let envelope = raw
        .query_one(
            "SELECT u.upload_id, b.dek_id, b.key_version, b.schema_ver \
               FROM quarantine_uploads u \
               JOIN blobs b \
                 ON b.tenant_id = u.tenant_id AND b.workspace_id = u.workspace_id \
                AND b.blob_id = u.final_ref \
              WHERE u.tenant_id = $1 AND u.workspace_id = $2 AND u.item_id = $3 \
                AND u.final_ref = $4 AND u.state = 'published'",
            &[
                &w.sc.tenant_id.0,
                &w.sc.workspace_id.0,
                &item.0,
                &original_id,
            ],
        )
        .expect("the publication of the original");
    let upload: Uuid = envelope.get(0);
    let dek: Uuid = envelope.get(1);
    let key_version: i32 = envelope.get(2);
    let schema_ver: i16 = envelope.get(3);
    raw.execute(
        "INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, \
                                         version, purpose, dek_id, salt, chunk_count, \
                                         total_len) \
         VALUES ($1, $2, $3, $4, 1, 7, $5, $6, 1, 512)",
        &[
            &w.sc.tenant_id.0,
            &w.sc.workspace_id.0,
            &item.0,
            &object,
            &dek,
            &salt.as_slice(),
        ],
    )
    .expect("tile envelope reserved");
    let mut scanner = intake::connect_scanner_raw(&mut raw);
    let mut tx = intake::scanner_tx(&mut scanner, w.sc, None);
    tx.query_one("SELECT quarantine_lease_derive($1, $1)", &[&upload])
        .expect("derive task leased");
    tx.execute(
        "SELECT quarantine_register_tile($1, $1, $2, $3, $4, $5, $6, $7, $8, 512, $9)",
        &[
            &upload,
            &schema_ver,
            &tile.as_slice(),
            &object,
            &dek,
            &key_version,
            &salt.as_slice(),
            &mac.as_slice(),
            &digest.as_slice(),
        ],
    )
    .expect("tile registered");
    tx.commit().expect("tile committed");
    (BlobId::from_bytes(tile), StorageMac::from_bytes(mac))
}

/// A direct upload request of the gateway: one staged part, or the finalize.
fn upload(blob: &BlobSide, doc: DocumentId, method: BlobMethod) -> IssueGrantRequest {
    IssueGrantRequest {
        doc_id: doc,
        method,
        representation: BlobRepresentation::StagedPart,
        range: ByteInterval::new(0, 1023).expect("range"),
        cnf_jkt: blob.client_key.jwk_thumbprint(),
        expected_sha256: Some("ab".repeat(32)),
        upload_id: Some(String::from("direct-up-1")),
        target_version: Some(String::from("ver-direct")),
    }
}

#[test]
fn a_standard_item_is_never_written_or_served_past_quarantine_by_the_gateway() {
    let Some(w) = World::new("blobquarantine") else {
        return;
    };
    let file = w.file(w.root, "تقرير.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let owner = blob.account(&w.owner);

    // The gateway's direct upload is for Vault ciphertext: a Standard item refuses both
    // the part and the finalize, even to its owner.
    assert_eq!(
        blob.issue(&owner, &upload(&blob, doc, BlobMethod::PutPart))
            .unwrap_err(),
        BlobDenyReason::AccessDenied
    );
    assert_eq!(
        blob.issue(&owner, &upload(&blob, doc, BlobMethod::FinalizeUpload))
            .unwrap_err(),
        BlobDenyReason::AccessDenied
    );

    // The committed original is served.
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let held = blob.issue(&owner, &native).expect("the committed original");

    // The database refuses to point the document at bytes no committed version carries,
    // whoever writes the row: here the store's own upsert, as a finalize would.
    let blob_keys = WorkspaceBlobKeys::derive_from_regional_root(
        HomeRegion::Eu,
        w.sc.tenant_id,
        w.sc.workspace_id,
        &SecretBytes::random(&OsRandom, 32).expect("root"),
    )
    .expect("keys");
    let unscanned = BlobDocumentRow {
        tenant_id: w.sc.tenant_id,
        workspace_id: w.sc.workspace_id,
        doc_id: doc,
        object_version: String::from("ver-unscanned"),
        home_region: HomeRegion::Eu,
        blob_id: blob_keys.compute_blob_id(BlobPurpose::Original, b"never scanned"),
        storage_mac: blob_keys.compute_storage_mac(b"never scanned"),
        total_bytes: 2048,
        watermarked_tile_blob_id: None,
        watermarked_tile_storage_mac: None,
        watermarked_tile_bytes: None,
    };
    assert!(blob.store.upsert_document(&unscanned).is_err());

    // A row that already names such bytes (one written before the gate) serves nothing:
    // a grant held from before is refused at authorize, and no new read is issued.
    let mut raw = w.db.connect_superuser();
    raw.batch_execute(
        "ALTER TABLE drive_blob_authorizations DISABLE TRIGGER drive_blob_authorizations_gate",
    )
    .expect("disable the gate");
    let blob_id: &[u8] = unscanned.blob_id.as_bytes();
    raw.execute(
        "UPDATE drive_blob_authorizations SET blob_id = $4 \
          WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
        &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &doc.0, &blob_id],
    )
    .expect("an old row");
    raw.batch_execute(
        "ALTER TABLE drive_blob_authorizations ENABLE TRIGGER drive_blob_authorizations_gate",
    )
    .expect("enable the gate");
    assert!(!blob.authorize(&w, &held, 1).allowed);
    assert_eq!(
        blob.issue(&owner, &native).unwrap_err(),
        BlobDenyReason::AccessDenied
    );
}

/// The viewer tile is served bytes too: it is absent, or a tile the scanner/render worker
/// registered as rendered from the very original the row serves, under that blob's own
/// storage address. A version's projection came from the client and was never scanned on
/// its own, so it is never served as the tile, written by the store or by hand.
#[test]
fn a_standard_item_tile_is_only_a_tile_rendered_from_the_served_original() {
    let Some(w) = World::new("blobtile") else {
        return;
    };
    let file = w.file(w.root, "عرض.docx");
    w.add_version(file);
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let owner = blob.account(&w.owner);
    let (original, original_mac) = committed_blob(&w, file, "original");
    assert_ne!(earliest_original(&w, file).0, original, "two originals");
    let (projection, projection_mac) = committed_blob(&w, file, "projection");
    assert_ne!(
        projection, original,
        "the version carries its own projection"
    );

    // The registered tile is served.
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let held = blob.issue(&owner, &tile).expect("the rendered tile");

    let blob_keys = WorkspaceBlobKeys::derive_from_regional_root(
        HomeRegion::Eu,
        w.sc.tenant_id,
        w.sc.workspace_id,
        &SecretBytes::random(&OsRandom, 32).expect("root"),
    )
    .expect("keys");
    let unscanned_id = blob_keys.compute_blob_id(BlobPurpose::Tile, b"never scanned");
    let unscanned_mac = blob_keys.compute_storage_mac(b"never scanned");
    let row = |tile_id, tile_mac| BlobDocumentRow {
        tenant_id: w.sc.tenant_id,
        workspace_id: w.sc.workspace_id,
        doc_id: doc,
        object_version: String::from("ver-1"),
        home_region: HomeRegion::Eu,
        blob_id: original,
        storage_mac: original_mac,
        total_bytes: 2048,
        watermarked_tile_blob_id: tile_id,
        watermarked_tile_storage_mac: tile_mac,
        watermarked_tile_bytes: Some(512),
    };
    // The store's own upsert cannot make the committed, never scanned projection the
    // tile ...
    assert!(blob
        .store
        .upsert_document(&row(Some(projection), Some(projection_mac)))
        .is_err());
    // ... nor bytes Drive never committed ...
    assert!(blob
        .store
        .upsert_document(&row(Some(unscanned_id), Some(unscanned_mac)))
        .is_err());
    // ... nor give the rendered tile another object's address ...
    let (rendered, rendered_mac) = {
        let doc_row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT watermarked_tile_blob_id, watermarked_tile_storage_mac \
                   FROM drive_blob_authorizations \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
                    &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &doc.0],
                )
                .expect("row");
        let id: Vec<u8> = doc_row.get(0);
        let mac: Vec<u8> = doc_row.get(1);
        (
            BlobId::from_bytes(<[u8; 32]>::try_from(id.as_slice()).expect("tile id")),
            StorageMac::from_bytes(<[u8; 32]>::try_from(mac.as_slice()).expect("tile mac")),
        )
    };
    assert!(blob
        .store
        .upsert_document(&row(Some(rendered), Some(unscanned_mac)))
        .is_err());
    // ... nor an address with no tile blob behind it.
    assert!(blob
        .store
        .upsert_document(&row(None, Some(rendered_mac)))
        .is_err());
    // A tile rendered from the item's earlier original is not this original's tile.
    let (first, _) = earliest_original(&w, file);
    let other_tile = rendered_tile(&w, file, first);
    assert!(blob
        .store
        .upsert_document(&row(Some(other_tile.0), Some(other_tile.1)))
        .is_err());
    // No tile at all, and the rendered tile, are both fine.
    blob.store
        .upsert_document(&row(None, None))
        .expect("no tile");
    blob.store
        .upsert_document(&row(Some(rendered), Some(rendered_mac)))
        .expect("the rendered tile");

    // A row that already names the unscanned projection as its tile (one written before
    // the gate) serves nothing: the grant held from before is refused at authorize, and
    // no new read of the tile or of the document is issued.
    let mut raw = w.db.connect_superuser();
    raw.batch_execute(
        "ALTER TABLE drive_blob_authorizations DISABLE TRIGGER drive_blob_authorizations_gate",
    )
    .expect("disable the gate");
    let tile_id: &[u8] = projection.as_bytes();
    let tile_mac: &[u8] = projection_mac.as_bytes();
    raw.execute(
        "UPDATE drive_blob_authorizations \
            SET watermarked_tile_blob_id = $4, watermarked_tile_storage_mac = $5 \
          WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
        &[
            &w.sc.tenant_id.0,
            &w.sc.workspace_id.0,
            &doc.0,
            &tile_id,
            &tile_mac,
        ],
    )
    .expect("an old row");
    raw.batch_execute(
        "ALTER TABLE drive_blob_authorizations ENABLE TRIGGER drive_blob_authorizations_gate",
    )
    .expect("enable the gate");
    assert!(!blob.authorize(&w, &held, 1).allowed);
    assert_eq!(
        blob.issue(&owner, &tile).unwrap_err(),
        BlobDenyReason::AccessDenied
    );
    assert_eq!(
        blob.issue(&owner, &blob.read(doc, BlobRepresentation::CiphertextChunk))
            .unwrap_err(),
        BlobDenyReason::AccessDenied
    );
}

/// Invalidation takes the gateway's locks in the gateway's order: the access rows, then
/// the document row. A grant being authorized holds its access row and then asks for the
/// document row; invalidation waits behind it on the access row instead of holding the
/// document row it wants, so the two never deadlock.
#[test]
fn invalidating_a_gateway_row_locks_in_the_gateways_order() {
    let Some(w) = World::new("bloblockorder") else {
        return;
    };
    let file = w.file(w.root, "ترتيب.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let owner = blob.account(&w.owner);
    blob.issue(&owner, &blob.read(doc, BlobRepresentation::CiphertextChunk))
        .expect("an access row");
    // Make the row unservable (one written before the gate), so invalidation removes it.
    let mut raw = w.db.connect_superuser();
    let never: [u8; 32] = maktab_crypto::random_array(&OsRandom).expect("blob id");
    raw.batch_execute(
        "ALTER TABLE drive_blob_authorizations DISABLE TRIGGER drive_blob_authorizations_gate",
    )
    .expect("disable the gate");
    raw.execute(
        "UPDATE drive_blob_authorizations SET blob_id = $4 \
          WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
        &[
            &w.sc.tenant_id.0,
            &w.sc.workspace_id.0,
            &doc.0,
            &never.as_slice(),
        ],
    )
    .expect("an old row");
    raw.batch_execute(
        "ALTER TABLE drive_blob_authorizations ENABLE TRIGGER drive_blob_authorizations_gate",
    )
    .expect("enable the gate");

    // The authorizing side holds the access row, as `authorize_locked` does first.
    let mut holder = w.db.connect_superuser();
    let mut held = holder.transaction().expect("holder");
    held.query(
        "SELECT 1 FROM drive_access_grants \
          WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 FOR UPDATE",
        &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &doc.0],
    )
    .expect("access row locked");

    // Invalidation starts and waits.
    let mut invalidator = w.db.connect_superuser();
    let pid: i32 = invalidator
        .query_one("SELECT pg_backend_pid()", &[])
        .expect("pid")
        .get(0);
    let (tenant, workspace) = (w.sc.tenant_id.0, w.sc.workspace_id.0);
    let worker = std::thread::spawn(move || {
        let mut tx = invalidator.transaction().expect("invalidator");
        tx.execute(
            "SELECT quarantine_invalidate_gateway($1, $2, $3)",
            &[&tenant, &workspace, &doc.0],
        )
        .expect("invalidated");
        tx.commit().expect("committed");
    });
    let mut watcher = w.db.connect_superuser();
    let mut waited = false;
    for _ in 0..200 {
        let row = watcher
            .query_one(
                "SELECT coalesce(wait_event_type = 'Lock', false) \
                   FROM pg_stat_activity WHERE pid = $1",
                &[&pid],
            )
            .expect("activity");
        if row.get::<_, bool>(0) {
            waited = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(waited, "invalidation waits behind the held access row");

    // The document row is still free: the authorizing side takes it without waiting.
    held.query(
        "SELECT 1 FROM drive_blob_authorizations \
          WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 FOR UPDATE NOWAIT",
        &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &doc.0],
    )
    .expect("the document row is not held by invalidation");
    held.commit().expect("holder done");
    worker.join().expect("invalidation finished");
    let left: i64 = raw
        .query_one(
            "SELECT count(*) FROM drive_blob_authorizations \
              WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
            &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &doc.0],
        )
        .expect("count")
        .get(0);
    assert_eq!(left, 0, "invalidation removed the unservable row");
}

/// The gateway check for one blob request of a link session.
fn admit(
    w: &World,
    location: LinkLocation,
    session: &OpaqueSession,
    request: &IssueGrantRequest,
) -> Result<LinkBlobCaller, Denied> {
    w.app(|tx| {
        admit_link_blob(
            &w.gateway,
            tx,
            RequestId(Uuid::from_u128(0x11C4)),
            location,
            session.cookie(),
            request,
            LinkBlobIntent::Range,
        )
    })
}

#[test]
fn account_blob_grants_come_from_the_acl_and_stop_when_the_grant_is_revoked() {
    let Some(w) = World::new("blobacl") else {
        return;
    };
    let folder = w.folder(w.root, "ملفات");
    let file = w.file(folder, "عقد.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);

    let editor = w.add_member(0xED17);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    // The viewer's grant is on the folder: the resolver walks the path, as everywhere.
    let viewer = w.add_member(0x71E3);
    w.grant(
        folder,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    let stranger = w.add_member(0x5712);

    // Roles decide the representation: native bytes for the owner and an editor, marked
    // tiles only for a viewer, nothing for a member without a grant.
    assert!(blob.issue(&blob.account(&w.owner), &native).is_ok());
    let first = blob
        .issue(&blob.account(&editor), &native)
        .expect("an editor reads the native bytes");
    assert_eq!(
        blob.issue(&blob.account(&viewer), &native).err(),
        Some(BlobDenyReason::ViewerSourceForbidden)
    );
    assert!(blob.issue(&blob.account(&viewer), &tile).is_ok());
    assert_eq!(
        blob.issue(&blob.account(&stranger), &native).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    // Nobody is served under another account's subject.
    assert_eq!(
        blob.issue(
            &blob.caller(stranger.actor_id, user_subject(editor.actor_id)),
            &native
        )
        .err(),
        Some(BlobDenyReason::AccessDenied)
    );

    // The gateway's rows are a projection of the ACL. Nothing else writes them, and a
    // subject the ACL does not know has no access.
    assert_eq!(
        blob.store.upsert_access_grant(&AccessGrantRow {
            tenant_id: w.sc.tenant_id,
            workspace_id: w.sc.workspace_id,
            doc_id: doc,
            subject_id: String::from("owner:by-hand"),
            actor_id: stranger.actor_id,
            role: DocumentRole::Owner,
            view_only: false,
            generation: 1,
            revoked: false,
            share_expires_at: None,
        }),
        Err(BlobDenyReason::AccessDenied)
    );
    assert_eq!(
        blob.issue(
            &blob.caller(stranger.actor_id, String::from("owner:by-hand")),
            &native
        )
        .err(),
        Some(BlobDenyReason::AccessDenied)
    );
    let projected: (String, i64, bool) = {
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT g.role, g.generation - w.acl_epoch, g.revoked \
                       FROM drive_access_grants g \
                       JOIN workspaces w USING (tenant_id, workspace_id) \
                      WHERE g.doc_id = $1 AND g.subject_id = $2",
                    &[&file.0, &user_subject(editor.actor_id)],
                )
                .expect("projected row");
        (row.get(0), row.get(1), row.get(2))
    };
    assert_eq!(projected, (String::from("editor"), 0, false));

    // A grant in hand works while nothing changed.
    let second = blob
        .issue(&blob.account(&editor), &native)
        .expect("second grant");
    assert!(blob.authorize(&w, &first, 1).allowed);

    // The owner takes the editor's grant away. No new grant is issued, and the one
    // already handed out is refused when the Worker presents it.
    w.try_app(|tx| {
        w.perms.delete(
            tx,
            &w.owner,
            w.op(),
            file,
            AclSubject::User(editor.actor_id),
        )
    })
    .expect("revoke the grant");
    let fenced = blob.authorize(&w, &second, 2);
    assert!(!fenced.allowed);
    assert_eq!(fenced.reason, BlobDenyReason::Revoked);
    assert_eq!(
        blob.issue(&blob.account(&editor), &native).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    // Everyone else carries on.
    let again = blob
        .issue(&blob.account(&w.owner), &native)
        .expect("the owner still reads");
    assert!(blob.authorize(&w, &again, 3).allowed);

    // A member who leaves the workspace loses blob access with everything else.
    w.admin(|tx| IdentityFence::remove_member(tx, viewer.actor_id));
    assert_eq!(
        blob.issue(&blob.account(&viewer), &tile).err(),
        Some(BlobDenyReason::AccessDenied)
    );
}

#[test]
fn lowering_the_organization_ceiling_fences_blob_grants_and_new_reads() {
    let Some(w) = World::new("blobceil") else {
        return;
    };
    let file = w.file(w.root, "سقف.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let editor = w.add_member(0xCE11);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    let first = blob
        .issue(&blob.account(&editor), &native)
        .expect("an editor reads the native bytes");
    let held = blob
        .issue(&blob.account(&editor), &native)
        .expect("a second grant in hand");
    assert!(blob.authorize(&w, &first, 1).allowed);

    // The organization lowers its ceiling to reading only. The ACL itself is unchanged.
    let epoch = |w: &World| -> i64 {
        w.db.connect_superuser()
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&w.sc.tenant_id.0, &w.sc.workspace_id.0],
            )
            .expect("workspace epoch")
            .get(0)
    };
    let before = epoch(&w);
    w.set_ceiling(Permissions::READ);
    assert_eq!(epoch(&w), before + 1, "a ceiling change moves the epoch");

    // The grant already handed out is refused at the Worker's check.
    assert!(!blob.authorize(&w, &held, 2).allowed);
    // New reads are decided under the ceiling: the editor is a viewer now, in Drive and
    // at the blob gateway.
    assert_eq!(w.role_of(&editor, file), Some(ShareRole::Viewer));
    assert_eq!(
        blob.issue(&blob.account(&editor), &native).err(),
        Some(BlobDenyReason::ViewerSourceForbidden)
    );

    // A ceiling without READ hides the item from everyone, its owner included.
    w.set_ceiling(Permissions::NONE);
    assert_eq!(w.role_of(&w.owner, file), None);
    assert_eq!(
        blob.issue(&blob.account(&w.owner), &native).err(),
        Some(BlobDenyReason::AccessDenied)
    );
}

#[test]
fn link_blob_grants_need_the_gateway_check_and_stop_when_the_link_is_revoked() {
    let Some(w) = World::new("bloblink") else {
        return;
    };
    let folder = w.folder(w.root, "مشاركة");
    let file = w.file(folder, "عرض.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let link_row = |link_id: LinkId| -> (bool, i64) {
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT revoked_at IS NOT NULL, generation FROM share_links \
                      WHERE link_id = $1",
                    &[&link_id.0],
                )
                .expect("link row");
        (row.get(0), row.get(1))
    };

    // A tiles-only link on the folder reaches the file inside it.
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.tiles_only = true;
    let (link_id, token) = w.link(folder, &request);
    let (location, session) = w.open(&token);

    // The check comes first, and its result carries the link, the link generation and
    // the ACL epoch it ran at. The grant is issued for exactly that.
    let admitted = admit(&w, location, &session, &tile).expect("tile admitted");
    assert_eq!((admitted.link_id(), admitted.generation()), (link_id.0, 1));
    assert_eq!(admitted.subject_id(), link_subject(link_id));
    let grant = blob
        .issuer
        .issue_for_link(&admitted, &tile)
        .expect("tile grant");
    assert_eq!(grant.generation, admitted.acl_epoch());
    assert!(blob.authorize(&w, &grant, 1).allowed);
    // An admission for the tile is not one for the native bytes, which a tiles-only link
    // never gets from the check either.
    assert_eq!(
        blob.issuer.issue_for_link(&admitted, &native).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    assert!(admit(&w, location, &session, &native).is_err());
    // Without the check there is no grant: naming the link as the subject is not enough.
    assert_eq!(
        blob.issue(
            &blob.caller(ActorId(link_id.0), link_subject(link_id)),
            &tile
        )
        .err(),
        Some(BlobDenyReason::AccessDenied)
    );

    // Any change to access in the workspace ends an earlier admission: it is checked
    // again, never trusted from before.
    let member = w.add_member(0x3E3B);
    w.grant(
        file,
        AclSubject::User(member.actor_id),
        ShareRole::Viewer,
        false,
    );
    assert_eq!(
        blob.issuer.issue_for_link(&admitted, &tile).err(),
        Some(BlobDenyReason::Revoked)
    );
    let admitted = admit(&w, location, &session, &tile).expect("admitted again");
    let outstanding = blob
        .issuer
        .issue_for_link(&admitted, &tile)
        .expect("tile grant");

    // The owner revokes the link: the check hides it, the issuer refuses, and the grant
    // already handed out is refused when the Worker presents it.
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), folder, link_id))
        .expect("revoke link");
    assert_eq!(
        admit(&w, location, &session, &tile).err(),
        Some(Denied::Hidden)
    );
    assert_eq!(
        blob.issuer.issue_for_link(&admitted, &tile).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    let fenced = blob.authorize(&w, &outstanding, 2);
    assert!(!fenced.allowed);
    assert_eq!(fenced.reason, BlobDenyReason::Revoked);

    // Revoking a link from the blob side revokes the link itself, so both sides agree.
    let (second_link, second_token) = w.link(folder, &request);
    let (second_location, second_session) = w.open(&second_token);
    let admitted = admit(&w, second_location, &second_session, &tile).expect("admitted");
    assert!(blob.issuer.issue_for_link(&admitted, &tile).is_ok());
    assert_eq!(link_row(second_link), (false, 1));
    blob.authorizer
        .revoke_subject(&blob.rls, doc, &link_subject(second_link), w.owner.actor_id)
        .expect("blob-side revoke");
    assert_eq!(link_row(second_link), (true, 2));
    assert_eq!(
        admit(&w, second_location, &second_session, &tile).err(),
        Some(Denied::Hidden)
    );
    assert_eq!(
        blob.issuer.issue_for_link(&admitted, &tile).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    // An account's access is changed through the permissions service only.
    assert_eq!(
        blob.authorizer
            .revoke_subject(
                &blob.rls,
                doc,
                &user_subject(w.owner.actor_id),
                w.owner.actor_id
            )
            .err(),
        Some(BlobDenyReason::AccessDenied)
    );

    // Sharing audit records are links of the tenant's hash chain, next to the blob
    // gateway's own. Each one is also still queued for the audit pipeline.
    let chain = blob
        .store
        .tenant_audit_log(w.sc.tenant_id)
        .expect("audit chain");
    assert!(verify_audit_chain(&chain));
    let codes: Vec<&str> = chain.iter().map(|entry| entry.event.as_str()).collect();
    let shared = codes
        .iter()
        .filter(|code| code.starts_with("share."))
        .count();
    assert_eq!(shared, w.audit_events().len());
    for expected in [
        "share.link.create",
        "share.grant.put",
        "share.link.revoke",
        "drive.blob_revoke",
    ] {
        assert!(codes.contains(&expected));
    }
    let revoke = chain
        .iter()
        .find(|entry| entry.event == "share.link.revoke")
        .expect("link revoke record");
    assert_eq!(
        (revoke.doc_id, revoke.actor_id, revoke.workspace_id),
        (DocumentId(folder.0), w.owner.actor_id, w.sc.workspace_id)
    );
}

/// Whether a type serves blob grants, decided at compile time: the inherent constant
/// exists only for a [`DriveStore`], and the trait's default answers for anything else.
// Never built: only its constants are read.
#[allow(dead_code)]
struct Probe<T>(PhantomData<T>);

trait DoesNotServe {
    const SERVES: bool = false;
}

impl<T> DoesNotServe for T {}

impl<T: DriveStore> Probe<T> {
    const SERVES: bool = true;
}

#[test]
fn a_store_serves_grants_only_once_the_acl_is_wired() {
    // `PgDriveStore::connect` returns a builder that is not a `DriveStore`: nothing can
    // issue or authorize a grant through it. Only `with_acl_authority` (or, in tests,
    // `standalone`) yields the store.
    let serves = [
        Probe::<PgDriveStoreBuilder>::SERVES,
        Probe::<PgDriveStore>::SERVES,
    ];
    assert_eq!(serves, [false, true]);
}

#[test]
fn an_unrelated_access_change_asks_for_a_fresh_grant_and_a_revocation_still_revokes() {
    let Some(w) = World::new("blobepoch") else {
        return;
    };
    let file = w.file(w.root, "عقد.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let editor = w.add_member(0xED17);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    let row_version = || -> String {
        w.db.connect_superuser()
            .query_one(
                "SELECT xmin::text FROM drive_access_grants \
                  WHERE doc_id = $1 AND subject_id = $2",
                &[&file.0, &user_subject(editor.actor_id)],
            )
            .expect("projected row")
            .get(0)
    };

    // With nothing changed, projecting the row again writes nothing.
    let first = blob
        .issue(&blob.account(&editor), &native)
        .expect("first grant");
    let written = row_version();
    let second = blob
        .issue(&blob.account(&editor), &native)
        .expect("second grant");
    assert_eq!(row_version(), written);

    // Another member gets access: the workspace epoch moves, but the editor lost
    // nothing. Their grant in hand is refused as stale, which the client retries with a
    // fresh grant, not as revoked.
    let other = w.add_member(0x3E3B);
    w.grant(
        file,
        AclSubject::User(other.actor_id),
        ShareRole::Viewer,
        false,
    );
    let stale = blob.authorize(&w, &first, 1);
    assert!(!stale.allowed);
    assert_eq!(stale.reason, BlobDenyReason::EpochMismatch);
    let fresh = blob
        .issue(&blob.account(&editor), &native)
        .expect("fresh grant");
    assert!(blob.authorize(&w, &fresh, 2).allowed);

    // Taking the editor's access away is still a revocation.
    w.try_app(|tx| {
        w.perms.delete(
            tx,
            &w.owner,
            w.op(),
            file,
            AclSubject::User(editor.actor_id),
        )
    })
    .expect("revoke the grant");
    let gone = blob.authorize(&w, &second, 3);
    assert!(!gone.allowed);
    assert_eq!(gone.reason, BlobDenyReason::Revoked);
}

#[test]
fn revoking_a_link_from_both_sides_at_once_never_deadlocks() {
    let Some(w) = World::new("blobrace") else {
        return;
    };
    let file = w.file(w.root, "سباق.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let (db, links, authorizer, sc, owner) = (&w.db, &w.links, &blob.authorizer, w.sc, w.owner);
    for round in 0..8 {
        let (link_id, token) = w.link(file, &request);
        // The link holds a grant, so the blob side has a row to revoke.
        let (location, session) = w.open(&token);
        let admitted = admit(&w, location, &session, &tile).expect("tile admitted");
        let _grant = blob
            .issuer
            .issue_for_link(&admitted, &tile)
            .expect("tile grant");
        let op = w.op();
        let barrier = Barrier::new(2);
        let (sharing, blob_side) = std::thread::scope(|threads| {
            let sharing = threads.spawn(|| {
                let (mut client, verified) = db.connect_app();
                barrier.wait();
                try_tx(&mut client, &verified, sc, |tx| {
                    links.revoke(tx, &owner, op, file, link_id)
                })
            });
            let blob_side = threads.spawn(|| {
                barrier.wait();
                authorizer.revoke_subject(&blob.rls, doc, &link_subject(link_id), owner.actor_id)
            });
            (
                sharing.join().expect("sharing thread"),
                blob_side.join().expect("blob thread"),
            )
        });
        // Whichever side went first, the other waited for it and found the link revoked.
        // Neither failed on a lock.
        assert!(
            sharing.as_ref().map_or_else(
                |err| err.code == maktab_protocol::drive::DriveErrorCode::NotFound,
                |_| true
            ),
            "round {round}: {sharing:?}"
        );
        assert!(blob_side.is_ok(), "round {round}: {blob_side:?}");
        let revoked: bool =
            w.db.connect_superuser()
                .query_one(
                    "SELECT revoked_at IS NOT NULL FROM share_links WHERE link_id = $1",
                    &[&link_id.0],
                )
                .expect("link row")
                .get(0);
        assert!(revoked);
    }
}

#[test]
fn a_ledger_entry_that_cannot_be_applied_does_not_stop_the_others() {
    let Some(w) = World::new("blobledger") else {
        return;
    };
    let file = w.file(w.root, "سجل.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let editor = w.add_member(0xED17);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    let _grant = blob
        .issue(&blob.account(&editor), &native)
        .expect("the row exists");
    let epoch = || -> i64 {
        w.db.connect_superuser()
            .query_one(
                "SELECT epoch FROM drive_grant_epochs WHERE region = 'eu'",
                &[],
            )
            .expect("grant epoch")
            .get(0)
    };
    let before = epoch();
    let entry = |region: BlobRegion| RevocationLedgerEntry {
        region,
        tenant_id: w.sc.tenant_id,
        workspace_id: w.sc.workspace_id,
        doc_id: doc,
        subject_id: user_subject(editor.actor_id),
        min_generation: 1000,
        revoked_at: w.clock.now(),
    };

    // An entry of another region cannot be applied here. The entry of this region is
    // applied anyway, the epoch rotates, and the caller still learns of the failure.
    assert_eq!(
        blob.authorizer
            .reconcile_after_restore(
                &[entry(BlobRegion::Us), entry(BlobRegion::Eu)],
                w.owner.actor_id
            )
            .err(),
        Some(BlobDenyReason::ResidencyViolation)
    );
    let row: (bool, i64) = {
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT revoked, generation FROM drive_access_grants \
                      WHERE doc_id = $1 AND subject_id = $2",
                    &[&file.0, &user_subject(editor.actor_id)],
                )
                .expect("access row");
        (row.get(0), row.get(1))
    };
    assert_eq!(row, (true, 1000));
    assert_eq!(epoch(), before + 1);
    let chain = blob
        .store
        .tenant_audit_log(w.sc.tenant_id)
        .expect("audit chain");
    assert!(verify_audit_chain(&chain));
    assert_eq!(
        chain
            .iter()
            .filter(|entry| entry.event == "drive.epoch_reconcile")
            .count(),
        1
    );

    // The restored ACL still names the editor, but the revocation holds: asking for a
    // grant projects the ACL again and is refused.
    assert_eq!(
        blob.issue(&blob.account(&editor), &native).err(),
        Some(BlobDenyReason::Revoked)
    );
    // A retry applies nothing twice and writes no second record. An entry whose
    // workspace this database never had (a restore older than the workspace) is
    // nothing to undo, so it does not fail the reconcile.
    let lost = RevocationLedgerEntry {
        workspace_id: maktab_protocol::WorkspaceId(w.fresh()),
        subject_id: link_subject(LinkId(w.fresh())),
        ..entry(BlobRegion::Eu)
    };
    blob.authorizer
        .reconcile_after_restore(&[entry(BlobRegion::Eu), lost], w.owner.actor_id)
        .expect("a retry and an unknown workspace reconcile");
    let reconciled = |blob: &BlobSide| {
        blob.store
            .tenant_audit_log(w.sc.tenant_id)
            .expect("audit chain")
            .iter()
            .filter(|entry| entry.event == "drive.epoch_reconcile")
            .count()
    };
    assert_eq!(reconciled(&blob), 1);
    assert_eq!(
        blob.issue(&blob.account(&editor), &native).err(),
        Some(BlobDenyReason::Revoked)
    );
    // A change to the ACL after the restore decides again.
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Viewer,
        false,
    );
    // A viewer now: the tile, not the source.
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    assert!(blob.issue(&blob.account(&editor), &tile).is_ok());
}

#[test]
fn reconcile_never_holds_the_audit_lock_into_the_next_workspace() {
    let Some(w) = World::new("blobreconcile") else {
        return;
    };
    let file = w.file(w.root, "أول.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    // A second workspace of the same tenant, so both share one audit chain and its lock.
    // Its id sorts after the first, so the reconcile reaches it second.
    let second = maktab_protocol::drive::DriveScope {
        workspace_id: maktab_protocol::WorkspaceId(Uuid::from_u128(0x0000_0202)),
        ..w.sc
    };
    let second_root = ItemId(Uuid::from_u128(0x2202));
    w.bootstrap(second, second_root, w.owner);
    let second_file = w.file_in(second, second_root, "ثان.docx");
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let (first_link, second_link) = (LinkId(w.fresh()), LinkId(w.fresh()));
    w.app_in(w.sc, |tx| {
        w.links
            .create(tx, &w.owner, w.op(), file, first_link, &request)
    })
    .expect("link in the first workspace");
    w.app_in(second, |tx| {
        w.links
            .create(tx, &w.owner, w.op(), second_file, second_link, &request)
    })
    .expect("link in the second workspace");
    let entry = |scope: maktab_protocol::drive::DriveScope, doc: ItemId, link: LinkId| {
        RevocationLedgerEntry {
            region: BlobRegion::Eu,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id: DocumentId(doc.0),
            subject_id: link_subject(link),
            min_generation: 1,
            revoked_at: w.clock.now(),
        }
    };
    let ledger = [
        entry(w.sc, file, first_link),
        entry(second, second_file, second_link),
    ];

    // A sharing change in the second workspace holds its row, as every sharing change
    // does first.
    let mut holder = w.db.connect_superuser();
    let mut held = holder.transaction().expect("holder transaction");
    held.execute(
        "SELECT 1 FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
        &[&second.tenant_id.0, &second.workspace_id.0],
    )
    .expect("hold the second workspace");
    let mut watcher = w.db.connect_superuser();
    let reconciled = std::thread::scope(|threads| {
        let reconcile = threads.spawn(|| {
            blob.authorizer
                .reconcile_after_restore(&ledger, w.owner.actor_id)
        });
        // Wait until the reconcile has written the first workspace's record and waits
        // for the second workspace's row.
        let waiting = (0..2_000).any(|_| {
            let blocked: i64 = watcher
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity \
                      WHERE datname = current_database() AND wait_event_type = 'Lock'",
                    &[],
                )
                .expect("lock waits")
                .get(0);
            blocked > 0 || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                false
            }
        });
        assert!(waiting, "the reconcile never reached the second workspace");
        // The sharing change now needs the tenant's audit lock, as its record comes
        // last. The reconcile must not be holding it from the first workspace.
        held.execute("SET LOCAL lock_timeout = '5s'", &[])
            .expect("lock timeout");
        let chain = format!("maktab.drive.audit:{}", second.tenant_id.0);
        let audit_lock = held.execute(
            "SELECT pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended($1, 0))",
            &[&chain],
        );
        assert!(
            audit_lock.is_ok(),
            "the reconcile still held the audit lock: {audit_lock:?}"
        );
        held.commit().expect("release the second workspace");
        reconcile.join().expect("reconcile thread")
    });
    assert!(reconciled.is_ok(), "{reconciled:?}");
    let chain = blob
        .store
        .tenant_audit_log(w.sc.tenant_id)
        .expect("audit chain");
    assert!(verify_audit_chain(&chain));
    assert_eq!(
        chain
            .iter()
            .filter(|entry| entry.event == "drive.epoch_reconcile")
            .count(),
        2
    );
}

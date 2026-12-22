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
use maktab_crypto::share::ShareToken;
use maktab_crypto::{base64url_encode, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::acl::Permissions;
use maktab_protocol::drive::{BlobId, BlobPurpose, DriveErrorCode, ItemId, StorageMac};
use maktab_protocol::drive_gateway::{
    AuthorizeBlobRequest, AuthorizeBlobResponse, BlobDenyReason, BlobMethod, BlobProofClaims,
    BlobRegion, BlobRepresentation, ByteInterval, RolloutMode, CHANNEL_AUTH_HEADER,
    INTERNAL_AUTHORIZE_PATH,
};
use maktab_protocol::sharing::{
    CreateInviteRequest, InviteId, LinkAudience, LinkId, PatchLinkRequest, PutPermissionRequest,
    ShareRole,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion, RequestId};
use maktab_server::clock::Clock;
use maktab_server::drive::acl::{AclRevocation, MemberRow, Standing};
use maktab_server::drive::acl::{AclSubject, Actor, Denied, IdentityFence};
use maktab_server::drive::gateway::authorize_blob::BlobAuthorizer;
use maktab_server::drive::gateway::grants::{
    AuthenticatedCaller, BlobGrantIssuer, IssueGrantRequest, IssuedBlobGrant, LinkBlobCaller,
};
use maktab_server::drive::gateway::pg_store::{PgDriveStore, PgDriveStoreBuilder};
use maktab_server::drive::gateway::{
    verify_audit_chain, AccessGrantRow, BlobDocumentRow, DriveStore, GrantKeyRing,
    RevocationLedgerEntry, RevocationLedgerSink, RlsScope,
};
use maktab_server::drive::invites::InviteLocation;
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
                w.ledger.clone(),
            )
            .expect("blob store")
            .with_admin_connection(w.db.admin_role_url())
            .expect("admin connection")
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
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1 AND NOT granted)",
                &[&pid],
            )
            .expect("locks");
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
    w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, viewer.actor_id));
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
        items: Vec::new(),
        entry_id: Uuid::from_u128(0xE1),
        region,
        tenant_id: w.sc.tenant_id,
        workspace_id: w.sc.workspace_id,
        doc_id: doc,
        subject_id: user_subject(editor.actor_id),
        min_generation: 1000,
        revoked_at: w.clock.now(),
        // The owner took the editor's grant away, at an epoch this database never saw.
        acl: Some(AclRevocation::Grant {
            item_id: file,
            subject: AclSubject::User(editor.actor_id),
            kept: None,
        }),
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

    // The reconcile took the editor's grant out of the restored ACL: asking for a grant
    // projects the ACL again and finds no access at all.
    assert_eq!(
        blob.issue(&blob.account(&editor), &native).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    // A retry applies nothing twice and writes no second record. An entry whose
    // workspace this database never had (a restore older than the workspace) is
    // nothing to undo, so it does not fail the reconcile.
    let lost = RevocationLedgerEntry {
        workspace_id: maktab_protocol::WorkspaceId(w.fresh()),
        subject_id: link_subject(LinkId(w.fresh())),
        acl: None,
        ..entry(BlobRegion::Eu)
    };
    let lost_account = RevocationLedgerEntry {
        workspace_id: maktab_protocol::WorkspaceId(w.fresh()),
        ..entry(BlobRegion::Eu)
    };
    blob.authorizer
        .reconcile_after_restore(
            &[entry(BlobRegion::Eu), lost, lost_account],
            w.owner.actor_id,
        )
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
        Some(BlobDenyReason::AccessDenied)
    );
    // The revocation holds whatever else changes in the workspace afterwards: the ACL
    // itself was corrected, so an unrelated change decides the same way.
    w.add_member(0x0DD5);
    assert_eq!(
        blob.issue(&blob.account(&editor), &native).err(),
        Some(BlobDenyReason::AccessDenied)
    );
    // Only granting the editor again brings access back.
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    assert!(blob.issue(&blob.account(&editor), &native).is_ok());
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
            items: Vec::new(),
            entry_id: w.fresh(),
            region: BlobRegion::Eu,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id: DocumentId(doc.0),
            subject_id: link_subject(link),
            min_generation: 1,
            revoked_at: w.clock.now(),
            acl: None,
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
                    "SELECT count(*) FROM pg_locks l \
                      WHERE NOT l.granted \
                        AND l.pid IN ( \
                            SELECT l2.pid FROM pg_locks l2 \
                              JOIN pg_database d ON d.oid = l2.database \
                             WHERE d.datname = current_database() \
                        )",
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

/// Take a backup of every table in `public`, as a snapshot of the regional database would.
fn backup(w: &World) {
    let mut client = w.db.connect_superuser();
    let mut script = String::from("BEGIN; CREATE SCHEMA IF NOT EXISTS backup_snap;");
    for (table, _) in public_tables_topo(&mut client) {
        script += &format!(
            "DROP TABLE IF EXISTS backup_snap.{table}; \
             CREATE TABLE backup_snap.{table} AS TABLE public.{table};"
        );
    }
    client
        .batch_execute(&format!("{script} COMMIT;"))
        .expect("back up tables");
}

/// Put the backup back, as a restore of the database would. The revocation ledger lives
/// outside the database and keeps every entry.
fn restore(w: &World) {
    let mut client = w.db.connect_superuser();
    let ordered = public_tables_topo(&mut client);
    let mut script = String::from("BEGIN; SET CONSTRAINTS ALL DEFERRED;");
    for (table, _) in &ordered {
        script += &format!("ALTER TABLE public.{table} DISABLE TRIGGER USER;");
    }
    let list = ordered
        .iter()
        .map(|(t, _)| format!("public.{t}"))
        .collect::<Vec<_>>()
        .join(", ");
    if !list.is_empty() {
        script += &format!("TRUNCATE TABLE {list} CASCADE;");
    }
    for (table, columns) in &ordered {
        if table == "drive_items" {
            script += &format!(
                "WITH RECURSIVE ordered AS ( \
                     SELECT *, 0 AS _ord FROM backup_snap.drive_items WHERE parent_id IS NULL \
                     UNION ALL \
                     SELECT c.*, o._ord + 1 FROM backup_snap.drive_items c \
                       JOIN ordered o ON o.tenant_id = c.tenant_id \
                        AND o.workspace_id = c.workspace_id AND o.item_id = c.parent_id \
                 ) \
                 INSERT INTO public.drive_items ({columns}) \
                 SELECT {columns} FROM ordered ORDER BY _ord;"
            );
        } else if table == "versions" {
            script += &format!(
                "INSERT INTO public.versions ({columns}) \
                 SELECT {columns} FROM backup_snap.versions ORDER BY seq ASC;"
            );
        } else {
            script += &format!(
                "INSERT INTO public.{table} ({columns}) \
                 SELECT {columns} FROM backup_snap.{table};"
            );
        }
    }
    script += "SET CONSTRAINTS ALL IMMEDIATE;";
    for (table, _) in &ordered {
        script += &format!("ALTER TABLE public.{table} ENABLE TRIGGER USER;");
    }
    client
        .batch_execute(&format!("{script} COMMIT;"))
        .expect("restore");
}

/// Every regular table in `public` in parent-before-child foreign-key order (excluding
/// self-FKs and the deferrable `own_head` cycle).
fn public_tables_topo(client: &mut postgres::Client) -> Vec<(String, String)> {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    let rows = client
        .query(
            "SELECT c.relname::text, \
                    string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum) \
               FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
                AND c.relname NOT IN ('drive_grant_epochs', 'schema_migrations') \
                AND a.attnum > 0 AND NOT a.attisdropped AND a.attgenerated = '' \
              GROUP BY c.relname ORDER BY 1",
            &[],
        )
        .expect("tables");
    let mut cols: BTreeMap<String, String> = BTreeMap::new();
    let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
    let mut children: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        let name: String = row.get(0);
        let col_list: String = row.get(1);
        cols.insert(name.clone(), col_list);
        indeg.insert(name.clone(), 0);
        children.entry(name).or_default();
    }
    let edges = client
        .query(
            "SELECT DISTINCT child.relname::text, parent.relname::text \
               FROM pg_constraint con \
               JOIN pg_class child ON child.oid = con.conrelid \
               JOIN pg_class parent ON parent.oid = con.confrelid \
              WHERE con.contype = 'f' \
                AND con.connamespace = 'public'::regnamespace \
                AND con.conrelid <> con.confrelid \
                AND NOT con.condeferrable",
            &[],
        )
        .expect("fk edges");
    for row in edges {
        let child: String = row.get(0);
        let parent: String = row.get(1);
        if cols.contains_key(&child)
            && cols.contains_key(&parent)
            && children.entry(parent).or_default().insert(child.clone())
        {
            *indeg.entry(child).or_default() += 1;
        }
    }
    let mut queue: VecDeque<String> = indeg
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut out = Vec::with_capacity(cols.len());
    while let Some(name) = queue.pop_front() {
        if let Some(col_list) = cols.remove(&name) {
            out.push((name.clone(), col_list));
        }
        if let Some(kids) = children.get(&name) {
            for kid in kids {
                let d = indeg.get_mut(kid).unwrap();
                *d -= 1;
                if *d == 0 {
                    queue.push_back(kid.clone());
                }
            }
        }
    }
    for (name, col_list) in cols {
        out.push((name, col_list));
    }
    out
}

/// What a restart does: fence every workspace whose database has not applied all of its
/// ledgered changes. Returns the number of workspaces fenced.
fn startup(w: &World, blob: &BlobSide) -> usize {
    blob.store
        .fence_unreconciled_workspaces(&w.ledger.read_all().expect("ledger"))
        .expect("fence")
}

fn reconcile(w: &World, blob: &BlobSide) {
    blob.authorizer
        .reconcile_after_restore(&w.ledger.read_all().expect("ledger"), w.owner.actor_id)
        .expect("reconcile");
}

/// An unrelated sharing change: the owner shares another file with another colleague.
fn share_something_else(w: &World, id: u128) {
    let other = w.file(w.root, "غير.docx");
    let colleague = w.add_member(id);
    w.grant(
        other,
        AclSubject::User(colleague.actor_id),
        ShareRole::Viewer,
        false,
    );
}

/// One access revocation made through the Drive permissions service or the identity
/// fence, checked across a restore from a backup taken before it:
///
/// 1. the revocation appends one ledger entry, for `ledger_subject`, in its transaction;
/// 2. the restored database grants the account again (the gap this closes);
/// 3. the reconcile corrects the restored database from the ledger: the account is
///    refused, through the blob gateway and the Drive API alike, while the owner reads;
/// 4. an unrelated change afterwards does not bring the access back;
/// 5. only granting the same account again (`regrant`) does.
fn revocation_survives_a_restore(
    suffix: &str,
    grant: impl FnOnce(&World, ItemId) -> Actor,
    revoke: impl FnOnce(&World, &Actor, ItemId),
    ledger_subject: impl FnOnce(&World, &Actor) -> String,
    regrant: impl FnOnce(&World, &Actor, ItemId),
    revoked_on_folder: bool,
) {
    let Some(w) = World::new(suffix) else {
        return;
    };
    let folder = w.folder(w.root, "مشترك");
    let file = w.file(folder, "خطة.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let who = grant(&w, folder);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_ok(),
        "the account reads before the revocation"
    );

    backup(&w);
    let before = w.ledger.read_all().expect("ledger").len();
    revoke(&w, &who, folder);
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
    let ledger = w.ledger.read_all().expect("ledger");
    assert_eq!(ledger.len(), before + 1, "one ledger entry per revocation");
    let entry = ledger.last().expect("the new entry");
    assert_eq!(entry.subject_id, ledger_subject(&w, &who));
    assert!(entry.acl.is_some(), "the entry names the change");
    assert_eq!(entry.region, BlobRegion::Eu);
    assert_eq!(
        (entry.tenant_id, entry.workspace_id),
        (w.sc.tenant_id, w.sc.workspace_id)
    );
    let expected_root = if revoked_on_folder {
        folder.0
    } else {
        Uuid::nil()
    };
    assert_eq!(entry.doc_id.0, expected_root);
    let epoch: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&w.sc.tenant_id.0, &w.sc.workspace_id.0],
            )
            .expect("epoch")
            .get(0);
    assert_eq!(entry.min_generation, epoch as u64, "at the epoch it raised");

    // The database goes back to before the revocation. Unfenced, it grants again.
    restore(&w);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_ok(),
        "the restored ACL grants what was revoked"
    );
    // Startup finds a ledgered change the database has not applied and fences the
    // workspace: nothing in it is decided until the reconcile has run.
    startup(&w, &blob);
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
    assert!(blob.issue(&blob.account(&w.owner), &native).is_err());
    assert_eq!(
        w.permissions(&w.owner, folder).err().map(|err| err.code),
        Some(DriveErrorCode::Unavailable),
        "the Drive API refuses in a fenced workspace"
    );

    // The reconcile corrects the restored database: refused again, everywhere.
    reconcile(&w, &blob);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_err(),
        "the revocation is back after the restore"
    );
    assert_eq!(w.role_of(&who, folder), None, "the Drive API agrees");
    assert_eq!(
        w.role_of(&w.owner, folder),
        Some(ShareRole::Owner),
        "the reconcile lifts the fence"
    );
    assert!(blob.issue(&blob.account(&w.owner), &native).is_ok());
    let chain = blob
        .store
        .tenant_audit_log(w.sc.tenant_id)
        .expect("audit chain");
    assert!(verify_audit_chain(&chain));
    let records = |blob: &BlobSide| {
        blob.store
            .tenant_audit_log(w.sc.tenant_id)
            .expect("audit chain")
            .iter()
            .filter(|entry| entry.event == "drive.epoch_reconcile")
            .count()
    };
    let reconciled = records(&blob);
    assert!(reconciled > 0);
    // A retry changes nothing, writes no record and still refuses.
    reconcile(&w, &blob);
    assert_eq!(records(&blob), reconciled);
    assert!(blob.issue(&blob.account(&who), &tile).is_err());

    // An unrelated change in the workspace does not bring the access back.
    share_something_else(&w, 0xC4A9);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_err(),
        "an unrelated change re-opened the revoked account"
    );
    assert_eq!(w.role_of(&who, folder), None);

    // Granting the same account again does.
    regrant(&w, &who, folder);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_ok(),
        "the account reads once granted again"
    );
}

fn viewer_on(w: &World, item: ItemId, id: u128) -> Actor {
    let who = w.add_member(id);
    w.grant(
        item,
        AclSubject::User(who.actor_id),
        ShareRole::Viewer,
        false,
    );
    who
}

fn regrant_viewer(w: &World, who: &Actor, folder: ItemId) {
    w.grant(
        folder,
        AclSubject::User(who.actor_id),
        ShareRole::Viewer,
        false,
    );
}

fn member_again(w: &World, who: &Actor) {
    w.admin(|tx| {
        IdentityFence::put_member(
            tx,
            &w.authority,
            who.actor_id,
            MemberRow {
                standing: Standing::Member,
                active: true,
                expires_at: None,
            },
        )
    });
}

fn group(id: u128) -> maktab_protocol::sharing::GroupId {
    maktab_protocol::sharing::GroupId(Uuid::from_u128(id))
}

#[test]
fn a_removed_direct_grant_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoredirect",
        |w, folder| viewer_on(w, folder, 0xD1EC),
        |w, who, folder| {
            w.try_app(|tx| {
                w.perms
                    .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
            })
            .expect("remove the grant");
        },
        |_, who| user_subject(who.actor_id),
        regrant_viewer,
        true,
    );
}

#[test]
fn a_grant_lowered_below_read_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restorelower",
        |w, folder| viewer_on(w, folder, 0x10E3),
        |w, who, folder| {
            // Signer only: no read access left.
            w.grant(
                folder,
                AclSubject::User(who.actor_id),
                ShareRole::None,
                true,
            );
        },
        |_, who| user_subject(who.actor_id),
        regrant_viewer,
        true,
    );
}

#[test]
fn a_removed_group_grant_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoregroupgrant",
        |w, folder| {
            let who = w.add_member(0x6A01);
            let group = w.add_group(0x6A6A, &[&who]);
            w.grant(folder, AclSubject::Group(group), ShareRole::Viewer, false);
            who
        },
        |w, _, folder| {
            w.try_app(|tx| {
                w.perms.delete(
                    tx,
                    &w.owner,
                    w.op(),
                    folder,
                    AclSubject::Group(group(0x6A6A)),
                )
            })
            .expect("remove the group's grant");
        },
        |_, _| format!("group:{}", Uuid::from_u128(0x6A6A)),
        |w, _, folder| {
            w.grant(
                folder,
                AclSubject::Group(group(0x6A6A)),
                ShareRole::Viewer,
                false,
            );
        },
        true,
    );
}

#[test]
fn a_removed_group_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoregroup",
        |w, folder| {
            let who = w.add_member(0x6B01);
            let group = w.add_group(0x6B6B, &[&who]);
            w.grant(folder, AclSubject::Group(group), ShareRole::Viewer, false);
            who
        },
        |w, _, _| {
            w.admin(|tx| IdentityFence::remove_group(tx, &w.authority, group(0x6B6B)));
        },
        |_, _| format!("group:{}", Uuid::from_u128(0x6B6B)),
        |w, who, folder| {
            let again = w.add_group(0x6B6C, &[who]);
            w.grant(folder, AclSubject::Group(again), ShareRole::Viewer, false);
        },
        false,
    );
}

#[test]
fn a_removed_group_membership_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoregroupmember",
        |w, folder| {
            let who = w.add_member(0x6C01);
            let group = w.add_group(0x6C6C, &[&who]);
            w.grant(folder, AclSubject::Group(group), ShareRole::Viewer, false);
            who
        },
        |w, who, _| {
            w.admin(|tx| {
                IdentityFence::remove_group_member(tx, &w.authority, group(0x6C6C), who.actor_id)
            });
        },
        |_, who| user_subject(who.actor_id),
        |w, who, _| {
            w.admin(|tx| IdentityFence::put_group_member(tx, group(0x6C6C), who.actor_id));
        },
        false,
    );
}

#[test]
fn a_removed_workspace_member_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoremember",
        |w, folder| viewer_on(w, folder, 0x3E3B),
        |w, who, _| {
            w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, who.actor_id));
        },
        |_, who| format!("member:{}", who.actor_id.0),
        |w, who, folder| {
            member_again(w, who);
            regrant_viewer(w, who, folder);
        },
        false,
    );
}

#[test]
fn a_deactivated_member_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoredeactivated",
        |w, folder| viewer_on(w, folder, 0xDEAC),
        |w, who, _| {
            w.admin(|tx| {
                IdentityFence::put_member(
                    tx,
                    &w.authority,
                    who.actor_id,
                    MemberRow {
                        standing: Standing::Member,
                        active: false,
                        expires_at: None,
                    },
                )
            });
        },
        |_, who| format!("member:{}", who.actor_id.0),
        |w, who, _| member_again(w, who),
        false,
    );
}

#[test]
fn a_member_made_guest_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoreguest",
        // A workspace-wide grant reaches members, never guests.
        |w, folder| {
            let who = w.add_member(0x6E57);
            w.grant(folder, AclSubject::Workspace, ShareRole::Viewer, false);
            who
        },
        |w, who, _| {
            w.admin(|tx| {
                IdentityFence::put_member(
                    tx,
                    &w.authority,
                    who.actor_id,
                    MemberRow {
                        standing: Standing::Guest,
                        active: true,
                        expires_at: None,
                    },
                )
            });
        },
        |_, who| user_subject(who.actor_id),
        |w, who, _| member_again(w, who),
        false,
    );
}

#[test]
fn a_restricted_boundary_stays_revoked_after_a_restore() {
    revocation_survives_a_restore(
        "restoreboundary",
        // Granted above the folder: the folder inherits it until it is restricted.
        |w, _| viewer_on(w, w.root, 0xB0D7),
        |w, _, folder| {
            w.try_app(|tx| {
                w.perms.set_boundary(
                    tx,
                    &w.owner,
                    w.op(),
                    folder,
                    maktab_protocol::drive::AccessBoundary::Restricted,
                )
            })
            .expect("restrict the folder");
        },
        |w, _| format!("workspace:{}", w.sc.workspace_id.0),
        regrant_viewer,
        true,
    );
}

#[test]
fn a_lowered_editor_stays_a_viewer_after_a_restore() {
    let Some(w) = World::new("restoredowngrade") else {
        return;
    };
    let folder = w.folder(w.root, "تحرير");
    let file = w.file(folder, "مسودة.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let native = blob.read(doc, BlobRepresentation::CiphertextChunk);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let who = w.add_member(0xED1D);
    w.grant(
        folder,
        AclSubject::User(who.actor_id),
        ShareRole::Editor,
        false,
    );
    assert!(blob.issue(&blob.account(&who), &native).is_ok());
    backup(&w);
    w.grant(
        folder,
        AclSubject::User(who.actor_id),
        ShareRole::Viewer,
        false,
    );
    assert!(blob.issue(&blob.account(&who), &native).is_err());
    let entry = w.ledger.read_all().expect("ledger").pop().expect("entry");
    assert_eq!(
        entry.acl,
        Some(AclRevocation::Grant {
            item_id: folder,
            subject: AclSubject::User(who.actor_id),
            kept: Some((ShareRole::Viewer, false)),
        })
    );
    restore(&w);
    assert!(
        blob.issue(&blob.account(&who), &native).is_ok(),
        "the restored ACL makes them an editor again"
    );
    reconcile(&w, &blob);
    assert_eq!(w.role_of(&who, folder), Some(ShareRole::Viewer));
    assert!(blob.issue(&blob.account(&who), &native).is_err());
    share_something_else(&w, 0xD0E5);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_ok(),
        "still a viewer"
    );
    assert!(
        blob.issue(&blob.account(&who), &native).is_err(),
        "an unrelated change does not make them an editor again"
    );
}

#[test]
fn a_transferred_item_stays_with_its_new_owner_after_a_restore() {
    let Some(w) = World::new("restoretransfer") else {
        return;
    };
    let former = w.add_member(0xF0E3);
    let successor = w.add_member(0x5CCE);
    w.grant(
        w.root,
        AclSubject::User(former.actor_id),
        ShareRole::Editor,
        false,
    );
    let theirs = w.folder_by(&former, w.root, "لي");
    // Restricted: only the owner of the folder reaches it.
    w.try_app(|tx| {
        w.perms.set_boundary(
            tx,
            &former,
            w.op(),
            theirs,
            maktab_protocol::drive::AccessBoundary::Restricted,
        )
    })
    .expect("restrict the folder");
    assert_eq!(w.role_of(&former, theirs), Some(ShareRole::Owner));
    backup(&w);
    w.try_app(|tx| {
        w.perms
            .offer_transfer(tx, &former, w.op(), theirs, successor.actor_id)
    })
    .expect("offer");
    w.try_app(|tx| w.perms.accept_transfer(tx, &successor, w.op(), theirs))
        .expect("accept");
    assert_eq!(w.role_of(&former, theirs), None);
    let entry = w.ledger.read_all().expect("ledger").pop().expect("entry");
    assert_eq!(
        entry.acl,
        Some(AclRevocation::OwnerTransferred {
            item_id: theirs,
            from: former.actor_id,
            to: successor.actor_id,
        })
    );
    let other = w.file(w.root, "آخر.docx");
    w.add_version(other);
    let blob = BlobSide::new(&w, other);
    restore(&w);
    assert_eq!(w.role_of(&former, theirs), Some(ShareRole::Owner));
    reconcile(&w, &blob);
    assert_eq!(w.role_of(&former, theirs), None);
    assert_eq!(w.role_of(&successor, theirs), Some(ShareRole::Owner));
    share_something_else(&w, 0x7AF5);
    assert_eq!(w.role_of(&former, theirs), None);
}

#[test]
fn a_revoked_link_stays_revoked_after_a_restore() {
    let Some(w) = World::new("restorelink") else {
        return;
    };
    let file = w.file(w.root, "رابط.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let (link, _) = w.link(file, &request);
    backup(&w);
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link))
        .expect("revoke the link");
    let ledger = w.ledger.read_all().expect("ledger");
    assert_eq!(
        ledger.last().map(|entry| entry.subject_id.clone()),
        Some(link_subject(link))
    );
    restore(&w);
    assert!(!link_revoked(&w, link), "the restored link is live again");
    reconcile(&w, &blob);
    assert!(link_revoked(&w, link), "the reconcile revokes it again");
}

fn link_revoked(w: &World, link: LinkId) -> bool {
    w.db.connect_superuser()
        .query_one(
            "SELECT revoked_at IS NOT NULL FROM share_links WHERE link_id = $1",
            &[&link.0],
        )
        .expect("link row")
        .get(0)
}

#[test]
fn a_rotated_or_narrowed_link_is_not_reopened_by_a_restore() {
    let Some(w) = World::new("restorerotate") else {
        return;
    };
    let file = w.file(w.root, "تدوير.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let (rotated, leaked) = w.link(file, &request);
    let (extended, _) = w.link(file, &request);
    let patch = |link: LinkId, request: PatchLinkRequest| {
        w.try_app(|tx| w.links.patch(tx, &w.owner, w.op(), file, link, &request))
            .expect("patch the link");
    };
    // A later expiry only widens a link: nothing to keep across a restore.
    let before = w.ledger.read_all().expect("ledger").len();
    patch(
        extended,
        PatchLinkRequest {
            expires_at: Some(w.now().plus(7 * 24 * 3600)),
            ..PatchLinkRequest::default()
        },
    );
    assert_eq!(w.ledger.read_all().expect("ledger").len(), before);

    backup(&w);
    // The secret leaked: the owner rotates it.
    patch(
        rotated,
        PatchLinkRequest {
            rotate_secret: true,
            ..PatchLinkRequest::default()
        },
    );
    assert!(
        w.locate_link(&leaked).is_none(),
        "the leaked secret is dead"
    );
    let entry = w.ledger.read_all().expect("ledger").pop().expect("entry");
    assert_eq!(
        entry.acl,
        Some(AclRevocation::LinkChanged {
            item_id: file,
            link: rotated,
        })
    );
    restore(&w);
    assert!(
        w.locate_link(&leaked).is_some(),
        "the restored link takes the leaked secret again"
    );
    reconcile(&w, &blob);
    assert!(link_revoked(&w, rotated), "the reconcile closes it");
    assert!(!link_revoked(&w, extended), "a widened link stays open");
}

#[test]
fn a_revocation_whose_ledger_append_fails_is_not_made() {
    let Some(w) = World::new("ledgerdown") else {
        return;
    };
    let folder = w.folder(w.root, "مغلق");
    let who = viewer_on(&w, folder, 0x1ED6);
    w.ledger.set_failing(true);
    let refused = w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
    });
    assert!(refused.is_err(), "no revocation without its ledger entry");
    w.ledger.set_failing(false);
    assert_eq!(w.role_of(&who, folder), Some(ShareRole::Viewer));
}

#[test]
fn every_revocation_of_one_workspace_holds_after_a_restore() {
    let Some(w) = World::new("restoretwo") else {
        return;
    };
    let folder = w.folder(w.root, "اثنان");
    let file = w.file(folder, "أ.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let first = viewer_on(&w, folder, 0xF1);
    let second = viewer_on(&w, file, 0xF2);
    backup(&w);
    for (who, item) in [(&first, folder), (&second, file)] {
        w.try_app(|tx| {
            w.perms
                .delete(tx, &w.owner, w.op(), item, AclSubject::User(who.actor_id))
        })
        .expect("remove a grant");
    }
    let ledger = w.ledger.read_all().expect("ledger");
    let generations: Vec<u64> = ledger.iter().map(|entry| entry.min_generation).collect();
    assert!(generations[0] < generations[1]);
    restore(&w);
    blob.authorizer
        .reconcile_after_restore(&ledger, w.owner.actor_id)
        .expect("reconcile");
    assert!(blob.issue(&blob.account(&first), &tile).is_err());
    assert!(blob.issue(&blob.account(&second), &tile).is_err());
    share_something_else(&w, 0xF3);
    assert!(blob.issue(&blob.account(&first), &tile).is_err());
    assert!(blob.issue(&blob.account(&second), &tile).is_err());
}

#[test]
fn a_restore_newer_than_a_revocation_keeps_later_grants() {
    let Some(w) = World::new("restorenewer") else {
        return;
    };
    let folder = w.folder(w.root, "لاحق");
    let file = w.file(folder, "ب.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let who = viewer_on(&w, folder, 0x1A7E);
    // Revoked, then granted again, then backed up: the backup has both changes.
    w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
    })
    .expect("remove the grant");
    regrant_viewer(&w, &who, folder);
    backup(&w);
    restore(&w);
    reconcile(&w, &blob);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_ok(),
        "a revocation the backup already has is not made again"
    );
}

#[test]
fn a_reconcile_that_only_raises_a_revoked_row_writes_its_record() {
    let Some(w) = World::new("reconcilerow") else {
        return;
    };
    let file = w.file(w.root, "صف.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let (link, _) = w.link(file, &request);
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link))
        .expect("revoke the link");
    // The access row of the link was revoked at an old generation, and the link and the
    // epoch already carry the revocation: only the row is behind.
    w.db.connect_superuser()
        .execute(
            "INSERT INTO drive_access_grants \
               (tenant_id, workspace_id, doc_id, subject_id, actor_id, role, generation, revoked) \
             VALUES ($1, $2, $3, $4, $5, 'viewer', 1, true)",
            &[
                &w.sc.tenant_id.0,
                &w.sc.workspace_id.0,
                &file.0,
                &link_subject(link),
                &link.0,
            ],
        )
        .expect("an old revoked row");
    // An entry this database has not applied (its id is fresh), whose link and epoch
    // the database already carry. The reconcile fences the workspace for it, and lifting a
    // fence always raises the epoch once more.
    let ledger = w.ledger.read_all().expect("ledger");
    let entry = RevocationLedgerEntry {
        entry_id: w.fresh(),
        ..ledger.last().expect("the link's entry").clone()
    };
    blob.authorizer
        .reconcile_after_restore(std::slice::from_ref(&entry), w.owner.actor_id)
        .expect("reconcile");
    let generation: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT generation FROM drive_access_grants WHERE doc_id = $1 AND subject_id = $2",
                &[&file.0, &link_subject(link)],
            )
            .expect("access row")
            .get(0);
    assert_eq!(generation as u64, entry.min_generation + 1);
    let records = blob
        .store
        .tenant_audit_log(w.sc.tenant_id)
        .expect("audit chain")
        .iter()
        .filter(|record| record.event == "drive.epoch_reconcile")
        .count();
    assert_eq!(records, 1, "raising the row is a change and is recorded");
}

// Review of #29 (f2f971f): each of these failed when a revocation only held until the
// next ACL change in the workspace.

fn restored_and_reconciled(
    suffix: &str,
    role: ShareRole,
) -> Option<(World, BlobSide, IssueGrantRequest, Actor, ItemId)> {
    let w = World::new(suffix)?;
    let folder = w.folder(w.root, "مشترك");
    let file = w.file(folder, "خطة.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let who = w.add_member(0xBAD1);
    w.grant(folder, AclSubject::User(who.actor_id), role, false);
    assert!(blob.issue(&blob.account(&who), &tile).is_ok());
    backup(&w);
    w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
    })
    .expect("remove the grant");
    restore(&w);
    reconcile(&w, &blob);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_err(),
        "held after reconcile"
    );
    Some((w, blob, tile, who, folder))
}

#[test]
fn an_unrelated_share_does_not_reopen_a_revoked_account() {
    let Some((w, blob, tile, who, _folder)) = restored_and_reconciled("reproa", ShareRole::Viewer)
    else {
        return;
    };
    // The owner shares an unrelated file with an unrelated colleague.
    let other_file = w.file(w.root, "غير.docx");
    let bystander = w.add_member(0xB57A);
    w.grant(
        other_file,
        AclSubject::User(bystander.actor_id),
        ShareRole::Viewer,
        false,
    );
    assert!(
        blob.issue(&blob.account(&who), &tile).is_err(),
        "an unrelated share re-opened the revoked account's blob access"
    );
}

#[test]
fn a_revoked_editor_cannot_lift_their_own_revocation() {
    let Some((w, blob, tile, who, folder)) = restored_and_reconciled("reprob", ShareRole::Editor)
    else {
        return;
    };
    let third = w.add_member(0x7A1D);
    let by_who = w.try_app(|tx| {
        w.perms.put(
            tx,
            &who,
            w.op(),
            folder,
            AclSubject::User(third.actor_id),
            PutPermissionRequest {
                role: ShareRole::Viewer,
                signer: false,
            },
        )
    });
    assert!(
        by_who.is_err(),
        "the revoked account can still change the ACL"
    );
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
}

#[test]
fn a_revoked_account_sees_nothing_through_the_drive_api() {
    let Some((w, _blob, _tile, who, folder)) = restored_and_reconciled("reproc", ShareRole::Viewer)
    else {
        return;
    };
    assert_eq!(
        w.role_of(&who, folder),
        None,
        "the revoked account still resolves a role through the Drive API"
    );
}

// Follow-up review: a change made between the restore and the reconcile must not
// re-open a revocation the backup does not have.

/// Retryable refusal of a fenced workspace.
fn assert_fenced<T: std::fmt::Debug>(result: Result<T, maktab_server::drive::DriveError>) {
    let err = result.expect_err("refused while the restore reconcile is pending");
    assert_eq!(err.code, DriveErrorCode::Unavailable, "a retryable refusal");
}

#[test]
fn changes_between_the_restore_and_the_reconcile_are_refused() {
    let Some(w) = World::new("restorefence") else {
        return;
    };
    let folder = w.folder(w.root, "مسيج");
    let file = w.file(folder, "سياج.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let who = viewer_on(&w, folder, 0xFE7C);
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let (link, _) = w.link(file, &request);
    let colleague = w.add_member(0xFE7D).actor_id;
    backup(&w);
    w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
    })
    .expect("remove the grant");
    // Every ledgered change is applied: a restart fences nothing.
    assert_eq!(startup(&w, &blob), 0);
    restore(&w);
    // The restore path marks every workspace the ledger names.
    let ledger = w.ledger.read_all().expect("ledger");
    assert_eq!(blob.store.mark_reconcile_pending(&ledger).expect("mark"), 1);
    assert_eq!(startup(&w, &blob), 0, "already fenced");

    // Sharing, link and membership changes are refused, revocations included.
    assert_fenced(w.try_app(|tx| {
        w.perms.put(
            tx,
            &w.owner,
            w.op(),
            w.root,
            AclSubject::User(colleague),
            PutPermissionRequest {
                role: ShareRole::Viewer,
                signer: false,
            },
        )
    }));
    assert_fenced(w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
    }));
    assert_fenced(w.try_app(|tx| {
        w.links
            .create(tx, &w.owner, w.op(), file, LinkId(w.fresh()), &request)
    }));
    assert_fenced(w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link)));
    assert_fenced(w.try_admin(|tx| IdentityFence::remove_member(tx, &w.authority, who.actor_id)));
    // Reads are refused too, through the Drive API and the blob gateway alike.
    assert_fenced(w.permissions(&w.owner, folder));
    assert_fenced(w.permissions(&who, folder));
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
    assert!(blob.issue(&blob.account(&w.owner), &tile).is_err());

    reconcile(&w, &blob);
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
    assert_eq!(w.role_of(&who, folder), None);
    assert!(blob.issue(&blob.account(&w.owner), &tile).is_ok());
    // Retried after the reconcile, the refused change goes through, and the revoked
    // account stays refused.
    w.grant(
        w.root,
        AclSubject::User(colleague),
        ShareRole::Viewer,
        false,
    );
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
    assert_eq!(startup(&w, &blob), 0, "nothing left to apply");
}

/// The failure the epoch comparison allowed: a change slips in between the restore and
/// the reconcile (here: no fence was set) and raises the restored epoch to the
/// revocation's generation, so the revocation looked like part of the backup.
#[test]
fn a_change_before_the_reconcile_does_not_hide_a_revocation() {
    let Some(w) = World::new("restoreslip") else {
        return;
    };
    let folder = w.folder(w.root, "منزلق");
    let file = w.file(folder, "ج.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let who = viewer_on(&w, folder, 0x5119);
    let bystander = w.add_member(0x5120);
    let other = w.file(w.root, "آخر.docx");
    backup(&w);
    let epoch = |w: &World| -> i64 {
        w.db.connect_superuser()
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&w.sc.tenant_id.0, &w.sc.workspace_id.0],
            )
            .expect("epoch")
            .get(0)
    };
    let restored = epoch(&w);
    w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), folder, AclSubject::User(who.actor_id))
    })
    .expect("remove the grant");
    let entry = w.ledger.read_all().expect("ledger").pop().expect("entry");
    restore(&w);
    // One unrelated change, with no fence in the way.
    w.grant(
        other,
        AclSubject::User(bystander.actor_id),
        ShareRole::Viewer,
        false,
    );
    assert!(
        epoch(&w) >= entry.min_generation as i64 && (entry.min_generation as i64) > restored,
        "the change raised the restored epoch to the revocation's"
    );
    reconcile(&w, &blob);
    assert!(
        blob.issue(&blob.account(&who), &tile).is_err(),
        "the revocation the backup lacks is made again"
    );
    assert_eq!(w.role_of(&who, folder), None);
    share_something_else(&w, 0x5121);
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
}

/// A ledger entry whose change never committed (the append succeeded, the commit did
/// not) fences the workspace at startup, and the reconcile makes the change: fails
/// closed.
#[test]
fn a_phantom_ledger_entry_fences_and_is_made_by_the_reconcile() {
    let Some(w) = World::new("restorephantom") else {
        return;
    };
    let folder = w.folder(w.root, "شبح");
    let file = w.file(folder, "د.docx");
    w.add_version(file);
    let doc = DocumentId(file.0);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(doc, BlobRepresentation::WatermarkedTile);
    let who = viewer_on(&w, folder, 0xF4A7);
    let epoch: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT acl_epoch FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2",
                &[&w.sc.tenant_id.0, &w.sc.workspace_id.0],
            )
            .expect("epoch")
            .get(0);
    w.ledger
        .append_locked(&RevocationLedgerEntry {
            items: Vec::new(),
            entry_id: w.fresh(),
            region: BlobRegion::Eu,
            tenant_id: w.sc.tenant_id,
            workspace_id: w.sc.workspace_id,
            doc_id: doc_of(folder),
            subject_id: user_subject(who.actor_id),
            min_generation: epoch as u64 + 1,
            revoked_at: w.clock.now(),
            acl: Some(AclRevocation::Grant {
                item_id: folder,
                subject: AclSubject::User(who.actor_id),
                kept: None,
            }),
        })
        .expect("append");
    assert_eq!(startup(&w, &blob), 1);
    assert!(blob.issue(&blob.account(&who), &tile).is_err());
    reconcile(&w, &blob);
    assert_eq!(w.role_of(&who, folder), None);
    assert_eq!(w.role_of(&w.owner, folder), Some(ShareRole::Owner));
    assert_eq!(startup(&w, &blob), 0);
}

fn doc_of(item: ItemId) -> DocumentId {
    DocumentId(item.0)
}

/// An emailed invitation to view `item`, delivered: its id, its routing and the secret.
fn invite(w: &World, item: ItemId, email: &str) -> (InviteId, InviteLocation, ShareToken) {
    let id = InviteId(w.fresh());
    let request = CreateInviteRequest {
        email: String::from(email),
        role: ShareRole::Viewer,
        signer: false,
        expires_at: w.now().plus(3600),
    };
    w.try_app(|tx| w.invites.create(tx, &w.owner, w.op(), item, id, &request))
        .expect("invite");
    assert!(w
        .try_app(|tx| w.invites.deliver(tx, id))
        .expect("deliver the invitation"));
    let mail = w.mailer.take().pop().expect("invitation mail");
    let token = ShareToken::parse(mail.secret.expose()).expect("invitation secret");
    let location = w
        .locate(|locator| w.gateway.locate_invite(locator, &token))
        .expect("locate")
        .expect("routable");
    (id, location, token)
}

fn accept_invite(
    w: &World,
    who: &Actor,
    email: &str,
    location: InviteLocation,
    token: &ShareToken,
) -> Result<ShareRole, DriveErrorCode> {
    w.try_app(|tx| {
        w.invites
            .accept(tx, w.op(), location, &share_db::identity(who, email), token)
    })
    .map(|accepted| accepted.role)
    .map_err(|err| err.code)
}

const FRIEND: &str = "friend@example.com";

#[test]
fn a_used_invitation_does_not_give_removed_access_back_after_a_restore() {
    let Some(w) = World::new("restoreinvused") else {
        return;
    };
    let file = w.file(w.root, "دعوة.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let who = share_db::actor(0x9E57);
    let (_, location, token) = invite(&w, file, FRIEND);
    backup(&w);
    accept_invite(&w, &who, FRIEND, location, &token).expect("accepted");
    w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), file, AclSubject::User(who.actor_id))
    })
    .expect("remove the grant");
    assert!(accept_invite(&w, &who, FRIEND, location, &token).is_err());
    restore(&w);
    assert_eq!(startup(&w, &blob), 1);
    reconcile(&w, &blob);
    assert_eq!(
        accept_invite(&w, &who, FRIEND, location, &token),
        Err(DriveErrorCode::NotFound),
        "the used invitation is not open again"
    );
    assert_eq!(w.role_of(&who, file), None);
    // The owner can invite the same person again.
    let (_, location, token) = invite(&w, file, FRIEND);
    assert_eq!(
        accept_invite(&w, &who, FRIEND, location, &token),
        Ok(ShareRole::Viewer)
    );
}

#[test]
fn a_cancelled_invitation_stays_cancelled_after_a_restore() {
    let Some(w) = World::new("restoreinvgone") else {
        return;
    };
    let file = w.file(w.root, "ملغاة.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let who = share_db::actor(0x9E58);
    let (id, location, token) = invite(&w, file, FRIEND);
    backup(&w);
    w.try_app(|tx| w.invites.cancel(tx, &w.owner, w.op(), file, id))
        .expect("cancel");
    assert!(accept_invite(&w, &who, FRIEND, location, &token).is_err());
    assert_eq!(startup(&w, &blob), 0, "the cancellation is recorded");
    restore(&w);
    assert_eq!(startup(&w, &blob), 1, "the cancellation is ledgered");
    reconcile(&w, &blob);
    assert_eq!(
        accept_invite(&w, &who, FRIEND, location, &token),
        Err(DriveErrorCode::NotFound),
        "the cancelled invitation is not open again"
    );
    assert_eq!(w.role_of(&who, file), None);
}

/// A pending ownership transfer that was withdrawn, replaced, or used and then undone
/// after the backup must not be open again after the restore.
#[test]
fn a_withdrawn_transfer_offer_stays_withdrawn_after_a_restore() {
    let Some(w) = World::new("restoreoffer") else {
        return;
    };
    let file = w.file(w.root, "تنازل.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let first = w.add_member(0x0FF1);
    let second = w.add_member(0x0FF2);
    let offer = |to: &Actor| {
        w.try_app(|tx| {
            w.perms
                .offer_transfer(tx, &w.owner, w.op(), file, to.actor_id)
        })
        .expect("offer");
    };
    let accept = |who: &Actor| {
        w.try_app(|tx| w.perms.accept_transfer(tx, who, w.op(), file))
            .map(|_| ())
            .map_err(|err| err.code)
    };
    offer(&first);
    backup(&w);

    // Withdrawn.
    w.try_app(|tx| w.perms.cancel_transfer(tx, &w.owner, w.op(), file))
        .expect("withdraw");
    assert_eq!(accept(&first), Err(DriveErrorCode::NotFound));
    restore(&w);
    assert_eq!(startup(&w, &blob), 1, "the withdrawal is ledgered");
    reconcile(&w, &blob);
    assert_eq!(accept(&first), Err(DriveErrorCode::NotFound));
    assert_eq!(w.role_of(&w.owner, file), Some(ShareRole::Owner));

    // Replaced by an offer to someone else.
    offer(&first);
    backup(&w);
    offer(&second);
    assert_eq!(accept(&first), Err(DriveErrorCode::NotFound));
    restore(&w);
    assert_eq!(startup(&w, &blob), 1, "the replacement is ledgered");
    reconcile(&w, &blob);
    assert_eq!(accept(&first), Err(DriveErrorCode::NotFound));
    assert_eq!(w.role_of(&w.owner, file), Some(ShareRole::Owner));
}

/// How many `drive.epoch_reconcile` records the tenant's audit chain holds.
fn reconcile_records(blob: &BlobSide, w: &World) -> usize {
    let chain = blob
        .store
        .tenant_audit_log(w.sc.tenant_id)
        .expect("audit chain");
    assert!(verify_audit_chain(&chain));
    chain
        .iter()
        .filter(|entry| entry.event == "drive.epoch_reconcile")
        .count()
}

#[test]
fn a_reconcile_stopped_after_the_identity_step_is_finished_by_a_retry() {
    let Some(w) = World::new("restorecrash") else {
        return;
    };
    let folder = w.folder(w.root, "انقطاع");
    let file = w.file(folder, "و.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let tile = blob.read(DocumentId(file.0), BlobRepresentation::WatermarkedTile);
    let removed = [0xC4A5, 0xC4A6, 0xC4A7].map(|id| viewer_on(&w, folder, id));
    backup(&w);
    for who in &removed {
        w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, who.actor_id));
    }
    restore(&w);
    let ledger = w.ledger.read_all().expect("ledger");
    let fenced = |w: &World| -> bool {
        w.db.connect_superuser()
            .query_one(
                "SELECT reconcile_pending FROM workspaces \
                  WHERE tenant_id = $1 AND workspace_id = $2",
                &[&w.sc.tenant_id.0, &w.sc.workspace_id.0],
            )
            .expect("fence")
            .get(0)
    };

    // Stop the reconcile between its two steps. No startup fenced the workspace here: the
    // reconcile does it itself, before the first correction.
    let mut su = w.db.connect_superuser();
    su.batch_execute(
        "CREATE FUNCTION stop_lift() RETURNS trigger LANGUAGE plpgsql \
         AS $$ BEGIN RAISE EXCEPTION 'stopped'; END $$; \
         CREATE TRIGGER stop_lift BEFORE UPDATE OF reconcile_pending ON workspaces \
         FOR EACH ROW WHEN (OLD.reconcile_pending) EXECUTE FUNCTION stop_lift()",
    )
    .expect("stop the second step");
    assert!(blob
        .authorizer
        .reconcile_after_restore(&ledger, w.owner.actor_id)
        .is_err());
    assert!(fenced(&w));
    assert_eq!(reconcile_records(&blob, &w), 0);
    assert!(blob.issue(&blob.account(&w.owner), &tile).is_err());
    su.batch_execute("DROP TRIGGER stop_lift ON workspaces")
        .expect("let the second step run");

    // Every membership entry is applied now, so the retry needs no admin connection.
    let store = PgDriveStore::connect(
        BlobRegion::Eu,
        w.db.app_url(),
        SecretBytes::random(&OsRandom, 32).expect("regional root"),
        w.ledger.clone(),
    )
    .expect("blob store")
    .with_acl_authority(w.authority.clone())
    .expect("acl authority");
    store
        .reconcile_revocations_and_rotate_epoch(&ledger, w.owner.actor_id, w.now())
        .expect("retry without an admin connection");
    assert!(!fenced(&w));
    assert_eq!(
        reconcile_records(&blob, &w),
        removed.len(),
        "one record for each member removed again before the stop"
    );
    for who in &removed {
        assert_eq!(w.role_of(who, folder), None);
        assert!(blob.issue(&blob.account(who), &tile).is_err());
    }
    assert!(blob.issue(&blob.account(&w.owner), &tile).is_ok());

    // Nothing is left to do or to record.
    reconcile(&w, &blob);
    assert_eq!(reconcile_records(&blob, &w), removed.len());
}

#[test]
fn a_ledger_that_holds_an_entry_twice_does_not_fence_an_applied_workspace() {
    let Some(w) = World::new("ledgertwice") else {
        return;
    };
    let file = w.file(w.root, "مكرر.docx");
    w.add_version(file);
    let blob = BlobSide::new(&w, file);
    let who = viewer_on(&w, file, 0xD0B1);
    w.try_app(|tx| {
        w.perms
            .delete(tx, &w.owner, w.op(), file, AclSubject::User(who.actor_id))
    })
    .expect("remove the grant");
    let mut ledger = w.ledger.read_all().expect("ledger");
    ledger.extend(ledger.clone());
    assert_eq!(
        blob.store
            .fence_unreconciled_workspaces(&ledger)
            .expect("startup"),
        0
    );
}

#[test]
fn the_app_role_cannot_clear_the_restore_fence() {
    let Some(w) = World::new("fencerole") else {
        return;
    };
    let mut su = w.db.connect_superuser();
    su.execute(
        "UPDATE workspaces SET reconcile_pending = true WHERE workspace_id = $1",
        &[&w.sc.workspace_id.0],
    )
    .expect("fence");
    let (mut client, _) = w.db.connect_app();
    let mut refused = |statement: &str, code: &str| {
        let mut tx = client.transaction().expect("app transaction");
        tx.batch_execute(&format!(
            "SET LOCAL ROLE maktab_drive_app; \
             SET LOCAL maktab.tenant_id = '{}'; \
             SET LOCAL maktab.workspace_id = '{}'; \
             SET LOCAL maktab.region = 'eu'",
            w.sc.tenant_id.0, w.sc.workspace_id.0
        ))
        .expect("bind the workspace");
        let err = tx.batch_execute(statement).expect_err(statement);
        assert_eq!(
            err.code().map(postgres::error::SqlState::code),
            Some(code),
            "{statement}"
        );
    };
    let lift = |epoch: &str, entries: &str| {
        format!(
            "SELECT drive_reconcile_lift('{}', '{}', {epoch}, {entries})",
            w.sc.tenant_id.0, w.sc.workspace_id.0
        )
    };
    let denied = "42501";
    refused("UPDATE workspaces SET reconcile_pending = false", denied);
    refused(
        "UPDATE workspaces SET reconcile_pending = false, acl_epoch = acl_epoch + 1",
        denied,
    );
    refused(
        "UPDATE drive_ledger_applied SET audit_pending = false",
        denied,
    );
    refused("DELETE FROM drive_ledger_applied", denied);
    // The lift wants an epoch that moves and entries that are applied.
    refused(&lift("1", "ARRAY[gen_random_uuid()]"), "MK409");
    refused(&lift("1000000", "ARRAY[gen_random_uuid()]"), "MK409");
    refused(&lift("1000000", "'{}'"), "MK409");
    refused(&lift("1000000", "NULL"), "MK409");
    let pending: bool = su
        .query_one(
            "SELECT reconcile_pending FROM workspaces WHERE workspace_id = $1",
            &[&w.sc.workspace_id.0],
        )
        .expect("fence")
        .get(0);
    assert!(pending);
}

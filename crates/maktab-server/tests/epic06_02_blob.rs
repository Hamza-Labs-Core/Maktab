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
use maktab_protocol::drive::{BlobPurpose, ItemId};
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
use maktab_server::drive::gateway::pg_store::PgDriveStore;
use maktab_server::drive::gateway::{
    verify_audit_chain, AccessGrantRow, BlobDocumentRow, GrantKeyRing, ObjectLockedLedgerSink,
    RlsScope,
};
use maktab_server::drive::share_blob::{
    admit_link_blob, link_subject, user_subject, LinkBlobIntent,
};
use maktab_server::drive::share_gateway::{LinkLocation, OpaqueSession};
use maktab_server::http::{Method, RequestHead};
use share_db::World;
use std::sync::{Arc, RwLock};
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
    /// Connect the store, make the ACL its authority and give `file` stored bytes: a
    /// native object and a watermarked tile.
    fn new(w: &World, file: ItemId) -> Self {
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
        let blob_keys = WorkspaceBlobKeys::derive_from_regional_root(
            HomeRegion::Eu,
            w.sc.tenant_id,
            w.sc.workspace_id,
            &root,
        )
        .expect("workspace blob keys");
        store
            .upsert_document(&BlobDocumentRow {
                tenant_id: w.sc.tenant_id,
                workspace_id: w.sc.workspace_id,
                doc_id: DocumentId(file.0),
                object_version: String::from("ver-1"),
                home_region: HomeRegion::Eu,
                blob_id: blob_keys.compute_blob_id(BlobPurpose::Original, b"native"),
                storage_mac: blob_keys.compute_storage_mac(b"native"),
                total_bytes: 2048,
                watermarked_tile_blob_id: Some(
                    blob_keys.compute_blob_id(BlobPurpose::Projection, b"tile"),
                ),
                watermarked_tile_storage_mac: Some(blob_keys.compute_storage_mac(b"tile")),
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

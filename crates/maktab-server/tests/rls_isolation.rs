//! Tenant isolation and authorization suite: transaction-local scope, ACL evaluation,
//! restricted folders, share links, signing, worker jobs, key administration, the
//! immutable protection mode and the storage API contract.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;

use maktab_protocol::acl::{AclEntry, Permissions};
use maktab_protocol::auth::{Assurance, STEP_UP_MAX_AGE_SECS};
use maktab_protocol::objects::{CreateObjectRequest, Purpose, StorageErrorCode};
use maktab_protocol::{
    DocumentRole, EncryptionMode, HomeRegion, ObjectId, TenantId, WorkspaceId, WorkspaceRole,
};
use maktab_server::auth::MemberStatus;
use maktab_server::authz::policy::{KEY_ADMIN_TTL_SECS, MAX_JOB_TTL_SECS};
use maktab_server::authz::{AuthzError, LinkToken, RequestScope, WriteGrant};
use maktab_server::drive::version_api::{self as drive, ApiResponse};
use maktab_server::http::{Method, RequestHead};
use maktab_server::storage::rotation::RotationError;
use maktab_server::storage::store::{
    EnvelopePointer, InMemoryStorageStore, StorageStore, StoreError, TxScope, VersionRow,
    WriteReservation,
};
use serde_json::{json, Value};
use storage_support::{code, contains, id, link_entry, World};

const KSA: HomeRegion = HomeRegion::MeKsa;
const CONTENT: &[u8] = b"CANARY contract text";
const NOT_FOUND: Option<StorageErrorCode> = Some(StorageErrorCode::NotFound);
const FORBIDDEN: Option<StorageErrorCode> = Some(StorageErrorCode::Forbidden);
const MODE_MISMATCH: Option<StorageErrorCode> = Some(StorageErrorCode::ModeMismatch);

fn error_code(response: &ApiResponse) -> String {
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    body["error"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn two_tenants_reuse_local_ids_without_sharing_anything() {
    let world = World::new(KSA);
    let workspace = WorkspaceId(id());
    let object = ObjectId(id());
    let (a, _, key_a) = world.provision_ids(TenantId(id()), workspace);
    let (b, _, key_b) = world.provision_ids(TenantId(id()), workspace);
    assert_ne!(key_a.dek_id, key_b.dek_id);
    let request = CreateObjectRequest {
        object_id: object,
        mode: EncryptionMode::Standard,
        parent_id: None,
    };
    for owner in [&a, &b] {
        let head = world
            .drive
            .create_object(owner, workspace, "same-idempotency-key", &request)
            .unwrap();
        assert_eq!(head.head_version, 0);
    }
    world.write(&a, workspace, object, 0, b"tenant A").unwrap();
    world.write(&b, workspace, object, 0, b"tenant B").unwrap();
    assert_eq!(world.read(&a, workspace, object, 1).unwrap(), b"tenant A");
    assert_eq!(world.read(&b, workspace, object, 1).unwrap(), b"tenant B");
    assert_eq!(world.blobs.len(), 2);
    let row_a = world.version_row(&a, workspace, object, 1);
    let row_b = world.version_row(&b, workspace, object, 1);
    assert_eq!(row_a.pointer.dek_id, Some(key_a.dek_id));
    assert_eq!(row_b.pointer.dek_id, Some(key_b.dek_id));
    assert_ne!(row_a.pointer.blob_ref, row_b.pointer.blob_ref);

    // An object that exists only in tenant B is missing for tenant A on every path.
    let private = world.create(&b, workspace, EncryptionMode::Standard, None);
    world.write(&b, workspace, private, 0, CONTENT).unwrap();
    world.expire_key_cache();
    let unwraps = world.kms.unwrap_calls();
    assert_eq!(code(world.read(&a, workspace, private, 1)), NOT_FOUND);
    assert_eq!(
        code(world.write(&a, workspace, private, 1, b"x")),
        NOT_FOUND
    );
    let entry = AclEntry::actor(a.actor.0, Permissions::ALL);
    assert_eq!(
        code(world.drive.share(&a, workspace, private, entry)),
        NOT_FOUND
    );
    // An actor of tenant A claiming tenant B has no membership there.
    let forged = world.scope(b.tenant, a.actor);
    assert_eq!(code(world.read(&forged, workspace, private, 1)), NOT_FOUND);
    assert_eq!(code(world.read(&forged, workspace, object, 1)), NOT_FOUND);
    // No unauthorized request reached the KMS.
    assert_eq!(world.kms.unwrap_calls(), unwraps);

    // Rows of tenant B do not exist inside a transaction scoped to tenant A.
    let tx_a = World::tx(&a);
    assert_eq!(world.store.version(&tx_a, &row_b.scope), Ok(None));
    assert_eq!(world.store.key(&tx_a, workspace, key_b.dek_id), Ok(None));
    assert_eq!(world.store.object(&tx_a, workspace, private), Ok(None));
    assert_eq!(world.store.membership(&tx_a, b.actor), Ok(None));
    assert_eq!(
        world.store.publish_version(&tx_a, row_b, 1, 1),
        Err(StoreError::Constraint)
    );
}

#[test]
fn a_missing_transaction_scope_matches_no_rows_and_rejects_writes() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CONTENT).unwrap();
    let tx = World::tx(&owner);
    let row = world.version_row(&owner, ws, object, 1);
    let key_row = world.store.key(&tx, ws, key.dek_id).unwrap().unwrap();
    let workspace_row = world.store.workspace(&tx, ws).unwrap().unwrap();
    let object_row = world.store.object(&tx, ws, object).unwrap().unwrap();
    let pointer = row.pointer;
    let reservation = WriteReservation {
        scope: row.scope,
        dek_id: key.dek_id,
        salt: [9; 32],
        chunks: 1,
        total_len: 0,
    };
    let entry = AclEntry::actor(owner.actor.0, Permissions::ALL);

    // A pooled connection with no bound scope sees nothing.
    let unbound = TxScope::unbound();
    let store = &world.store;
    assert_eq!(store.workspace(&unbound, ws), Ok(None));
    assert_eq!(store.membership(&unbound, owner.actor), Ok(None));
    assert_eq!(store.groups_of(&unbound, owner.actor), Ok(Vec::new()));
    assert_eq!(store.object(&unbound, ws, object), Ok(None));
    assert_eq!(store.ancestors(&unbound, ws, object), Ok(Vec::new()));
    assert_eq!(store.acl(&unbound, ws, object), Ok(Vec::new()));
    assert_eq!(store.key(&unbound, ws, key.dek_id), Ok(None));
    assert_eq!(store.active_key(&unbound, ws), Ok(None));
    assert_eq!(store.version(&unbound, &row.scope), Ok(None));
    assert_eq!(
        store.versions_for_key(&unbound, ws, key.dek_id, 10),
        Ok(Vec::new())
    );
    assert_eq!(
        store
            .referenced_blobs(&unbound, ws)
            .map(|names| names.len()),
        Ok(0)
    );
    // And it cannot write anything.
    let no_scope = StoreError::NoScope;
    assert_eq!(
        store.insert_workspace(&unbound, workspace_row),
        Err(no_scope)
    );
    assert_eq!(store.bump_acl_generation(&unbound, ws), Err(no_scope));
    assert_eq!(
        store.insert_object(&unbound, object_row, entry, "key", [0; 32]),
        Err(no_scope)
    );
    assert_eq!(store.put_acl(&unbound, ws, object, entry), Err(no_scope));
    assert_eq!(store.move_object(&unbound, ws, object, None), Err(no_scope));
    assert_eq!(
        store.rotate_active_key(&unbound, key_row.clone(), world.now()),
        Err(no_scope)
    );
    assert_eq!(
        store.swap_wrapped_key(&unbound, ws, key.dek_id, (1, 2), vec![0; 60]),
        Err(no_scope)
    );
    assert_eq!(store.reserve_write(&unbound, reservation), Err(no_scope));
    assert_eq!(store.publish_version(&unbound, row, 1, 1), Err(no_scope));
    assert_eq!(
        store.swap_envelope(&unbound, &row.scope, pointer.sealed_digest, pointer),
        Err(no_scope)
    );

    // A transaction bound to another tenant cannot write rows of this one.
    let (other, _, _) = world.provision();
    let foreign = World::tx(&other);
    let constraint = StoreError::Constraint;
    assert_eq!(
        store.insert_workspace(&foreign, workspace_row),
        Err(constraint)
    );
    assert_eq!(
        store.insert_object(&foreign, object_row, entry, "key", [0; 32]),
        Err(constraint)
    );
    assert_eq!(
        store.rotate_active_key(&foreign, key_row, world.now()),
        Err(constraint)
    );
    assert_eq!(store.reserve_write(&foreign, reservation), Err(constraint));
    assert_eq!(store.publish_version(&foreign, row, 1, 1), Err(constraint));
    assert_eq!(
        store.swap_envelope(&foreign, &row.scope, pointer.sealed_digest, pointer),
        Err(constraint)
    );
    assert_eq!(store.put_acl(&foreign, ws, object, entry), Err(constraint));
    // Nothing changed.
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CONTENT);
    assert_eq!(store.version_count(), 1);
    assert_eq!(store.reservation_count(), 1);
}

#[test]
fn rights_are_the_union_of_allows_minus_denies_within_the_ceiling() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let tenant = owner.tenant;
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CONTENT).unwrap();
    let share = |entry: AclEntry| world.drive.share(&owner, ws, object, entry).unwrap();

    // Nothing is granted by default: the object is hidden, not forbidden.
    let member = world.member(tenant, WorkspaceRole::Member);
    assert_eq!(code(world.read(&member, ws, object, 1)), NOT_FOUND);
    assert_eq!(code(world.write(&member, ws, object, 1, b"x")), NOT_FOUND);

    // A group grant makes it visible.
    let group = id();
    world.store.put_group_member(tenant, group, member.actor);
    let viewer = DocumentRole::Viewer.permissions();
    let generation = share(AclEntry::group(group, viewer));
    assert_eq!(world.read(&member, ws, object, 1).unwrap(), CONTENT);
    assert_eq!(code(world.write(&member, ws, object, 1, b"x")), FORBIDDEN);
    let entry = AclEntry::actor(member.actor.0, Permissions::ALL);
    assert_eq!(
        code(world.drive.share(&member, ws, object, entry)),
        FORBIDDEN
    );

    // Direct and group allows are a union.
    world.grant(
        &owner,
        ws,
        object,
        member.actor,
        DocumentRole::Editor.permissions(),
    );
    assert_eq!(
        world
            .write(&member, ws, object, 1, b"edit")
            .unwrap()
            .head_version,
        2
    );
    // An explicit group denial beats the direct allow.
    share(AclEntry::group(group, viewer).denying(Permissions::EDIT));
    assert_eq!(code(world.write(&member, ws, object, 2, b"x")), FORBIDDEN);
    assert_eq!(world.read(&member, ws, object, 2).unwrap(), b"edit");
    let generation_after = share(AclEntry::group(group, viewer).denying(Permissions::READ));
    assert_eq!(code(world.read(&member, ws, object, 2)), NOT_FOUND);
    // Every ACL change moved the generation.
    assert!(generation_after > generation);
    world.store.remove_group_member(tenant, group, member.actor);
    assert_eq!(world.read(&member, ws, object, 2).unwrap(), b"edit");

    // The organization ceiling caps every grant, including the owner's.
    world.store.set_ceiling(tenant, ws, Permissions::READ);
    assert_eq!(code(world.write(&member, ws, object, 2, b"x")), FORBIDDEN);
    assert_eq!(code(world.write(&owner, ws, object, 2, b"x")), FORBIDDEN);
    assert_eq!(world.read(&owner, ws, object, 2).unwrap(), b"edit");
    world.store.set_ceiling(tenant, ws, Permissions::ALL);

    // Grants expire.
    let temporary = world.member(tenant, WorkspaceRole::Member);
    share(AclEntry::actor(temporary.actor.0, viewer).expiring(world.now().plus(100)));
    assert_eq!(world.read(&temporary, ws, object, 1).unwrap(), CONTENT);
    world.clock.advance(100);
    assert_eq!(code(world.read(&temporary, ws, object, 1)), NOT_FOUND);

    // Guests hold only grants that name them directly, and cannot create at the root.
    let guest = world.member(tenant, WorkspaceRole::Guest);
    world.store.put_group_member(tenant, group, guest.actor);
    share(AclEntry::group(group, viewer));
    assert_eq!(code(world.read(&guest, ws, object, 1)), NOT_FOUND);
    world.grant(&owner, ws, object, guest.actor, viewer);
    assert_eq!(world.read(&guest, ws, object, 1).unwrap(), CONTENT);
    assert_eq!(
        code(world.create_with_id(&guest, ws, ObjectId(id()), EncryptionMode::Standard, None)),
        NOT_FOUND
    );

    // Suspension overrides every grant.
    world.set_member(
        tenant,
        member.actor,
        WorkspaceRole::Member,
        MemberStatus::Suspended,
    );
    assert_eq!(code(world.read(&member, ws, object, 2)), NOT_FOUND);
    world.set_member(
        tenant,
        member.actor,
        WorkspaceRole::Member,
        MemberStatus::Removed,
    );
    assert_eq!(code(world.read(&member, ws, object, 2)), NOT_FOUND);
}

#[test]
fn restricted_folders_stop_inherited_grants_and_moves_invalidate_grants() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let tenant = owner.tenant;
    let folder = world.create(&owner, ws, EncryptionMode::Standard, None);
    let child = world.create(&owner, ws, EncryptionMode::Standard, Some(folder));
    world.write(&owner, ws, child, 0, CONTENT).unwrap();
    let editor = DocumentRole::Editor.permissions();

    // A folder grant flows down, and lets the member create inside the folder.
    let member = world.member(tenant, WorkspaceRole::Member);
    world.grant(&owner, ws, folder, member.actor, editor);
    assert_eq!(world.read(&member, ws, child, 1).unwrap(), CONTENT);
    let made = world.create(&member, ws, EncryptionMode::Standard, Some(folder));
    let outsider = world.member(tenant, WorkspaceRole::Member);
    assert_eq!(
        code(world.create_with_id(
            &outsider,
            ws,
            ObjectId(id()),
            EncryptionMode::Standard,
            Some(folder)
        )),
        NOT_FOUND
    );

    // A restricted child no longer inherits; its direct grants still apply.
    world.store.set_restricted(tenant, ws, child);
    assert_eq!(code(world.read(&member, ws, child, 1)), NOT_FOUND);
    assert_eq!(code(world.write(&member, ws, child, 1, b"x")), NOT_FOUND);
    assert_eq!(world.read(&owner, ws, child, 1).unwrap(), CONTENT);

    // A denial above a restricted boundary still applies below it.
    let blocked = world.member(tenant, WorkspaceRole::Member);
    world.grant(&owner, ws, child, blocked.actor, editor);
    assert_eq!(world.read(&blocked, ws, child, 1).unwrap(), CONTENT);
    let denial = AclEntry::actor(blocked.actor.0, Permissions::NONE).denying(Permissions::READ);
    world.drive.share(&owner, ws, folder, denial).unwrap();
    assert_eq!(code(world.read(&blocked, ws, child, 1)), NOT_FOUND);

    // A move invalidates grants issued before it and never creates a cycle.
    let grant = world
        .drive
        .authorizer()
        .authorize_read(&owner, ws, child, 1, Purpose::Original, None)
        .unwrap();
    assert_eq!(world.drive.open(&grant).unwrap().to_vec(), CONTENT);
    let tx = World::tx(&owner);
    world.store.move_object(&tx, ws, child, None).unwrap();
    assert_eq!(code(world.drive.open(&grant)), NOT_FOUND);
    assert_eq!(world.read(&owner, ws, child, 1).unwrap(), CONTENT);
    assert_eq!(
        world.store.move_object(&tx, ws, folder, Some(made)),
        Err(StoreError::Constraint)
    );
    assert_eq!(
        world.store.move_object(&tx, ws, folder, Some(folder)),
        Err(StoreError::Constraint)
    );
}

#[test]
fn share_links_are_generation_bound_and_watermarked_views_stay_previews() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let authz = world.drive.authorizer();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    let other = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CONTENT).unwrap();
    world.write(&owner, ws, other, 0, CONTENT).unwrap();
    let read = authz
        .authorize_read(&owner, ws, object, 1, Purpose::Original, None)
        .unwrap();
    let job = authz.issue_job(&read, id(), 60);
    let head = world
        .drive
        .write_derivative(&job, Purpose::Preview, b"preview")
        .unwrap();
    assert_eq!(head.head_version, 1);

    let link = id();
    let entry = link_entry(link, 1, Permissions::READ, true);
    world.drive.share(&owner, ws, object, entry).unwrap();
    let visitor = world.member(owner.tenant, WorkspaceRole::Member);
    let token = LinkToken {
        link_id: link,
        generation: 1,
    };
    let open = |object: ObjectId, purpose: Purpose, token: Option<&LinkToken>| {
        world
            .drive
            .read_version(&visitor, ws, object, 1, purpose, token)
            .map(|plaintext| plaintext.to_vec())
    };
    assert_eq!(code(open(object, Purpose::Preview, None)), NOT_FOUND);
    assert_eq!(
        open(object, Purpose::Preview, Some(&token)).unwrap(),
        b"preview"
    );
    // A watermarked view never fetches the original or an export.
    assert_eq!(
        code(open(object, Purpose::Original, Some(&token))),
        FORBIDDEN
    );
    assert_eq!(code(open(object, Purpose::Export, Some(&token))), FORBIDDEN);
    // The link applies to its own object only, and grants no write.
    assert_eq!(
        code(open(other, Purpose::Original, Some(&token))),
        NOT_FOUND
    );
    assert_eq!(code(world.write(&visitor, ws, object, 1, b"x")), NOT_FOUND);
    let wrong = LinkToken {
        link_id: id(),
        generation: 1,
    };
    assert_eq!(
        code(open(object, Purpose::Preview, Some(&wrong))),
        NOT_FOUND
    );

    // Rotating the link generation revokes every outstanding link.
    world.store.bump_link_generation(owner.tenant, ws, object);
    assert_eq!(
        code(open(object, Purpose::Preview, Some(&token))),
        NOT_FOUND
    );
    let guessed = LinkToken {
        link_id: link,
        generation: 2,
    };
    assert_eq!(
        code(open(object, Purpose::Preview, Some(&guessed))),
        NOT_FOUND
    );
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CONTENT);
}

#[test]
fn signing_and_editing_are_independent_and_viewers_do_not_export() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let authz = world.drive.authorizer();
    let tenant = owner.tenant;
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CONTENT).unwrap();
    let read = authz
        .authorize_read(&owner, ws, object, 1, Purpose::Original, None)
        .unwrap();
    let job = authz.issue_job(&read, id(), 60);
    world
        .drive
        .write_derivative(&job, Purpose::Export, b"exported")
        .unwrap();

    for role in [
        DocumentRole::Viewer,
        DocumentRole::Commenter,
        DocumentRole::Editor,
        DocumentRole::Owner,
    ] {
        assert!(!role.permissions().contains(Permissions::SIGN));
    }
    let signer = world.member(tenant, WorkspaceRole::Member);
    let signer_rights = Permissions::READ.union(Permissions::SIGN);
    world.grant(&owner, ws, object, signer.actor, signer_rights);
    let editor = world.member(tenant, WorkspaceRole::Member);
    world.grant(
        &owner,
        ws,
        object,
        editor.actor,
        DocumentRole::Editor.permissions(),
    );
    let viewer = world.member(tenant, WorkspaceRole::Member);
    world.grant(
        &owner,
        ws,
        object,
        viewer.actor,
        DocumentRole::Viewer.permissions(),
    );

    // A signer may sign but not edit; an editor or owner may edit but not sign.
    let held = |scope: &RequestScope| authz.evaluate(scope, ws, object, None).unwrap().permissions;
    assert!(held(&signer).contains(Permissions::SIGN));
    assert!(!held(&signer).contains(Permissions::EDIT));
    assert_eq!(code(world.write(&signer, ws, object, 1, b"x")), FORBIDDEN);
    assert!(held(&editor).contains(Permissions::EDIT));
    assert!(!held(&editor).contains(Permissions::SIGN));
    assert!(!held(&owner).contains(Permissions::SIGN));

    // Export needs the export right on top of read.
    let export = |scope: &RequestScope| world.read_purpose(scope, ws, object, 1, Purpose::Export);
    assert_eq!(code(export(&viewer)), FORBIDDEN);
    assert_eq!(code(export(&signer)), FORBIDDEN);
    assert_eq!(export(&editor).unwrap(), b"exported");
    assert_eq!(world.read(&viewer, ws, object, 1).unwrap(), CONTENT);
}

#[test]
fn worker_jobs_are_scoped_short_lived_and_revocable() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let authz = world.drive.authorizer();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CONTENT).unwrap();
    let issue = |ttl: u64| {
        let read = authz
            .authorize_read(&owner, ws, object, 1, Purpose::Original, None)
            .unwrap();
        authz.issue_job(&read, id(), ttl)
    };

    let job = issue(86_400);
    assert_eq!(job.expires_at(), world.now().plus(MAX_JOB_TTL_SECS));
    assert_eq!(job.scope().object_id, object);
    assert_eq!(world.drive.open_for_job(&job).unwrap().to_vec(), CONTENT);
    // A job publishes derivatives of its pinned version, never originals or uploads.
    for purpose in [Purpose::Original, Purpose::CrdtUpdate, Purpose::Quarantine] {
        assert_eq!(
            code(world.drive.write_derivative(&job, purpose, b"x")),
            FORBIDDEN
        );
    }
    world
        .drive
        .write_derivative(&job, Purpose::Extraction, b"text")
        .unwrap();
    assert_eq!(
        world
            .read_purpose(&owner, ws, object, 1, Purpose::Extraction)
            .unwrap(),
        b"text"
    );
    assert_eq!(
        world
            .store
            .object(&World::tx(&owner), ws, object)
            .unwrap()
            .unwrap()
            .head_version,
        1
    );

    // Expired jobs are refused before any key is requested.
    world.clock.advance(MAX_JOB_TTL_SECS);
    let unwraps = world.kms.unwrap_calls();
    assert_eq!(code(world.drive.open_for_job(&job)), NOT_FOUND);
    assert_eq!(
        code(world.drive.write_derivative(&job, Purpose::Tile, b"x")),
        NOT_FOUND
    );

    // An ACL change revokes outstanding jobs.
    let job = issue(60);
    let other = world.member(owner.tenant, WorkspaceRole::Member);
    world.grant(&owner, ws, object, other.actor, Permissions::READ);
    assert_eq!(code(world.drive.open_for_job(&job)), NOT_FOUND);

    // So does suspending the member the job acts for.
    let job = issue(60);
    world.set_member(
        owner.tenant,
        owner.actor,
        WorkspaceRole::Owner,
        MemberStatus::Suspended,
    );
    assert_eq!(code(world.drive.open_for_job(&job)), NOT_FOUND);
    assert_eq!(world.kms.unwrap_calls(), unwraps);
    world.set_member(
        owner.tenant,
        owner.actor,
        WorkspaceRole::Owner,
        MemberStatus::Active,
    );
    assert_eq!(world.drive.open_for_job(&job).unwrap().to_vec(), CONTENT);
}

#[test]
fn the_protection_mode_never_changes_on_any_path() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let authz = world.drive.authorizer();
    let tx = World::tx(&owner);
    let standard = world.create(&owner, ws, EncryptionMode::Standard, None);
    let vault = world.create(&owner, ws, EncryptionMode::Vault, None);
    let vault_write = |object: ObjectId, head: u64, body: &[u8]| {
        world
            .drive
            .write_version(&owner, ws, object, EncryptionMode::Vault, Some(head), body)
    };

    // A direct update of the mode column is rejected for everyone.
    let store = &world.store;
    assert_eq!(
        store.raw_update_mode(&tx, ws, standard, EncryptionMode::Vault),
        Err(StoreError::Immutable)
    );
    assert_eq!(
        store.raw_update_mode(&tx, ws, vault, EncryptionMode::Standard),
        Err(StoreError::Immutable)
    );
    assert_eq!(
        store.raw_update_mode(&tx, ws, vault, EncryptionMode::Vault),
        Ok(())
    );

    // A request naming the other mode is a conflict and stores nothing.
    assert_eq!(code(vault_write(standard, 0, b"ciphertext")), MODE_MISMATCH);
    assert_eq!(
        code(world.write(&owner, ws, vault, 0, CONTENT)),
        MODE_MISMATCH
    );
    assert!(world.blobs.is_empty());
    assert_eq!(store.version_count(), 0);
    let target = format!("/workspaces/{}/objects/{}/versions", ws.0, standard.0);
    let base = RequestHead::new(Method::Post, target).with_header("If-Match", "\"0\"");
    let send = |head: &RequestHead| drive::handle(&world.drive, &owner, head, CONTENT);
    // An old client that does not state the mode is refused outright.
    assert_eq!(send(&base).head.status, 400);
    let wrong = send(&base.clone().with_header(drive::MODE_HEADER, "vault"));
    assert_eq!(wrong.head.status, 409);
    assert_eq!(error_code(&wrong), "mode_mismatch");
    assert_eq!(
        send(&base.clone().with_header(drive::MODE_HEADER, "auto"))
            .head
            .status,
        400
    );
    let twice = base
        .clone()
        .with_header(drive::MODE_HEADER, "standard")
        .with_header(drive::MODE_HEADER, "vault");
    assert_eq!(send(&twice).head.status, 400);
    assert_eq!(store.version_count(), 0);

    // Vault bytes are opaque: stored and returned, with no key and no server plaintext.
    let unwraps = world.kms.unwrap_calls();
    let ciphertext = b"opaque client ciphertext \x00\x01\x02";
    assert_eq!(vault_write(vault, 0, ciphertext).unwrap().head_version, 1);
    assert_eq!(
        world.drive.read_vault(&owner, ws, vault, 1).unwrap().0,
        ciphertext
    );
    assert_eq!(world.kms.unwrap_calls(), unwraps);
    assert_eq!(world.drive.broker().cached_keys(), 0);
    assert_eq!(store.reservation_count(), 0);
    let vault_row = world.version_row(&owner, ws, vault, 1);
    assert_eq!(vault_row.mode, EncryptionMode::Vault);
    assert_eq!(
        (vault_row.pointer.dek_id, vault_row.pointer.salt),
        (None, None)
    );
    assert_eq!(code(world.read(&owner, ws, vault, 1)), MODE_MISMATCH);
    assert_eq!(
        authz
            .authorize_read(&owner, ws, vault, 1, Purpose::Preview, None)
            .err(),
        Some(AuthzError::ModeMismatch)
    );
    assert_eq!(
        authz.authorize_quarantine_write(&owner, ws, vault).err(),
        Some(AuthzError::ModeMismatch)
    );
    assert_eq!(
        code(world.drive.read_vault(&owner, ws, standard, 1)),
        MODE_MISMATCH
    );

    // The database refuses Vault derivatives, Vault server keys and mode-crossing rows.
    let generation = store.workspace(&tx, ws).unwrap().unwrap().acl_generation;
    let vault_scope = |purpose| World::object_scope(&owner, ws, vault, 1, purpose);
    for purpose in [
        Purpose::Projection,
        Purpose::Preview,
        Purpose::Tile,
        Purpose::Extraction,
        Purpose::Export,
        Purpose::SignedPdf,
        Purpose::Quarantine,
    ] {
        let derivative = VersionRow {
            scope: vault_scope(purpose),
            ..vault_row
        };
        assert_eq!(
            store.publish_version(&tx, derivative, 1, generation),
            Err(StoreError::Constraint)
        );
    }
    let server_key = EnvelopePointer {
        dek_id: Some(key.dek_id),
        salt: Some([3; 32]),
        ..vault_row.pointer
    };
    let keyed = VersionRow {
        scope: vault_scope(Purpose::Attachment),
        mode: EncryptionMode::Vault,
        pointer: server_key,
    };
    assert_eq!(
        store.publish_version(&tx, keyed, 1, generation),
        Err(StoreError::Constraint)
    );
    let as_standard = VersionRow {
        mode: EncryptionMode::Standard,
        ..keyed
    };
    assert_eq!(
        store.publish_version(&tx, as_standard, 1, generation),
        Err(StoreError::Immutable)
    );
    let standard_scope = World::object_scope(&owner, ws, standard, 1, Purpose::Original);
    let as_vault = VersionRow {
        scope: standard_scope,
        ..vault_row
    };
    assert_eq!(
        store.publish_version(&tx, as_vault, 0, generation),
        Err(StoreError::Immutable)
    );
    let keyless = VersionRow {
        mode: EncryptionMode::Standard,
        ..as_vault
    };
    assert_eq!(
        store.publish_version(&tx, keyless, 0, generation),
        Err(StoreError::Constraint)
    );
    assert_eq!(store.version_count(), 1);

    // A move changes the parent, never the mode.
    store.move_object(&tx, ws, standard, Some(vault)).unwrap();
    let moved = store.object(&tx, ws, standard).unwrap().unwrap();
    assert_eq!(
        (moved.mode, moved.parent_id),
        (EncryptionMode::Standard, Some(vault))
    );
    assert_eq!(
        world.write(&owner, ws, standard, 0, CONTENT).unwrap().mode,
        EncryptionMode::Standard
    );
    assert_eq!(world.read(&owner, ws, standard, 1).unwrap(), CONTENT);
    assert_eq!(code(vault_write(standard, 1, b"ciphertext")), MODE_MISMATCH);

    // Deleting an object does not free its ID for the other mode.
    let reused = world.create(&owner, ws, EncryptionMode::Standard, None);
    store.delete_object(&tx, ws, reused).unwrap();
    assert_eq!(
        code(world.create_with_id(&owner, ws, reused, EncryptionMode::Vault, None)),
        MODE_MISMATCH
    );
    world
        .create_with_id(&owner, ws, reused, EncryptionMode::Standard, None)
        .unwrap();

    // A restore from backup keeps the mode and the guard.
    let restored = InMemoryStorageStore::restore(&store.backup());
    let row = restored.object(&tx, ws, vault).unwrap().unwrap();
    assert_eq!(row.mode, EncryptionMode::Vault);
    assert_eq!(
        restored.raw_update_mode(&tx, ws, vault, EncryptionMode::Standard),
        Err(StoreError::Immutable)
    );
    // No ciphertext of the Vault object was ever readable as plaintext by the server.
    assert!(world.blobs.dump().iter().any(|blob| blob == ciphertext));
    assert!(!world
        .blobs
        .dump()
        .iter()
        .any(|blob| contains(blob, CONTENT)));
}

#[test]
fn version_writes_require_the_current_head_and_racing_writers_publish_once() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let authz = world.drive.authorizer();
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    let standard = EncryptionMode::Standard;
    assert_eq!(
        code(
            world
                .drive
                .write_version(&owner, ws, object, standard, None, b"a")
        ),
        Some(StorageErrorCode::PreconditionRequired)
    );
    let stale = Some(StorageErrorCode::StaleHead);
    assert_eq!(code(world.write(&owner, ws, object, 1, b"a")), stale);
    assert_eq!(
        world
            .write(&owner, ws, object, 0, b"a")
            .unwrap()
            .head_version,
        1
    );
    assert_eq!(code(world.write(&owner, ws, object, 0, b"replay")), stale);

    // Two writers authorized against the same head: exactly one publishes.
    let first = authz
        .authorize_write(&owner, ws, object, standard, Some(1))
        .unwrap();
    let second = authz
        .authorize_write(&owner, ws, object, standard, Some(1))
        .unwrap();
    let (WriteGrant::Standard(first), WriteGrant::Standard(second)) = (first, second) else {
        panic!("a Standard object yields Standard grants");
    };
    assert_eq!(
        world.drive.publish(&first, b"winner").unwrap().head_version,
        2
    );
    assert_eq!(code(world.drive.publish(&second, b"loser")), stale);
    assert_eq!(world.read(&owner, ws, object, 2).unwrap(), b"winner");
    assert_eq!(world.store.version_count(), 2);
    // The losing ciphertext was dropped.
    assert_eq!(world.blobs.len(), 2);

    // A hidden object answers 404 before any precondition is examined.
    let stranger = world.member(owner.tenant, WorkspaceRole::Member);
    assert_eq!(
        code(
            world
                .drive
                .write_version(&stranger, ws, object, standard, None, b"a")
        ),
        NOT_FOUND
    );
    assert_eq!(
        code(world.drive.write_version(
            &stranger,
            ws,
            object,
            EncryptionMode::Vault,
            Some(9),
            b"a"
        )),
        NOT_FOUND
    );
}

#[test]
fn key_administration_needs_an_admin_role_and_recent_strong_authentication() {
    let world = World::new(KSA);
    let (owner, ws, key) = world.provision();
    let authz = world.drive.authorizer();
    let tenant = owner.tenant;
    let object = world.create(&owner, ws, EncryptionMode::Standard, None);
    world.write(&owner, ws, object, 0, CONTENT).unwrap();

    let member = world.member(tenant, WorkspaceRole::Member);
    assert_eq!(
        authz.authorize_key_admin(&member, ws).err(),
        Some(AuthzError::NotFound)
    );
    let mut weak = world.fresh(&owner);
    weak.assurance = Assurance::Password;
    assert_eq!(
        authz.authorize_key_admin(&weak, ws).err(),
        Some(AuthzError::StepUp)
    );
    let mut old = world.fresh(&owner);
    old.auth_time = world.now().minus(STEP_UP_MAX_AGE_SECS + 1);
    assert_eq!(
        authz.authorize_key_admin(&old, ws).err(),
        Some(AuthzError::StepUp)
    );

    // An organization Admin manages keys but reads no content.
    let operator = world.member(tenant, WorkspaceRole::Admin);
    let admin = authz.authorize_key_admin(&operator, ws).unwrap();
    assert_eq!(admin.expires_at(), world.now().plus(KEY_ADMIN_TTL_SECS));
    assert_eq!(code(world.read(&operator, ws, object, 1)), NOT_FOUND);
    assert_eq!(
        authz.evaluate(&operator, ws, object, None).err(),
        Some(AuthzError::NotFound)
    );
    assert_eq!(
        world.rotation.provision_workspace(&admin),
        Err(RotationError::Exists)
    );
    assert_eq!(
        world.rotation.rotate_dek(&admin).map(|new| new.generation),
        Ok(2)
    );

    // The capability dies with its step-up window.
    world.clock.advance(KEY_ADMIN_TTL_SECS);
    assert_eq!(
        world.rotation.rotate_dek(&admin),
        Err(RotationError::StepUp)
    );
    assert_eq!(
        world.rotation.rewrap_kek(&admin, key.dek_id),
        Err(RotationError::StepUp)
    );
    assert_eq!(
        world.rotation.reencrypt_batch(&admin, key.dek_id, 1),
        Err(RotationError::StepUp)
    );
    assert_eq!(
        code(world.drive.collect_unreferenced(&admin)),
        Some(StorageErrorCode::StepUpRequired)
    );

    // An administrator of another tenant reaches nothing here.
    let (outsider, _, _) = world.provision();
    let foreign = world.admin(&outsider, ws);
    assert_eq!(
        world.rotation.rotate_dek(&foreign),
        Err(RotationError::NotFound)
    );
    assert_eq!(
        world.rotation.rewrap_kek(&foreign, key.dek_id),
        Err(RotationError::NotFound)
    );
    assert_eq!(
        world.rotation.disable(&foreign, key.dek_id),
        Err(RotationError::NotFound)
    );
    assert_eq!(world.read(&owner, ws, object, 1).unwrap(), CONTENT);
}

#[test]
fn the_storage_api_is_idempotent_strict_and_generic() {
    let world = World::new(KSA);
    let (owner, ws, _) = world.provision();
    let object = id();
    let create = |key: Option<&str>, body: &Value| {
        let mut head = RequestHead::new(Method::Post, format!("/workspaces/{}/objects", ws.0))
            .with_header("Content-Type", "application/json; charset=utf-8");
        if let Some(key) = key {
            head = head.with_header(drive::IDEMPOTENCY_HEADER, key);
        }
        drive::handle(&world.drive, &owner, &head, body.to_string().as_bytes())
    };
    let body = json!({ "object_id": object, "mode": "standard" });

    let created = create(Some("key-1"), &body);
    assert_eq!(created.head.status, 201);
    assert_eq!(created.head.get("etag"), Some("\"0\""));
    assert_eq!(created.head.get("cache-control"), Some("private, no-store"));
    let parsed: Value = serde_json::from_slice(&created.body).unwrap();
    assert_eq!(parsed["mode"], "standard");
    assert_eq!(parsed["head_version"], 0);
    assert_eq!(parsed["object_id"], object.to_string());
    // Same key and body: the original result. Same key, other body: conflict.
    assert_eq!(create(Some("key-1"), &body), created);
    let other_body = json!({ "object_id": id(), "mode": "standard" });
    let conflict = create(Some("key-1"), &other_body);
    assert_eq!(conflict.head.status, 409);
    assert_eq!(error_code(&conflict), "idempotency_conflict");
    assert_eq!(create(Some("key-2"), &body).head.status, 409);

    // The mode is explicit: no default, no inference, no unknown fields.
    let invalid = [
        json!({ "object_id": id() }),
        json!({ "object_id": id(), "mode": "auto" }),
        json!({ "object_id": id(), "mode": "Standard" }),
        json!({ "object_id": id(), "mode": "standard", "filename": "contract.pdf" }),
        json!({ "object_id": "not-a-uuid", "mode": "vault" }),
        json!([]),
    ];
    for (index, body) in invalid.iter().enumerate() {
        let response = create(Some(&format!("invalid-{index}")), body);
        assert_eq!(response.head.status, 400, "{body}");
        assert_eq!(error_code(&response), "invalid_request");
    }
    assert_eq!(
        create(None, &json!({ "object_id": id(), "mode": "vault" }))
            .head
            .status,
        400
    );
    assert_eq!(create(Some("bad key"), &other_body).head.status, 400);
    let vault = id();
    let vault_created = create(
        Some("key-3"),
        &json!({ "object_id": vault, "mode": "vault" }),
    );
    assert_eq!(vault_created.head.status, 201);
    let parsed: Value = serde_json::from_slice(&vault_created.body).unwrap();
    assert_eq!(parsed["mode"], "vault");

    // Version writes.
    let write = |scope: &RequestScope, object: uuid::Uuid, if_match: Option<&str>| {
        let target = format!("/workspaces/{}/objects/{}/versions", ws.0, object);
        let mut head =
            RequestHead::new(Method::Post, target).with_header(drive::MODE_HEADER, "standard");
        if let Some(value) = if_match {
            head = head.with_header("If-Match", value);
        }
        drive::handle(&world.drive, scope, &head, CONTENT)
    };
    let missing_precondition = write(&owner, object, None);
    assert_eq!(missing_precondition.head.status, 428);
    assert_eq!(error_code(&missing_precondition), "precondition_required");
    assert_eq!(write(&owner, object, Some("\"1\"")).head.status, 412);
    assert_eq!(write(&owner, object, Some("W/\"0\"")).head.status, 400);
    assert_eq!(write(&owner, object, Some("*")).head.status, 400);
    let written = write(&owner, object, Some("\"0\""));
    assert_eq!(written.head.status, 201);
    assert_eq!(written.head.get("etag"), Some("\"1\""));
    assert!(!contains(&written.body, b"CANARY"));
    assert_eq!(
        world.read(&owner, ws, ObjectId(object), 1).unwrap(),
        CONTENT
    );

    // Hidden and missing objects are the same generic bilingual 404.
    let stranger = world.member(owner.tenant, WorkspaceRole::Member);
    let hidden = write(&stranger, object, Some("\"1\""));
    let missing = write(&stranger, id(), Some("\"1\""));
    assert_eq!(hidden.head.status, 404);
    assert_eq!(hidden, missing);
    let parsed: Value = serde_json::from_slice(&hidden.body).unwrap();
    assert!(!parsed["message"]["en"].as_str().unwrap().is_empty());
    assert!(!parsed["message"]["ar"].as_str().unwrap().is_empty());
    assert_eq!(parsed.as_object().unwrap().len(), 2);
    let get = RequestHead::new(Method::Get, format!("/workspaces/{}/objects", ws.0));
    assert_eq!(
        drive::handle(&world.drive, &owner, &get, b"").head.status,
        404
    );
}

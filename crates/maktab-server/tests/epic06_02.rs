//! S06-02 integration tests: the role matrix through real tables, invitations, the
//! `/s/:token` gateway, revocation fences, tiles-only pixels, row-level isolation, the
//! locator role, the Private Vault, idempotent retries, audit records and back-off.
//!
//! Runs against the PostgreSQL named by `DATABASE_URL`. With `MAKTAB_REQUIRE_POSTGRES=1`
//! (Linux CI) a missing `DATABASE_URL` fails the tests instead of skipping them.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/share_db.rs"]
mod share_db;

use maktab_crypto::share::ShareToken;
use maktab_crypto::{OsRandom, SecretString};
use maktab_protocol::drive::{
    AccessBoundary, DriveErrorCode, DriveScope, ItemId, ItemKind, Revision, VersionId,
};
use maktab_protocol::sharing::{
    ChallengeId, CreateInviteRequest, CreateLinkRequest, GateErrorCode, GrantSource, InviteId,
    LinkAudience, LinkId, PatchLinkRequest, PutPermissionRequest, ShareAction, ShareChannel,
    ShareRole, LINK_SESSION_TTL_SECS, OTP_MAX_ATTEMPTS, OTP_TTL_SECS,
};
use maktab_protocol::OperationId;
use maktab_server::drive::acl::{
    purge_link_counters, purge_share_receipts, AclSubject, Actor, Authority, Authorizer, Denied,
    IdentityFence, MemberRow, Permit, ShareAuditEvent, Standing, RECEIPT_RETENTION_SECS,
    TOPIC_LINK_ALERT, TRANSFER_OFFER_TTL_SECS,
};
use maktab_server::drive::invites::InviteLocation;
use maktab_server::drive::pg::{verify_locator_login, verify_runtime_login_role, PgDriveTx};
use maktab_server::drive::share_gateway::{
    inert_shell_response, ChallengeInput, Gate, GateRequest, GatedRelease, LinkLocation,
    NetworkKey, OpaqueSession, Redemption, ShareGateway, LINK_DAILY_CEILING,
    LINK_DAILY_FAILURE_CAP, LINK_FREE_FAILURES, LINK_NETWORK_ALLOWANCE, LINK_SLOW_LANE_PER_MINUTE,
};
use maktab_server::drive::tiles::{
    carries_mark, decode_tile, encode_tile, read_mark, RgbaTile, TileCoord, TileService,
    TileSource, TileViewer,
};
use maktab_server::drive::tree::{CreateItem, DriveTree, MoveItem, Trash};
use maktab_server::drive::{DriveDbRole, DriveError};
use postgres::error::SqlState;
use postgres::Client;
use share_db::{actor, identity, member_row, run_tx, scope, World};
use std::sync::{Arc, Barrier};
use uuid::Uuid;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn code_of(result: Result<impl Sized, DriveError>) -> Option<DriveErrorCode> {
    result.err().map(|err| err.code)
}

/// Whether `who` may do `action` on `item`, asked through the single authority.
fn can(w: &World, who: &Actor, item: ItemId, action: ShareAction) -> Result<(), Denied> {
    w.app(|tx| {
        let effective = w.authority.resolve(tx, who, item)?;
        let authority = Authority::Account {
            item_id: item,
            effective,
        };
        w.authority.require(tx, &authority, action).map(|_| ())
    })
}

fn check(
    w: &World,
    location: LinkLocation,
    cookie: &ShareToken,
    item: ItemId,
    action: ShareAction,
) -> Result<Permit, Denied> {
    w.app(|tx| {
        w.gateway
            .check(tx, location, cookie, item, action, ShareChannel::Api)
    })
}

fn revision_of(w: &World, item: ItemId) -> Revision {
    let row =
        w.db.connect_superuser()
            .query_one(
                "SELECT revision FROM drive_items WHERE item_id = $1",
                &[&item.0],
            )
            .expect("item revision");
    Revision(row.get(0))
}

#[test]
fn migration_order_places_the_acl_migration_right_after_drive() {
    let ids: Vec<&str> = maktab_server::MIGRATIONS.iter().map(|m| m.id).collect();
    let drive = ids
        .iter()
        .position(|id| *id == "0601_drive")
        .expect("0601_drive is listed");
    assert_eq!(ids.get(drive + 1), Some(&"0602_acl"));
    assert_eq!(ids.get(drive + 2), Some(&"0603_share_hardening"));
    for id in [
        "0602_acl",
        "0603_share_hardening",
        "0604_share_audit_regions",
    ] {
        assert_eq!(ids.iter().filter(|listed| **listed == id).count(), 1);
    }
    // The audit regions migration widens a table of 0301_drive_blob_grants, so it runs
    // after it; only the storage, restore and search/templates migrations, appended later,
    // follow it.
    let blob = ids
        .iter()
        .position(|id| *id == "0301_drive_blob_grants")
        .expect("0301_drive_blob_grants is listed");
    let regions = ids
        .iter()
        .position(|id| *id == "0604_share_audit_regions")
        .expect("0604_share_audit_regions is listed");
    assert!(blob < regions);
    assert!(ids[regions + 1..].iter().all(|id| {
        [
            "0605_", "0606_", "0607_", "0608_", "0609_", "0610_", "0611_", "0612_", "0613_",
            "0614_", "0803_", "0804_", "0805_", "0806_", "0807_", "0901_", "0902_", "0903_",
            "0904_", "0905_", "0906_", "0907_", "0908_", "0909_", "0910_", "0911_", "0912_",
            "0913_", "0914_",
        ]
        .iter()
        .any(|prefix| id.starts_with(prefix))
    }));
    assert_eq!(
        ids,
        [
            "0401_identity",
            "0402_devices",
            "0501_collab_genesis",
            "0601_drive",
            "0602_acl",
            "0603_share_hardening",
            "0301_drive_blob_grants",
            "0802_sign_report",
            "0604_share_audit_regions",
            "0605_storage",
            "0606_quarantine_audit",
            "0607_restore_reconcile_fence",
            "0608_tile_cleanup",
            "0609_identity_restore",
            "0610_identity_restore_fence",
            "0611_search_templates",
            "0612_comments_mentions",
            "0803_collab_log",
            "0804_sharing_limits",
            "0803_sign",
            "0804_fields",
            "0613_pdf_exports",
            "0613_history",
            "0614_history_audit",
            "0805_provider",
            "0806_automation",
            "0807_integrations",
            "0901_history_guard",
            "0902_agent_grants",
            "0903_regional_live",
            "0904_live_history",
            "0905_member_tenure",
            "0906_regional_auth_bindings",
            "0907_regional_binding_restore",
            "0908_identity_restore_scope",
            "0909_regional_removal_lock",
            "0910_regional_membership",
            "0911_regional_org_revocation",
            "0912_workspace_member_tenure",
            "0913_signout_receipts",
            "0914_regional_drive_history",
        ]
    );
}

#[test]
fn role_matrix_matches_direct_inherited_restricted_and_signer_only() {
    let Some(w) = World::new("matrix") else {
        return;
    };
    let folder = w.folder(w.root, "العقود");
    let file = w.file(folder, "عقد.docx");
    let closed = w.folder(folder, "مقيّد");
    let secret = w.file(closed, "سري.docx");

    let viewer = w.add_member(0xB0B);
    let editor = w.add_member(0xED);
    let signer = w.add_member(0x51);
    let plain = w.add_member(0x99);
    let guest = w.add_guest(0x6E);
    let group = w.add_group(0x6000, &[&editor]);

    w.grant(
        file,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    w.grant(folder, AclSubject::Group(group), ShareRole::Editor, false);
    w.grant(
        file,
        AclSubject::User(signer.actor_id),
        ShareRole::None,
        true,
    );
    w.try_app(|tx| {
        w.perms
            .set_boundary(tx, &w.owner, w.op(), closed, AccessBoundary::Restricted)
    })
    .expect("restrict folder");

    // Direct ownership.
    let seen = w.permissions(&w.owner, file).expect("owner");
    assert_eq!(
        (seen.role, seen.signer, seen.source, seen.source_item),
        (ShareRole::Owner, false, GrantSource::Owner, Some(file))
    );
    // Direct grant, and the parent it does not reach stays hidden.
    let seen = w.permissions(&viewer, file).expect("viewer");
    assert_eq!(
        (seen.role, seen.source, seen.source_item),
        (ShareRole::Viewer, GrantSource::Direct, Some(file))
    );
    assert_eq!(
        code_of(w.permissions(&viewer, folder)),
        Some(DriveErrorCode::NotFound)
    );
    // Inherited group grant.
    let seen = w.permissions(&editor, file).expect("editor");
    assert_eq!(
        (seen.role, seen.source, seen.source_item),
        (ShareRole::Editor, GrantSource::Inherited, Some(folder))
    );
    // A restricted boundary cuts inheritance, for grants above it.
    assert_eq!(w.role_of(&editor, closed), None);
    assert_eq!(w.role_of(&editor, secret), None);
    assert_eq!(w.role_of(&w.owner, secret), Some(ShareRole::Owner));
    // Signer only: no role, the signer flag and nothing but the ceremony.
    let seen = w.permissions(&signer, file).expect("signer");
    assert_eq!(
        (seen.role, seen.signer, seen.source),
        (ShareRole::None, true, GrantSource::Direct)
    );
    assert_eq!(
        can(&w, &signer, file, ShareAction::OpenSignCeremony),
        Ok(())
    );
    for action in [
        ShareAction::View,
        ShareAction::Download,
        ShareAction::Comment,
        ShareAction::Edit,
        ShareAction::History,
    ] {
        assert!(can(&w, &signer, file, action).is_err());
    }
    // No grant at all, and guests, see nothing.
    assert_eq!(w.role_of(&plain, file), None);
    assert_eq!(w.role_of(&guest, file), None);
    // An actor whose session is not bound to this tenant sees nothing.
    let unbound = Actor {
        tenant_bound: false,
        ..w.owner
    };
    assert_eq!(w.role_of(&unbound, file), None);

    // The action matrix on real rows.
    assert_eq!(can(&w, &viewer, file, ShareAction::View), Ok(()));
    assert_eq!(
        can(&w, &viewer, file, ShareAction::Comment),
        Err(Denied::Forbidden)
    );
    assert_eq!(can(&w, &editor, file, ShareAction::Edit), Ok(()));
    assert_eq!(can(&w, &editor, file, ShareAction::History), Ok(()));
    assert_eq!(
        can(&w, &editor, file, ShareAction::ManageAccess),
        Err(Denied::Forbidden)
    );
    assert_eq!(can(&w, &w.owner, file, ShareAction::ManageLinks), Ok(()));
    assert_eq!(
        can(&w, &plain, file, ShareAction::View),
        Err(Denied::Hidden)
    );

    // Sharing mutations are owner only. Hidden items answer 404, visible ones 403.
    let put = |who: &Actor| {
        w.try_app(|tx| {
            w.perms.put(
                tx,
                who,
                w.op(),
                file,
                AclSubject::User(plain.actor_id),
                PutPermissionRequest {
                    role: ShareRole::Viewer,
                    signer: false,
                },
            )
        })
    };
    assert_eq!(code_of(put(&editor)), Some(DriveErrorCode::Forbidden));
    assert_eq!(code_of(put(&guest)), Some(DriveErrorCode::NotFound));
    assert_eq!(code_of(put(&unbound)), Some(DriveErrorCode::NotFound));

    // The Drive tree asks the same authority.
    let create = |who: &Actor, parent: ItemId| {
        w.try_app(|tx| {
            w.tree.create_item(
                tx,
                CreateItem {
                    actor_id: who.actor_id,
                    op_id: OperationId(w.fresh()),
                    item_id: ItemId(w.fresh()),
                    parent_id: parent,
                    kind: ItemKind::Folder,
                    name: String::from("جديد"),
                    vault: false,
                },
            )
        })
    };
    assert_eq!(
        code_of(create(&viewer, folder)),
        Some(DriveErrorCode::NotFound)
    );
    assert_eq!(
        code_of(create(&editor, closed)),
        Some(DriveErrorCode::NotFound)
    );
    create(&editor, folder).expect("an inherited Editor may create in the folder");

    // Transfer takes two steps: the owner offers, and the named successor accepts in a
    // request of their own.
    let offer = |who: &Actor, successor: &Actor| {
        w.try_app(|tx| {
            w.perms
                .offer_transfer(tx, who, w.op(), file, successor.actor_id)
        })
    };
    let take = |who: &Actor| w.try_app(|tx| w.perms.accept_transfer(tx, who, w.op(), file));
    assert_eq!(
        code_of(offer(&editor, &plain)),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(
        code_of(offer(&w.owner, &guest)),
        Some(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        code_of(offer(&w.owner, &w.owner)),
        Some(DriveErrorCode::InvalidInput)
    );
    // Nothing was offered yet, so there is nothing to accept.
    assert_eq!(code_of(take(&plain)), Some(DriveErrorCode::NotFound));
    let before = w.permissions(&w.owner, file).expect("epoch").epoch;
    let offered = offer(&w.owner, &plain).expect("offer");
    assert_eq!(
        (offered.item_id, offered.successor, offered.expires_at),
        (file, plain.actor_id, w.now().plus(TRANSFER_OFFER_TTL_SECS))
    );
    // The offer alone moves nothing.
    let seen = w.permissions(&w.owner, file).expect("still the owner");
    assert_eq!(
        (seen.role, seen.source, seen.epoch),
        (ShareRole::Owner, GrantSource::Owner, before)
    );
    assert_eq!(w.role_of(&plain, file), None);
    // Nobody but the named successor can accept it, and the owner cannot accept for them.
    let unbound_successor = Actor {
        tenant_bound: false,
        ..plain
    };
    for other in [&editor, &guest, &w.owner, &unbound_successor] {
        assert_eq!(code_of(take(other)), Some(DriveErrorCode::NotFound));
    }
    // The owner can take the offer back, and nobody else can.
    let cancel = |who: &Actor, op_id: OperationId| {
        w.try_app(|tx| w.perms.cancel_transfer(tx, who, op_id, file))
    };
    for other in [&editor, &plain, &guest] {
        assert!(cancel(other, w.op()).is_err());
    }
    let cancel_op = w.op();
    cancel(&w.owner, cancel_op).expect("the owner cancels");
    cancel(&w.owner, cancel_op).expect("retried cancel");
    assert_eq!(
        code_of(cancel(&w.owner, w.op())),
        Some(DriveErrorCode::NotFound)
    );
    assert_eq!(code_of(take(&plain)), Some(DriveErrorCode::NotFound));
    assert_eq!(w.role_of(&plain, file), None);
    offer(&w.owner, &plain).expect("offer again");
    let accept_op = w.op();
    let accept = || w.try_app(|tx| w.perms.accept_transfer(tx, &plain, accept_op, file));
    let after = accept().expect("the successor accepts").epoch;
    assert!(after.0 > before.0);
    // A retried acceptance returns the stored result and changes nothing more.
    assert_eq!(accept().expect("retried acceptance").epoch, after);
    assert_eq!(w.permissions(&plain, file).expect("epoch").epoch, after);
    let seen = w.permissions(&plain, file).expect("successor");
    assert_eq!(
        (seen.role, seen.source),
        (ShareRole::Owner, GrantSource::Owner)
    );
    // The former owner keeps only what the ancestors give, and can no longer transfer.
    let seen = w.permissions(&w.owner, file).expect("former owner");
    assert_eq!(seen.source, GrantSource::InheritedOwner);
    assert_eq!(
        code_of(offer(&w.owner, &editor)),
        Some(DriveErrorCode::Forbidden)
    );
    // The accepted offer is gone: it cannot be accepted a second time under a new key.
    assert_eq!(code_of(take(&plain)), Some(DriveErrorCode::NotFound));

    // Group removal fences at once. The decision cache is warm and its invalidation
    // message is never delivered here: the epoch read from the primary is the fence.
    assert_eq!(w.role_of(&editor, file), Some(ShareRole::Editor));
    assert!(!w.cache.is_empty());
    w.admin(|tx| IdentityFence::remove_group_member(tx, &w.authority, group, editor.actor_id));
    assert_eq!(w.role_of(&editor, file), None);
    assert_eq!(
        can(&w, &editor, file, ShareAction::View),
        Err(Denied::Hidden)
    );

    // A workspace grant reaches members, never guests.
    w.try_app(|tx| {
        w.perms.put(
            tx,
            &plain,
            w.op(),
            file,
            AclSubject::Workspace,
            PutPermissionRequest {
                role: ShareRole::Commenter,
                signer: false,
            },
        )
    })
    .expect("the new owner shares with the workspace");
    assert_eq!(w.role_of(&editor, file), Some(ShareRole::Commenter));
    assert_eq!(w.role_of(&viewer, file), Some(ShareRole::Commenter));
    assert_eq!(w.role_of(&guest, file), None);

    // An expiring identity loses access at its expiry, a deactivated one at once.
    let expiry = w.now().plus(100);
    w.admin(|tx| {
        IdentityFence::put_member(
            tx,
            &w.authority,
            viewer.actor_id,
            MemberRow {
                standing: Standing::Member,
                active: true,
                expires_at: Some(expiry),
            },
        )
    });
    assert_eq!(w.role_of(&viewer, file), Some(ShareRole::Commenter));
    w.clock.advance(99);
    assert_eq!(w.role_of(&viewer, file), Some(ShareRole::Commenter));
    w.clock.advance(1);
    assert_eq!(w.role_of(&viewer, file), None);
    w.admin(|tx| {
        IdentityFence::put_member(
            tx,
            &w.authority,
            editor.actor_id,
            MemberRow {
                active: false,
                ..member_row()
            },
        )
    });
    assert_eq!(w.role_of(&editor, file), None);
    w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, signer.actor_id));
    assert!(can(&w, &signer, file, ShareAction::OpenSignCeremony).is_err());

    // The identity projection is not writable by the application role.
    assert_eq!(
        code_of(w.try_app(|tx| IdentityFence::put_member(
            tx,
            &w.authority,
            guest.actor_id,
            member_row()
        ))),
        Some(DriveErrorCode::Forbidden)
    );
}

struct Invited {
    invite_id: InviteId,
    token: ShareToken,
    location: InviteLocation,
}

fn invite(
    w: &World,
    issuer: &Actor,
    item: ItemId,
    email: &str,
    role: ShareRole,
    ttl: u64,
) -> Invited {
    let invite_id = InviteId(w.fresh());
    let request = CreateInviteRequest {
        email: String::from(email),
        role,
        signer: false,
        expires_at: w.now().plus(ttl),
    };
    w.try_app(|tx| {
        w.invites
            .create(tx, issuer, w.op(), item, invite_id, &request)
    })
    .expect("create invite");
    // No secret exists until the mail worker delivers.
    assert_eq!(w.mailer.delivered_count(), 0);
    let token = deliver(w, invite_id);
    let location = w
        .locate(|locator| w.gateway.locate_invite(locator, &token))
        .expect("locator")
        .expect("invite is routable");
    assert_eq!(location.invite_id, invite_id);
    Invited {
        invite_id,
        token,
        location,
    }
}

fn deliver(w: &World, invite_id: InviteId) -> ShareToken {
    assert!(w
        .try_app(|tx| w.invites.deliver(tx, invite_id))
        .expect("deliver invite"));
    let mail = w.mailer.take().pop().expect("invitation mail");
    assert!(!mail.is_code);
    ShareToken::parse(mail.secret.expose()).expect("canonical invite secret")
}

fn accept(
    w: &World,
    invited: &Invited,
    who: &Actor,
    mailbox: &str,
) -> Result<ShareRole, DriveErrorCode> {
    w.try_app(|tx| {
        w.invites.accept(
            tx,
            w.op(),
            invited.location,
            &identity(who, mailbox),
            &invited.token,
        )
    })
    .map(|accepted| accepted.role)
    .map_err(|err| err.code)
}

#[test]
fn invites_need_the_intended_verified_identity_and_a_scanner_get_changes_nothing() {
    let Some(w) = World::new("invites") else {
        return;
    };
    let file = w.file(w.root, "دعوة.docx");
    let newcomer = actor(0x9E57);
    let other = w.add_member(0x07E4);

    let invited = invite(
        &w,
        &w.owner,
        file,
        " Guest@Example.COM ",
        ShareRole::Viewer,
        3600,
    );

    // A mail scanner follows the link: the shell is static and nothing is consumed.
    let mut superuser = w.db.connect_superuser();
    let snapshot = |client: &mut Client| -> (bool, bool, i64, i64) {
        let row = client
            .query_one(
                "SELECT accepted_by IS NULL, revoked_at IS NULL, \
                        (SELECT count(*) FROM acl_entries), \
                        (SELECT acl_epoch FROM workspaces) \
                   FROM invites WHERE invite_id = $1",
                &[&invited.invite_id.0],
            )
            .expect("invite row");
        (row.get(0), row.get(1), row.get(2), row.get(3))
    };
    let before = snapshot(&mut superuser);
    for _ in 0..3 {
        assert_eq!(inert_shell_response().status, 200);
        let routed = w
            .locate(|locator| w.gateway.locate_invite(locator, &invited.token))
            .expect("locator");
        assert_eq!(routed, Some(invited.location));
    }
    assert_eq!(snapshot(&mut superuser), before);
    assert_eq!(w.mailer.delivered_count(), 0);
    assert_eq!(w.role_of(&newcomer, file), None);

    // The wrong mailbox, an unbound session and a wrong secret are the same 404.
    assert_eq!(
        accept(&w, &invited, &other, "other@example.com"),
        Err(DriveErrorCode::NotFound)
    );
    let unbound = Actor {
        tenant_bound: false,
        ..newcomer
    };
    assert_eq!(
        accept(&w, &invited, &unbound, "guest@example.com"),
        Err(DriveErrorCode::NotFound)
    );
    let stranger_secret = ShareToken::generate(&OsRandom).expect("random secret");
    assert_eq!(
        w.locate(|locator| w.gateway.locate_invite(locator, &stranger_secret))
            .expect("locator"),
        None
    );
    let forged = Invited {
        invite_id: invited.invite_id,
        token: stranger_secret,
        location: invited.location,
    };
    assert_eq!(
        accept(&w, &forged, &newcomer, "guest@example.com"),
        Err(DriveErrorCode::NotFound)
    );
    assert_eq!(snapshot(&mut superuser), before);

    // A failed mail delivery rolls its secret rotation back.
    w.mailer.fail_next();
    assert_eq!(
        code_of(w.try_app(|tx| w.invites.deliver(tx, invited.invite_id))),
        Some(DriveErrorCode::Unavailable)
    );
    assert!(w
        .locate(|locator| w.gateway.locate_invite(locator, &invited.token))
        .expect("locator")
        .is_some());
    // A resend replaces the secret: the earlier mail is dead.
    let resent = Invited {
        invite_id: invited.invite_id,
        token: deliver(&w, invited.invite_id),
        location: invited.location,
    };
    assert_eq!(
        w.locate(|locator| w.gateway.locate_invite(locator, &invited.token))
            .expect("locator"),
        None
    );
    assert_eq!(
        accept(&w, &invited, &newcomer, "guest@example.com"),
        Err(DriveErrorCode::NotFound)
    );

    // The invited mailbox, canonicalized, is accepted exactly once and becomes a guest.
    assert_eq!(
        accept(&w, &resent, &newcomer, "GUEST@example.com"),
        Ok(ShareRole::Viewer)
    );
    assert_eq!(w.role_of(&newcomer, file), Some(ShareRole::Viewer));
    let kind: String = superuser
        .query_one(
            "SELECT kind FROM workspace_members WHERE principal_id = $1",
            &[&newcomer.actor_id.0],
        )
        .expect("guest row")
        .get(0);
    assert_eq!(kind, "guest");
    assert_eq!(
        accept(&w, &resent, &newcomer, "guest@example.com"),
        Err(DriveErrorCode::NotFound)
    );
    assert_eq!(
        accept(&w, &resent, &other, "guest@example.com"),
        Err(DriveErrorCode::NotFound)
    );

    // Acceptance never lowers a grant the acceptor already holds.
    let editor = w.add_member(0xED17);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    let lower = invite(
        &w,
        &w.owner,
        file,
        "editor@example.com",
        ShareRole::Viewer,
        3600,
    );
    assert_eq!(
        accept(&w, &lower, &editor, "editor@example.com"),
        Ok(ShareRole::Editor)
    );
    assert_eq!(w.role_of(&editor, file), Some(ShareRole::Editor));

    // Expired exactly at its expiry.
    let short = invite(
        &w,
        &w.owner,
        file,
        "late@example.com",
        ShareRole::Viewer,
        60,
    );
    w.clock.advance(60);
    assert_eq!(
        accept(&w, &short, &actor(0x1A7E), "late@example.com"),
        Err(DriveErrorCode::NotFound)
    );

    // Cancelled by the owner.
    let cancelled = invite(
        &w,
        &w.owner,
        file,
        "gone@example.com",
        ShareRole::Viewer,
        3600,
    );
    w.try_app(|tx| {
        w.invites
            .cancel(tx, &w.owner, w.op(), file, cancelled.invite_id)
    })
    .expect("cancel");
    assert_eq!(
        accept(&w, &cancelled, &actor(0x60E), "gone@example.com"),
        Err(DriveErrorCode::NotFound)
    );

    // The issuer lost the right to share before acceptance.
    let co_owner = w.add_member(0xC0);
    w.grant(
        w.root,
        AclSubject::User(co_owner.actor_id),
        ShareRole::Editor,
        false,
    );
    let theirs = w.folder_by(&co_owner, w.root, "مشترك");
    let from_co_owner = invite(
        &w,
        &co_owner,
        theirs,
        "friend@example.com",
        ShareRole::Viewer,
        3600,
    );
    w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, co_owner.actor_id));
    assert_eq!(
        accept(&w, &from_co_owner, &actor(0xF41E), "friend@example.com"),
        Err(DriveErrorCode::NotFound)
    );

    // Only an owner may invite.
    let request = CreateInviteRequest {
        email: String::from("x@example.com"),
        role: ShareRole::Viewer,
        signer: false,
        expires_at: w.now().plus(600),
    };
    assert_eq!(
        code_of(w.try_app(|tx| {
            w.invites
                .create(tx, &editor, w.op(), file, InviteId(w.fresh()), &request)
        })),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(
        code_of(w.try_app(|tx| {
            w.invites
                .create(tx, &other, w.op(), file, InviteId(w.fresh()), &request)
        })),
        Some(DriveErrorCode::NotFound)
    );
}

fn refused(gate: maktab_server::drive::share_gateway::Gate<impl Sized>) -> Option<GateErrorCode> {
    gate.refusal().map(|refusal| refusal.code)
}

#[test]
fn passcode_and_one_time_code_compose_and_codes_lock_expire_and_redeem_once() {
    let Some(w) = World::new("otp") else {
        return;
    };
    let file = w.file(w.root, "عرض.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("correct horse"));
    request.otp_required = true;
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    assert_eq!(location.link_id, link_id);
    assert_eq!(location.scope, w.sc);

    let browser_one = share_db::browser_nonce();
    let nonce: &[u8] = &browser_one;
    let passcode = SecretString::new("correct horse");
    let wrong_passcode = SecretString::new("battery staple");
    let mailbox = SecretString::new("Visitor@Example.com");
    let bare = w.gate(&token, nonce);
    let gated = GateRequest {
        passcode: Some(&passcode),
        ..bare
    };
    let redeem = |gate: GateRequest<'_>, otp: Option<(ChallengeId, &SecretString)>| {
        w.redeem(location, &Redemption { gate, otp })
    };

    // Without a code the link asks for one. Without the passcode no code is ever mailed.
    assert_eq!(
        refused(redeem(gated, None)),
        Some(GateErrorCode::OtpRequired)
    );
    assert_eq!(
        w.challenge(location, bare, Some(&mailbox)).err(),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert_eq!(
        w.challenge(
            location,
            GateRequest {
                passcode: Some(&wrong_passcode),
                ..bare
            },
            Some(&mailbox)
        )
        .err(),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert_eq!(
        w.challenge(location, gated, None).err(),
        Some(GateErrorCode::InvalidInput)
    );
    assert_eq!(w.mailer.delivered_count(), 0);

    // Five wrong codes lock the challenge, even for the right code.
    let (locked, code, sent_to) = w
        .challenge(location, gated, Some(&mailbox))
        .expect("challenge");
    assert!(sent_to.expose() == "visitor@example.com");
    assert!(code.len() == 8 && code.expose().bytes().all(|b| b.is_ascii_digit()));
    let wrong = SecretString::new(if code.expose() == "00000000" {
        "00000001"
    } else {
        "00000000"
    });
    for _ in 0..OTP_MAX_ATTEMPTS {
        assert_eq!(
            refused(redeem(bare, Some((locked, &wrong)))),
            Some(GateErrorCode::OtpRejected)
        );
    }
    assert_eq!(
        refused(redeem(bare, Some((locked, &code)))),
        Some(GateErrorCode::OtpRejected)
    );
    let attempts: i16 =
        w.db.connect_superuser()
            .query_one(
                "SELECT attempts FROM link_challenges WHERE challenge_id = $1",
                &[&locked.0],
            )
            .expect("challenge row")
            .get(0);
    assert_eq!(i64::from(attempts), i64::from(OTP_MAX_ATTEMPTS));
    // The lockout left one audit record: a code, the link and no visitor identity.
    let lockouts: Vec<_> = w
        .audit_events()
        .into_iter()
        .filter(|record| record.event == ShareAuditEvent::OtpLockout)
        .collect();
    assert_eq!(lockouts.len(), 1);
    assert_eq!(
        (lockouts[0].actor, lockouts[0].item_id, lockouts[0].object),
        (None, Some(file), Some(link_id.0))
    );

    // A resend invalidates the earlier code of the same browser.
    let (first, first_code, _) = w.challenge(location, gated, Some(&mailbox)).expect("first");
    let (second, second_code, _) = w
        .challenge(location, gated, Some(&mailbox))
        .expect("second");
    assert_eq!(
        refused(redeem(bare, Some((first, &first_code)))),
        Some(GateErrorCode::OtpRejected)
    );
    // A code is bound to the browser it was requested from.
    let browser_two = share_db::browser_nonce();
    let elsewhere = w.gate(&token, &browser_two);
    assert_eq!(
        refused(redeem(elsewhere, Some((second, &second_code)))),
        Some(GateErrorCode::OtpRejected)
    );
    let session = redeem(bare, Some((second, &second_code)))
        .granted()
        .expect("session");
    // And it is redeemed exactly once.
    assert_eq!(
        refused(redeem(bare, Some((second, &second_code)))),
        Some(GateErrorCode::OtpRejected)
    );

    // The session is an opaque host-only cookie scoped to this one link.
    let header = session.set_cookie_header().expect("cookie header");
    assert!(header.starts_with("__Host-maktab_share="));
    assert!(header.contains("; Secure; HttpOnly;"));
    let routed = w
        .locate(|locator| w.gateway.locate_session(locator, session.cookie()))
        .expect("locator");
    assert_eq!(routed, Some(location));
    let view = w
        .app(|tx| w.gateway.view(tx, location, session.cookie()))
        .expect("view");
    assert_eq!(
        (view.item_id, view.role, view.tiles_only),
        (file, ShareRole::Viewer, false)
    );
    assert_eq!(view.expires_at, session.expires_at);
    assert!(check(&w, location, session.cookie(), file, ShareAction::View).is_ok());
    for action in [
        ShareAction::Comment,
        ShareAction::Edit,
        ShareAction::History,
        ShareAction::OpenSignCeremony,
        ShareAction::ManageAccess,
        ShareAction::ManageLinks,
        ShareAction::Delete,
        ShareAction::OfflineSync,
    ] {
        assert_eq!(
            check(&w, location, session.cookie(), file, action).err(),
            Some(Denied::Forbidden)
        );
    }
    // Another item is never reachable under this session.
    let sibling = w.file(w.root, "آخر.docx");
    assert_eq!(
        check(&w, location, session.cookie(), sibling, ShareAction::View).err(),
        Some(Denied::Hidden)
    );
    // The secret itself is not a session.
    assert_eq!(
        check(&w, location, &token, file, ShareAction::View).err(),
        Some(Denied::Hidden)
    );

    // Two concurrent redemptions of one code: exactly one session.
    let (raced, raced_code, _) = w.challenge(location, gated, Some(&mailbox)).expect("raced");
    let barrier = Arc::new(Barrier::new(2));
    let gateway = &w.gateway;
    let db = &w.db;
    let sc = w.sc;
    let granted: usize = std::thread::scope(|threads| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let barrier = barrier.clone();
                let raced_code = &raced_code;
                threads.spawn(move || {
                    let (mut client, verified) = db.connect_app();
                    barrier.wait();
                    let input = Redemption {
                        gate: bare,
                        otp: Some((raced, raced_code)),
                    };
                    run_tx(&mut client, &verified, sc, |tx| {
                        gateway.redeem(tx, location, &input)
                    })
                    .expect("redeem")
                    .granted()
                    .is_some()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| usize::from(handle.join().expect("redeemer thread")))
            .sum()
    });
    assert_eq!(granted, 1);

    // A code lives ten minutes: usable one second before, expired exactly at ten.
    let (early, early_code, _) = w.challenge(location, gated, Some(&mailbox)).expect("early");
    w.clock.advance(OTP_TTL_SECS - 1);
    assert!(redeem(bare, Some((early, &early_code))).granted().is_some());
    let (late, late_code, _) = w.challenge(location, gated, Some(&mailbox)).expect("late");
    w.clock.advance(OTP_TTL_SECS);
    assert_eq!(
        refused(redeem(bare, Some((late, &late_code)))),
        Some(GateErrorCode::OtpRejected)
    );

    // The session needs re-gating after fifteen minutes.
    let (fresh, fresh_code, _) = w.challenge(location, gated, Some(&mailbox)).expect("fresh");
    let short = redeem(bare, Some((fresh, &fresh_code)))
        .granted()
        .expect("session");
    assert_eq!(short.expires_at, w.now().plus(LINK_SESSION_TTL_SECS));
    w.clock.advance(LINK_SESSION_TTL_SECS - 1);
    assert!(check(&w, location, short.cookie(), file, ShareAction::View).is_ok());
    w.clock.advance(1);
    assert_eq!(
        check(&w, location, short.cookie(), file, ShareAction::View).err(),
        Some(Denied::Hidden)
    );

    // A passcode-only link: the passcode alone opens it, and nothing else does.
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    let (_, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let bare = w.gate(&token, nonce);
    let sesame = SecretString::new("open sesame");
    let redeem = |gate: GateRequest<'_>| w.redeem(location, &Redemption { gate, otp: None });
    assert_eq!(refused(redeem(bare)), Some(GateErrorCode::PasscodeRequired));
    assert_eq!(
        refused(redeem(GateRequest {
            passcode: Some(&wrong_passcode),
            ..bare
        })),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert!(redeem(GateRequest {
        passcode: Some(&sesame),
        ..bare
    })
    .granted()
    .is_some());
    // Asking a link without a code requirement for a code is refused.
    assert_eq!(
        w.challenge(
            location,
            GateRequest {
                passcode: Some(&sesame),
                ..bare
            },
            Some(&mailbox)
        )
        .err(),
        Some(GateErrorCode::InvalidInput)
    );

    // Codes and sessions never outlive the link.
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.otp_required = true;
    request.expires_at = w.now().plus(300);
    let link_expiry = request.expires_at;
    let (_, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let bare = w.gate(&token, nonce);
    let (bounded, bounded_code, _) = w
        .challenge(location, bare, Some(&mailbox))
        .expect("bounded");
    let session = w
        .redeem(
            location,
            &Redemption {
                gate: bare,
                otp: Some((bounded, &bounded_code)),
            },
        )
        .granted()
        .expect("session");
    assert_eq!(session.expires_at, link_expiry);
    let (pending, pending_code, _) = w
        .challenge(location, bare, Some(&mailbox))
        .expect("pending");
    w.clock.advance(300);
    assert_eq!(
        check(&w, location, session.cookie(), file, ShareAction::View).err(),
        Some(Denied::Hidden)
    );
    assert_eq!(
        refused(w.redeem(
            location,
            &Redemption {
                gate: bare,
                otp: Some((pending, &pending_code)),
            },
        )),
        Some(GateErrorCode::NotFound)
    );
    assert_eq!(
        w.challenge(location, bare, Some(&mailbox)).err(),
        Some(GateErrorCode::NotFound)
    );
}

#[test]
fn link_audiences_are_checked_at_redemption_and_again_on_every_release() {
    let Some(w) = World::new("audience") else {
        return;
    };
    let file = w.file(w.root, "جمهور.docx");
    let viewer = w.add_member(0xB0B);
    let editor = w.add_member(0xED);
    let stranger = w.add_member(0x57);
    let guest = w.add_guest(0x6E);
    w.grant(
        file,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    w.grant(
        file,
        AclSubject::User(guest.actor_id),
        ShareRole::Viewer,
        false,
    );
    let browser = share_db::browser_nonce();
    let nonce: &[u8] = &browser;
    let open_as = |location, token: &ShareToken, who: Option<&Actor>, mailbox: &str| {
        let visitor = who.map(|who| identity(who, mailbox));
        w.redeem(
            location,
            &Redemption {
                gate: GateRequest {
                    visitor: visitor.as_ref(),
                    ..w.gate(token, nonce)
                },
                otp: None,
            },
        )
    };

    // Restricted: a signed-in account that already has access, capped by both roles.
    let (_, token) = w.link(
        file,
        &w.link_request(LinkAudience::Restricted, ShareRole::Editor),
    );
    let location = w.locate_link(&token).expect("routable");
    assert_eq!(
        refused(open_as(location, &token, None, "")),
        Some(GateErrorCode::SignInRequired)
    );
    assert_eq!(
        refused(open_as(location, &token, Some(&stranger), "s@example.com")),
        Some(GateErrorCode::NotFound)
    );
    let as_viewer = open_as(location, &token, Some(&viewer), "v@example.com")
        .granted()
        .expect("viewer session");
    let as_editor = open_as(location, &token, Some(&editor), "e@example.com")
        .granted()
        .expect("editor session");
    assert!(check(&w, location, as_viewer.cookie(), file, ShareAction::View).is_ok());
    assert_eq!(
        check(&w, location, as_viewer.cookie(), file, ShareAction::Edit).err(),
        Some(Denied::Forbidden)
    );
    assert!(check(&w, location, as_editor.cookie(), file, ShareAction::Edit).is_ok());
    assert_eq!(
        check(&w, location, as_editor.cookie(), file, ShareAction::History).err(),
        Some(Denied::Forbidden)
    );
    // Losing the underlying access closes the session on its next release.
    w.try_app(|tx| {
        w.perms.delete(
            tx,
            &w.owner,
            w.op(),
            file,
            AclSubject::User(viewer.actor_id),
        )
    })
    .expect("remove grant");
    assert_eq!(
        check(&w, location, as_viewer.cookie(), file, ShareAction::View).err(),
        Some(Denied::Hidden)
    );
    assert!(check(&w, location, as_editor.cookie(), file, ShareAction::View).is_ok());

    // A one-time code for a signed-in audience goes to the verified mailbox only.
    let mut request = w.link_request(LinkAudience::Restricted, ShareRole::Viewer);
    request.otp_required = true;
    let (_, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let verified = identity(&editor, "Editor@Example.com");
    let gate = GateRequest {
        visitor: Some(&verified),
        ..w.gate(&token, nonce)
    };
    let attacker = SecretString::new("attacker@example.net");
    let (challenge, code, sent_to) = w
        .challenge(location, gate, Some(&attacker))
        .expect("challenge");
    assert!(sent_to.expose() == "editor@example.com");
    // Another signed-in account cannot redeem a code sent to that mailbox.
    let other = identity(&guest, "guest@example.com");
    assert_eq!(
        refused(w.redeem(
            location,
            &Redemption {
                gate: GateRequest {
                    visitor: Some(&other),
                    ..gate
                },
                otp: Some((challenge, &code)),
            },
        )),
        Some(GateErrorCode::OtpRejected)
    );
    assert!(w
        .redeem(
            location,
            &Redemption {
                gate,
                otp: Some((challenge, &code)),
            },
        )
        .granted()
        .is_some());

    // Workspace: active members only. Guests are not the workspace.
    let (_, token) = w.link(
        file,
        &w.link_request(LinkAudience::Workspace, ShareRole::Commenter),
    );
    let location = w.locate_link(&token).expect("routable");
    assert_eq!(
        refused(open_as(location, &token, None, "")),
        Some(GateErrorCode::SignInRequired)
    );
    assert_eq!(
        refused(open_as(location, &token, Some(&guest), "g@example.com")),
        Some(GateErrorCode::NotFound)
    );
    let unbound = Actor {
        tenant_bound: false,
        ..stranger
    };
    assert_eq!(
        refused(open_as(location, &token, Some(&unbound), "s@example.com")),
        Some(GateErrorCode::NotFound)
    );
    let member = open_as(location, &token, Some(&stranger), "s@example.com")
        .granted()
        .expect("member session");
    assert!(check(&w, location, member.cookie(), file, ShareAction::Comment).is_ok());
    assert_eq!(
        check(&w, location, member.cookie(), file, ShareAction::Edit).err(),
        Some(Denied::Forbidden)
    );
    w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, stranger.actor_id));
    assert_eq!(
        check(&w, location, member.cookie(), file, ShareAction::Comment).err(),
        Some(Denied::Hidden)
    );

    // Link policy: anyone and tiles-only links are Viewer, expiry is in the future, links
    // are owner only and never carry Owner.
    let create = |who: &Actor, request| {
        code_of(w.try_app(|tx| {
            w.links
                .create(tx, who, w.op(), file, LinkId(w.fresh()), &request)
        }))
    };
    assert_eq!(
        create(
            &w.owner,
            w.link_request(LinkAudience::Anyone, ShareRole::Editor)
        ),
        Some(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        create(
            &w.owner,
            w.link_request(LinkAudience::Workspace, ShareRole::Owner)
        ),
        Some(DriveErrorCode::InvalidInput)
    );
    let mut tiles = w.link_request(LinkAudience::Workspace, ShareRole::Editor);
    tiles.tiles_only = true;
    assert_eq!(create(&w.owner, tiles), Some(DriveErrorCode::InvalidInput));
    let mut past = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    past.expires_at = w.now();
    assert_eq!(create(&w.owner, past), Some(DriveErrorCode::InvalidInput));
    assert_eq!(
        create(
            &editor,
            w.link_request(LinkAudience::Anyone, ShareRole::Viewer)
        ),
        Some(DriveErrorCode::Forbidden)
    );
}

struct PlainSource;

const CLEAN: [u8; 4] = [200, 210, 220, 255];

impl TileSource for PlainSource {
    fn render(
        &self,
        _: DriveScope,
        _: ItemId,
        _: VersionId,
        _: TileCoord,
    ) -> Result<RgbaTile, DriveError> {
        Ok(RgbaTile::filled(CLEAN))
    }
}

#[test]
fn revocation_fences_streams_tiles_and_folder_scope_and_tiles_only_gets_marked_pixels() {
    let Some(w) = World::new("fences") else {
        return;
    };
    let folder = w.folder(w.root, "مجلد مشترك");
    let file = w.file(folder, "أ.docx");
    let sub = w.folder(folder, "فرعي");
    let nested = w.file(sub, "ب.docx");
    let closed = w.folder(folder, "مقيّد");
    let hidden = w.file(closed, "ج.docx");
    let outside = w.file(w.root, "خارج.docx");
    let older = w.add_version(file);
    let current = w.add_version(file);
    w.try_app(|tx| {
        w.perms
            .set_boundary(tx, &w.owner, w.op(), closed, AccessBoundary::Restricted)
    })
    .expect("restrict");

    // A tiles-only folder link.
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.tiles_only = true;
    let (link_id, token) = w.link(folder, &request);
    let (location, session) = w.open(&token);
    let cookie = session.cookie();

    // Listings show only what the link covers. Restricted children leave no trace.
    let list = |folder_id| {
        w.app(|tx| {
            w.gateway
                .list_children(tx, location, cookie, folder_id, None, 100)
        })
    };
    let mut seen: Vec<ItemId> = list(folder)
        .expect("listing")
        .into_iter()
        .map(|child| child.item_id)
        .collect();
    seen.sort_by_key(|id| id.0);
    let mut expected = vec![file, sub];
    expected.sort_by_key(|id| id.0);
    assert_eq!(seen, expected);
    assert_eq!(list(sub).expect("nested listing").len(), 1);
    assert_eq!(list(closed).err(), Some(Denied::Hidden));
    assert_eq!(list(w.root).err(), Some(Denied::Hidden));

    // Scope: descendants on the live path, nothing behind a restriction, no siblings.
    for covered in [folder, file, sub, nested] {
        assert!(check(&w, location, cookie, covered, ShareAction::Tile).is_ok());
    }
    for uncovered in [closed, hidden, outside, w.root] {
        assert_eq!(
            check(&w, location, cookie, uncovered, ShareAction::Tile).err(),
            Some(Denied::Hidden)
        );
    }

    // Tiles-only: every full-fidelity route is refused.
    for action in [
        ShareAction::View,
        ShareAction::Source,
        ShareAction::TextLayer,
        ShareAction::Thumbnail,
        ShareAction::Range,
        ShareAction::Download,
        ShareAction::OfflineSync,
        ShareAction::Print,
        ShareAction::Copy,
        ShareAction::Export,
        ShareAction::Comment,
        ShareAction::Edit,
        ShareAction::Socket,
        ShareAction::History,
    ] {
        assert_eq!(
            check(&w, location, cookie, file, action).err(),
            Some(Denied::Forbidden)
        );
    }

    // The only pixels it gets carry its pseudonym and the time, baked in before encoding.
    let tiles = TileService::new(Arc::new(PlainSource), w.keys.clone(), w.clock.clone(), 64);
    let viewer = TileViewer {
        session_mac: w.keys.session_mac(cookie),
        link_id,
    };
    let coord = TileCoord {
        page: 0,
        level: 2,
        x: 1,
        y: 3,
    };
    let tile_permit = || check(&w, location, cookie, file, ShareAction::Tile);
    let served = tiles
        .serve(tile_permit().expect("permit"), w.sc, &viewer, coord)
        .expect("tile");
    assert_ne!(served, encode_tile(&RgbaTile::filled(CLEAN)));
    let decoded = decode_tile(&served).expect("tile container");
    let mark = tiles.mark_for(&viewer);
    assert!(carries_mark(&decoded, &mark));
    assert_eq!(read_mark(&decoded), mark);
    assert_eq!(read_mark(&decoded).rendered_at, w.now());
    // Another session of the same link carries another pseudonym.
    let (_, second) = w.open(&token);
    let other_viewer = TileViewer {
        session_mac: w.keys.session_mac(second.cookie()),
        link_id,
    };
    assert_ne!(tiles.mark_for(&other_viewer).pseudonym, mark.pseudonym);
    // A permit serves only the session, link and workspace that passed the check.
    assert_eq!(
        tile_permit().expect("permit").session().map(|bound| (
            bound.scope,
            bound.link_id,
            bound.session_mac
        )),
        Some((w.sc, link_id, viewer.session_mac))
    );
    let other_link = TileViewer {
        link_id: LinkId(w.fresh()),
        ..viewer
    };
    for (served_scope, served_to) in [
        (w.sc, &other_viewer),
        (w.sc, &other_link),
        (scope(0x7E57_0002, 0x0000_0202), &viewer),
    ] {
        assert_eq!(
            tiles
                .serve(
                    tile_permit().expect("permit"),
                    served_scope,
                    served_to,
                    coord
                )
                .err(),
            Some(Denied::Hidden)
        );
    }
    // A permit for anything else serves no tile, and an invalid address is hidden.
    assert_eq!(
        tiles
            .serve(
                check(&w, location, cookie, file, ShareAction::List).expect("list permit"),
                w.sc,
                &viewer,
                coord
            )
            .err(),
        Some(Denied::Forbidden)
    );
    assert_eq!(
        tiles
            .serve(
                tile_permit().expect("permit"),
                w.sc,
                &viewer,
                TileCoord { x: 4, ..coord }
            )
            .err(),
        Some(Denied::Hidden)
    );
    // A warm hit still needs a fresh permit.
    assert_eq!(tiles.cached(), 1);
    assert_eq!(
        tiles
            .serve(tile_permit().expect("permit"), w.sc, &viewer, coord)
            .expect("warm tile"),
        served
    );
    assert_eq!(tiles.cached(), 1);

    // The version is the item's current one, read by the gateway check. A visitor who
    // names an older version of the same item, or any other version, gets nothing.
    assert_eq!(tile_permit().expect("permit").version(), Some(current));
    for stale in [older, VersionId(Uuid::from_u128(0x7E))] {
        assert_eq!(
            tiles
                .serve_version(tile_permit().expect("permit"), w.sc, &viewer, stale, coord)
                .err(),
            Some(Denied::Hidden)
        );
    }
    assert_eq!(
        tiles
            .serve_version(
                tile_permit().expect("permit"),
                w.sc,
                &viewer,
                current,
                coord
            )
            .expect("current version"),
        served
    );
    assert_eq!(tiles.cached(), 1);
    // An item without content has a permit and no tiles.
    let empty = check(&w, location, cookie, nested, ShareAction::Tile).expect("permit");
    assert_eq!(empty.version(), None);
    assert_eq!(
        tiles.serve(empty, w.sc, &viewer, coord).err(),
        Some(Denied::Hidden)
    );

    // Moving an item out of the linked folder takes it out of the link at once.
    w.try_app(|tx| {
        w.tree.move_item(
            tx,
            MoveItem {
                actor_id: w.owner.actor_id,
                op_id: OperationId(w.fresh()),
                item_id: nested,
                destination_id: w.root,
                expected_revision: revision_of(&w, nested),
            },
        )
    })
    .expect("move out");
    assert_eq!(
        check(&w, location, cookie, nested, ShareAction::Tile).err(),
        Some(Denied::Hidden)
    );
    assert!(list(sub).expect("listing").is_empty());
    // Restricting a covered child hides it from the link too.
    w.try_app(|tx| {
        w.perms
            .set_boundary(tx, &w.owner, w.op(), sub, AccessBoundary::Restricted)
    })
    .expect("restrict sub");
    assert_eq!(
        check(&w, location, cookie, sub, ShareAction::Tile).err(),
        Some(Denied::Hidden)
    );
    assert_eq!(list(folder).expect("listing").len(), 1);

    // A policy change raises the generation: the session, its warm tile and the secret's
    // old sessions are all fenced, and the visitor must gate again.
    let patched = w
        .try_app(|tx| {
            w.links.patch(
                tx,
                &w.owner,
                w.op(),
                folder,
                link_id,
                &PatchLinkRequest {
                    expires_at: Some(w.now().plus(3600)),
                    ..PatchLinkRequest::default()
                },
            )
        })
        .expect("patch");
    assert_eq!((patched.generation, patched.url.is_some()), (2, false));
    assert_eq!(tile_permit().err(), Some(Denied::Hidden));
    assert_eq!(
        check(&w, location, second.cookie(), file, ShareAction::Tile).err(),
        Some(Denied::Hidden)
    );
    tiles.purge_link(link_id);
    assert_eq!(tiles.cached(), 0);
    let (_, regated) = w.open(&token);
    assert!(check(&w, location, regated.cookie(), file, ShareAction::Tile).is_ok());

    // Rotating the secret kills the old URL.
    let rotated = w
        .try_app(|tx| {
            w.links.patch(
                tx,
                &w.owner,
                w.op(),
                folder,
                link_id,
                &PatchLinkRequest {
                    rotate_secret: true,
                    ..PatchLinkRequest::default()
                },
            )
        })
        .expect("rotate");
    assert_eq!(rotated.generation, 3);
    assert_eq!(w.locate_link(&token), None);
    assert_eq!(
        check(&w, location, regated.cookie(), file, ShareAction::Tile).err(),
        Some(Denied::Hidden)
    );
    let new_token = share_db::token_of(&rotated.url.expect("new url"));
    let (location, rotated_session) = w.open(&new_token);
    assert!(check(
        &w,
        location,
        rotated_session.cookie(),
        file,
        ShareAction::Tile
    )
    .is_ok());

    // Trashing the linked folder closes the link without touching the link row.
    w.try_app(|tx| {
        w.tree.trash(
            tx,
            Trash {
                actor_id: w.owner.actor_id,
                op_id: OperationId(w.fresh()),
                item_id: folder,
            },
        )
    })
    .expect("trash");
    assert_eq!(
        check(
            &w,
            location,
            rotated_session.cookie(),
            file,
            ShareAction::Tile
        )
        .err(),
        Some(Denied::Hidden)
    );
    let late_browser = share_db::browser_nonce();
    assert_eq!(
        refused(w.redeem(
            location,
            &Redemption {
                gate: w.gate(&new_token, &late_browser),
                otp: None,
            },
        )),
        Some(GateErrorCode::NotFound)
    );

    // A range transfer and a socket, revoked mid-stream: no next chunk and no next frame.
    let (stream_link, stream_token) = w.link(
        outside,
        &w.link_request(LinkAudience::Anyone, ShareRole::Viewer),
    );
    let (stream_location, stream_session) = w.open(&stream_token);
    let stream_cookie = stream_session.cookie();
    let fresh_check = |client: &mut Client,
                       verified: &maktab_server::drive::pg::VerifiedLogin,
                       action: ShareAction,
                       channel: ShareChannel|
     -> Result<Permit, Denied> {
        let mut tx =
            PgDriveTx::begin(client, verified, w.sc, true).map_err(|_| Denied::Unavailable)?;
        let permit = w.gateway.check(
            &mut tx.scoped(),
            stream_location,
            stream_cookie,
            outside,
            action,
            channel,
        )?;
        tx.commit().map_err(|_| Denied::Unavailable)?;
        Ok(permit)
    };
    let (mut range_client, range_login) = w.db.connect_app();
    let (mut socket_client, socket_login) = w.db.connect_app();
    let (mut cut_client, cut_login) = w.db.connect_app();
    let cut_pid: i32 = cut_client
        .query_one("SELECT pg_catalog.pg_backend_pid()", &[])
        .expect("backend pid")
        .get(0);
    let mut range = GatedRelease::new(|| {
        fresh_check(
            &mut range_client,
            &range_login,
            ShareAction::Range,
            ShareChannel::Range,
        )
    });
    let mut socket = GatedRelease::new(|| {
        fresh_check(
            &mut socket_client,
            &socket_login,
            ShareAction::Socket,
            ShareChannel::Socket,
        )
    });
    let mut partitioned = GatedRelease::new(|| {
        fresh_check(
            &mut cut_client,
            &cut_login,
            ShareAction::Range,
            ShareChannel::Range,
        )
    });
    assert_eq!(range.release(b"chunk-1"), Ok(b"chunk-1".as_slice()));
    assert_eq!(range.release(b"chunk-2"), Ok(b"chunk-2".as_slice()));
    assert_eq!(socket.release(b"frame-1"), Ok(b"frame-1".as_slice()));
    assert_eq!(partitioned.release(b"chunk-1"), Ok(b"chunk-1".as_slice()));

    // A gateway cut off from the primary releases nothing more, revoked or not.
    // Terminate from a second session of the same login role so non-superuser owners
    // do not need `pg_signal_backend`.
    let (mut terminator, _) = w.db.connect_app();
    terminator
        .execute("SELECT pg_catalog.pg_terminate_backend($1)", &[&cut_pid])
        .expect("cut the gateway connection");
    for _ in 0..500 {
        let alive: i64 = terminator
            .query_one(
                "SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE pid = $1",
                &[&cut_pid],
            )
            .expect("activity")
            .get(0);
        if alive == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(partitioned.release(b"chunk-2"), Err(Denied::Unavailable));
    assert_eq!(partitioned.release(b"chunk-3"), Err(Denied::Hidden));
    assert_eq!(partitioned.released(), 1);

    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), outside, stream_link))
        .expect("revoke");
    assert_eq!(range.release(b"chunk-3"), Err(Denied::Hidden));
    assert_eq!(socket.release(b"frame-2"), Err(Denied::Hidden));
    assert_eq!(range.release(b"chunk-4"), Err(Denied::Hidden));
    assert_eq!((range.released(), socket.released()), (2, 1));

    // Revoked for good: no session, no code, no second revocation, no restoring.
    let late_browser = share_db::browser_nonce();
    assert_eq!(
        refused(w.redeem(
            stream_location,
            &Redemption {
                gate: w.gate(&stream_token, &late_browser),
                otp: None,
            },
        )),
        Some(GateErrorCode::NotFound)
    );
    assert_eq!(
        code_of(w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), outside, stream_link))),
        Some(DriveErrorCode::NotFound)
    );
    assert_eq!(
        code_of(w.try_app(|tx| {
            w.links.patch(
                tx,
                &w.owner,
                w.op(),
                outside,
                stream_link,
                &PatchLinkRequest::default(),
            )
        })),
        Some(DriveErrorCode::NotFound)
    );
    let mut superuser = w.db.connect_superuser();
    let (revoked, generation, open_sessions): (bool, i64, i64) = {
        let row = superuser
            .query_one(
                "SELECT revoked_at IS NOT NULL, generation, \
                        (SELECT count(*) FROM link_sessions s \
                          WHERE s.link_id = l.link_id AND s.revoked_at IS NULL) \
                   FROM share_links l WHERE link_id = $1",
                &[&stream_link.0],
            )
            .expect("link row");
        (row.get(0), row.get(1), row.get(2))
    };
    assert_eq!((revoked, generation, open_sessions), (true, 2, 0));
    let disconnects: i64 = superuser
        .query_one(
            "SELECT count(*) FROM outbox WHERE topic = 'share.link.disconnect'",
            &[],
        )
        .expect("outbox")
        .get(0);
    assert_eq!(disconnects, 3);
}

/// Count the rows of `table` visible to the application role bound to `sc`.
fn visible_rows(client: &mut Client, sc: DriveScope, table: &str) -> i64 {
    let mut tx = client.transaction().expect("transaction");
    tx.batch_execute("SET LOCAL ROLE maktab_drive_app")
        .expect("set role");
    tx.query_one(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                pg_catalog.set_config('maktab.workspace_id', $2, true), \
                pg_catalog.set_config('maktab.region', $3, true)",
        &[
            &sc.tenant_id.0.to_string(),
            &sc.workspace_id.0.to_string(),
            &sc.region.as_str(),
        ],
    )
    .expect("bind scope");
    tx.query_one(&format!("SELECT count(*) FROM {table}"), &[])
        .expect("count")
        .get(0)
}

/// Run `sql` as the application role bound to `sc` and return the SQLSTATE it fails with.
fn app_refuses(client: &mut Client, sc: DriveScope, sql: &str) -> Option<SqlState> {
    let mut tx = client.transaction().expect("transaction");
    tx.batch_execute("SET LOCAL ROLE maktab_drive_app")
        .expect("set role");
    tx.query_one(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                pg_catalog.set_config('maktab.workspace_id', $2, true), \
                pg_catalog.set_config('maktab.region', $3, true)",
        &[
            &sc.tenant_id.0.to_string(),
            &sc.workspace_id.0.to_string(),
            &sc.region.as_str(),
        ],
    )
    .expect("bind scope");
    tx.batch_execute(sql)
        .err()
        .and_then(|err| err.code().cloned())
}

/// Run `sql` as the locator role with `digest_hex` bound.
fn as_locator(
    client: &mut Client,
    digest_hex: Option<&str>,
    sql: &str,
) -> Result<i64, Option<SqlState>> {
    let mut tx = client.transaction().expect("transaction");
    tx.batch_execute("SET LOCAL ROLE maktab_drive_locator")
        .expect("set role");
    if let Some(digest_hex) = digest_hex {
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.lookup_hex', $1, true)",
            &[&digest_hex],
        )
        .expect("bind digest");
    }
    tx.query_one(sql, &[])
        .map(|row| row.get(0))
        .map_err(|err| err.code().cloned())
}

const SHARE_TABLES: [&str; 12] = [
    "workspace_members",
    "workspace_groups",
    "group_members",
    "acl_entries",
    "invites",
    "share_links",
    "link_challenges",
    "link_sessions",
    "share_receipts",
    "ownership_transfers",
    "link_failures",
    "link_pressure",
];

#[test]
fn rows_are_isolated_secrets_are_stored_as_digests_and_the_locator_sees_one_row() {
    let Some(w) = World::new("isolation") else {
        return;
    };
    // Workspace one holds a row in every sharing table.
    let file = w.file(w.root, "معزول.docx");
    let member = w.add_member(0xB0B);
    w.add_group(0x6000, &[&member]);
    w.grant(
        file,
        AclSubject::User(member.actor_id),
        ShareRole::Viewer,
        false,
    );
    let invited = invite(
        &w,
        &w.owner,
        file,
        "canary-mailbox@example.com",
        ShareRole::Viewer,
        3600,
    );
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("canary-passcode"));
    request.otp_required = true;
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let passcode = SecretString::new("canary-passcode");
    let mailbox = SecretString::new("canary-visitor@example.com");
    let browser = share_db::browser_nonce();
    let other_browser = share_db::browser_nonce();
    let gate = GateRequest {
        passcode: Some(&passcode),
        ..w.gate(&token, &browser)
    };
    // One counted failure and one pending transfer, so the hardening tables hold rows too.
    let wrong_passcode = SecretString::new("not-the-passcode");
    assert_eq!(
        w.challenge(
            location,
            GateRequest {
                passcode: Some(&wrong_passcode),
                ..w.gate(&token, &browser)
            },
            Some(&mailbox),
        )
        .err(),
        Some(GateErrorCode::PasscodeRequired)
    );
    w.try_app(|tx| {
        w.perms
            .offer_transfer(tx, &w.owner, w.op(), file, member.actor_id)
    })
    .expect("pending transfer");
    let (challenge, code, _) = w.challenge(location, gate, Some(&mailbox)).expect("code");
    let (_, unused_code, _) = w
        .challenge(
            location,
            GateRequest {
                passcode: Some(&passcode),
                ..w.gate(&token, &other_browser)
            },
            Some(&mailbox),
        )
        .expect("second code");
    let session = w
        .redeem(
            location,
            &Redemption {
                gate,
                otp: Some((challenge, &code)),
            },
        )
        .granted()
        .expect("session");

    // A second workspace in another tenant, with the same root and owner IDs.
    let elsewhere = scope(0x7E57_0002, 0x0000_0202);
    w.bootstrap(elsewhere, w.root, w.owner);
    let nowhere = scope(0x7E57_0003, 0x0000_0303);

    let mut app = w.db.connect_app_raw();
    for table in SHARE_TABLES {
        assert!(visible_rows(&mut app, w.sc, table) >= 1, "{table}");
        let foreign = visible_rows(&mut app, elsewhere, table);
        let expected = i64::from(table == "workspace_members");
        assert_eq!(foreign, expected, "{table}");
        assert_eq!(visible_rows(&mut app, nowhere, table), 0, "{table}");
    }
    // The other workspace cannot use this workspace's routing, grants or sessions.
    assert_eq!(
        refused(
            w.app_in(elsewhere, |tx| {
                w.gateway.redeem(
                    tx,
                    location,
                    &Redemption {
                        gate,
                        otp: Some((challenge, &code)),
                    },
                )
            })
            .expect("redeem")
        ),
        Some(GateErrorCode::NotFound)
    );
    assert_eq!(
        w.app_in(elsewhere, |tx| {
            w.gateway.check(
                tx,
                location,
                session.cookie(),
                file,
                ShareAction::View,
                ShareChannel::Api,
            )
        })
        .err(),
        Some(Denied::Hidden)
    );
    let misrouted = LinkLocation {
        scope: elsewhere,
        ..location
    };
    assert_eq!(
        w.app_in(elsewhere, |tx| {
            w.gateway.check(
                tx,
                misrouted,
                session.cookie(),
                file,
                ShareAction::View,
                ShareChannel::Api,
            )
        })
        .err(),
        Some(Denied::Hidden)
    );
    assert_eq!(
        code_of(w.app_in(elsewhere, |tx| {
            w.invites.accept(
                tx,
                w.op(),
                invited.location,
                &identity(&actor(0x9E57), "canary-mailbox@example.com"),
                &invited.token,
            )
        })),
        Some(DriveErrorCode::NotFound)
    );
    assert_eq!(
        code_of(w.app_in(elsewhere, |tx| w.perms.get(tx, &member, file))),
        Some(DriveErrorCode::NotFound)
    );

    // What the application role may not do, even inside its own workspace.
    let denied = Some(SqlState::INSUFFICIENT_PRIVILEGE);
    let raised = Some(SqlState::RAISE_EXCEPTION);
    let insert_member = format!(
        "INSERT INTO workspace_members (tenant_id, workspace_id, principal_id, kind) \
         VALUES ('{}', '{}', '{}', 'member')",
        w.sc.tenant_id.0,
        w.sc.workspace_id.0,
        Uuid::from_u128(0xBAD)
    );
    assert_eq!(app_refuses(&mut app, w.sc, &insert_member), denied);
    for sql in [
        "UPDATE workspace_members SET kind = 'member'",
        "DELETE FROM workspace_members",
        "INSERT INTO workspace_groups SELECT tenant_id, workspace_id, group_id FROM workspace_groups",
        "DELETE FROM group_members",
        "DELETE FROM share_links",
        "DELETE FROM invites",
        "DELETE FROM link_sessions",
        "DELETE FROM link_challenges",
        "UPDATE share_links SET item_id = item_id",
        "UPDATE invites SET email_mac = email_mac",
        "UPDATE link_sessions SET generation = generation + 1",
        "UPDATE link_challenges SET code_mac = code_mac",
        "UPDATE share_receipts SET result = result",
        "DELETE FROM share_receipts",
        "UPDATE ownership_transfers SET successor = successor",
        "UPDATE ownership_transfers SET from_owner = from_owner",
        "UPDATE ownership_transfers SET item_id = item_id",
        "UPDATE ownership_transfers SET expires_at = expires_at + interval '1 day'",
        "SELECT 1 FROM ownership_transfers FOR UPDATE",
        "DELETE FROM link_failures",
        "UPDATE link_failures SET link_id = link_id",
        "UPDATE link_failures SET source_mac = source_mac",
        "DELETE FROM link_pressure",
        "UPDATE link_pressure SET link_id = link_id",
    ] {
        assert_eq!(app_refuses(&mut app, w.sc, sql), denied, "{sql}");
    }
    for sql in [
        // A policy change that does not raise the generation.
        "UPDATE share_links SET otp_required = NOT otp_required",
        "UPDATE share_links SET generation = generation - 1 + 1, tiles_only = NOT tiles_only",
    ] {
        assert_eq!(app_refuses(&mut app, w.sc, sql), raised, "{sql}");
    }
    assert_eq!(
        app_refuses(
            &mut app,
            w.sc,
            "UPDATE share_links SET generation = generation + 1"
        ),
        None
    );
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link_id))
        .expect("revoke");
    assert_eq!(
        app_refuses(
            &mut app,
            w.sc,
            "UPDATE share_links SET revoked_at = NULL, generation = generation + 1"
        ),
        raised
    );
    // The identity-projection role reads no links, invites, challenges or sessions.
    let (mut admin_role, _) = w.db.connect_admin_role();
    for table in ["share_links", "invites", "link_challenges", "link_sessions"] {
        let mut tx = admin_role.transaction().expect("transaction");
        tx.batch_execute("SET LOCAL ROLE maktab_drive_admin")
            .expect("set role");
        let code = tx
            .batch_execute(&format!("SELECT 1 FROM {table}"))
            .err()
            .and_then(|err| err.code().cloned());
        assert_eq!(code, denied, "{table}");
    }

    // Secrets at rest: digests and boxes only.
    let mut superuser = w.db.connect_superuser();
    let dump = |client: &mut Client, table: &str| -> String {
        client
            .query_one(
                &format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM {table} t"),
                &[],
            )
            .expect("dump")
            .get(0)
    };
    let stored: String = SHARE_TABLES
        .iter()
        .chain(["outbox"].iter())
        .map(|table| dump(&mut superuser, table))
        .collect::<Vec<_>>()
        .join(" ");
    let cookie = session.cookie();
    let token_text = token.to_base64url();
    let invite_text = invited.token.to_base64url();
    let cookie_text = cookie.to_base64url();
    let secrets: [&[u8]; 9] = [
        token.expose(),
        token_text.expose().as_bytes(),
        invited.token.expose(),
        invite_text.expose().as_bytes(),
        cookie.expose(),
        cookie_text.expose().as_bytes(),
        b"canary-passcode",
        b"canary-mailbox@example.com",
        b"canary-visitor@example.com",
    ];
    for secret in secrets {
        let as_text = String::from_utf8_lossy(secret);
        assert!(!stored.contains(as_text.as_ref()));
        assert!(!stored.contains(&hex(secret)));
    }
    for one_time in [&code, &unused_code] {
        assert!(!stored.contains(&hex(one_time.expose().as_bytes())));
    }
    let phc: String = superuser
        .query_one(
            "SELECT passcode_phc FROM share_links WHERE link_id = $1",
            &[&link_id.0],
        )
        .expect("phc")
        .get(0);
    assert!(phc.starts_with("$argon2id$v=19$m="));

    // Every sharing table forces row-level security.
    let forced: i64 = superuser
        .query_one(
            "SELECT count(*) FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
              WHERE n.nspname = 'public' AND c.relname::text = ANY($1) \
                AND c.relrowsecurity AND c.relforcerowsecurity",
            &[&SHARE_TABLES.to_vec()],
        )
        .expect("rls flags")
        .get(0);
    assert_eq!(forced, 12);
    // The link trigger resolves names with `pg_temp` last.
    let trigger_path: String = superuser
        .query_one(
            "SELECT pg_catalog.array_to_string(proconfig, ';') FROM pg_catalog.pg_proc \
              WHERE proname = 'guard_share_link'",
            &[],
        )
        .expect("trigger settings")
        .get(0);
    assert_eq!(trigger_path, "search_path=pg_catalog, public, pg_temp");

    // The locator role: unprivileged, owns nothing, reachable only by SET ROLE.
    // Since PostgreSQL 16 a non-superuser that creates a role gets an ADMIN-only grant on it,
    // which neither inherits nor allows SET ROLE. Only that grant is let through.
    let posture = superuser
        .query_one(
            "SELECT r.rolcanlogin OR r.rolsuper OR r.rolbypassrls OR r.rolcreaterole \
                    OR r.rolcreatedb OR r.rolreplication, \
                    (SELECT count(*) FROM pg_catalog.pg_auth_members m WHERE m.member = r.oid), \
                    (SELECT count(*) FROM pg_catalog.pg_auth_members m \
                      JOIN pg_catalog.pg_roles mr ON mr.oid = m.member \
                      WHERE m.roleid = r.oid AND (m.inherit_option OR NOT m.set_option) \
                        AND NOT (m.admin_option AND NOT m.inherit_option AND NOT m.set_option \
                                 AND mr.rolcreaterole)), \
                    (SELECT count(*) FROM pg_catalog.pg_shdepend d \
                      WHERE d.refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass \
                        AND d.refobjid = r.oid AND d.deptype = 'o') \
               FROM pg_catalog.pg_roles r WHERE r.rolname = 'maktab_drive_locator'",
            &[],
        )
        .expect("locator posture");
    let (privileged, parents, loose_members, owned): (bool, i64, i64, i64) = (
        posture.get(0),
        posture.get(1),
        posture.get(2),
        posture.get(3),
    );
    assert_eq!(
        (privileged, parents, loose_members, owned),
        (false, 0, 0, 0)
    );
    // A login is verified for exactly its one role.
    let mut locator = w.db.connect_locator_raw();
    assert_eq!(
        code_of(verify_locator_login(&mut app)),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(
        code_of(verify_runtime_login_role(&mut locator, DriveDbRole::App)),
        Some(DriveErrorCode::Forbidden)
    );
    assert!(verify_locator_login(&mut locator).is_ok());
    assert!(locator.batch_execute("SET ROLE maktab_drive_app").is_err());
    assert!(app.batch_execute("SET ROLE maktab_drive_locator").is_err());

    // Without a digest the locator sees nothing; with one, the routing of that one row.
    let link_digest = hex(w.keys.link_token_mac(&token).as_bytes());
    let invite_digest = hex(w.keys.invite_token_mac(&invited.token).as_bytes());
    let session_digest = hex(w.keys.session_mac(cookie).as_bytes());
    for table in ["share_links", "invites", "link_sessions"] {
        let count = format!("SELECT count(*) FROM {table}");
        assert_eq!(as_locator(&mut locator, None, &count), Ok(0));
        assert_eq!(as_locator(&mut locator, Some(""), &count), Ok(0));
        assert_eq!(
            as_locator(&mut locator, Some(&hex(&[0xAB; 32])), &count),
            Ok(0)
        );
    }
    for (digest, own, others) in [
        (&link_digest, "share_links", ["invites", "link_sessions"]),
        (&invite_digest, "invites", ["share_links", "link_sessions"]),
        (&session_digest, "link_sessions", ["share_links", "invites"]),
    ] {
        let count = |table: &str| format!("SELECT count(*) FROM {table}");
        assert_eq!(as_locator(&mut locator, Some(digest), &count(own)), Ok(1));
        for other in others {
            assert_eq!(as_locator(&mut locator, Some(digest), &count(other)), Ok(0));
        }
    }
    for sql in [
        "SELECT count(passcode_phc) FROM share_links",
        "SELECT count(item_id) FROM share_links",
        "SELECT count(generation) FROM share_links",
        "SELECT count(email_mac) FROM invites",
        "SELECT count(item_id) FROM invites",
        "SELECT count(actor_id) FROM link_sessions",
        "SELECT count(*) FROM link_challenges",
        "SELECT count(*) FROM acl_entries",
        "SELECT count(*) FROM workspace_members",
        "SELECT count(*) FROM drive_items",
        "SELECT count(*) FROM workspaces",
        "SELECT count(*) FROM outbox",
        "WITH gone AS (DELETE FROM link_sessions RETURNING 1) SELECT count(*) FROM gone",
        "WITH bumped AS (UPDATE share_links SET generation = generation + 1 RETURNING 1) \
         SELECT count(*) FROM bumped",
    ] {
        assert_eq!(
            as_locator(&mut locator, Some(&link_digest), sql),
            Err(denied.clone()),
            "{sql}"
        );
    }
}

#[test]
fn a_link_never_reaches_private_vault_content() {
    let Some(w) = World::new("vault") else {
        return;
    };
    // The workspace root is the one ordinary folder that may hold a Vault folder.
    let vault = w.vault_folder(w.root, "الخزنة");
    let secret = w.vault_file(vault, "سري.docx");
    let inner = w.vault_folder(vault, "داخل الخزنة");
    let plain = w.file(w.root, "عادي.docx");
    let ordinary = w.folder(w.root, "مجلد عادي");

    let (_, token) = w.link(
        w.root,
        &w.link_request(LinkAudience::Anyone, ShareRole::Viewer),
    );
    let (location, session) = w.open(&token);
    let cookie = session.cookie();
    let list = |folder_id| {
        w.app(|tx| {
            w.gateway
                .list_children(tx, location, cookie, folder_id, None, 100)
        })
    };

    // The listing of the linked folder leaves the Vault out, without a trace.
    let mut seen: Vec<ItemId> = list(w.root)
        .expect("listing")
        .into_iter()
        .map(|child| child.item_id)
        .collect();
    seen.sort_by_key(|id| id.0);
    let mut expected = vec![plain, ordinary];
    expected.sort_by_key(|id| id.0);
    assert_eq!(seen, expected);
    // Fetching or listing anything in the Vault fails like an absent item.
    for hidden in [vault, secret, inner] {
        for action in [ShareAction::View, ShareAction::List, ShareAction::Tile] {
            assert_eq!(
                check(&w, location, cookie, hidden, action).err(),
                Some(Denied::Hidden)
            );
        }
    }
    assert_eq!(list(vault).err(), Some(Denied::Hidden));
    assert_eq!(list(inner).err(), Some(Denied::Hidden));
    assert!(check(&w, location, cookie, plain, ShareAction::View).is_ok());

    // A Vault item cannot be linked itself.
    for item in [vault, secret] {
        assert_eq!(
            code_of(w.try_app(|tx| {
                w.links.create(
                    tx,
                    &w.owner,
                    w.op(),
                    item,
                    LinkId(w.fresh()),
                    &w.link_request(LinkAudience::Workspace, ShareRole::Viewer),
                )
            })),
            Some(DriveErrorCode::VaultBoundaryViolation)
        );
    }

    // A Vault item cannot be created under an ordinary folder that is not the root:
    // refused by the tree service, and by the table itself for a direct INSERT.
    assert_eq!(
        code_of(w.try_create(&w.owner, ordinary, ItemKind::Folder, "خزنة", true)),
        Some(DriveErrorCode::VaultBoundaryViolation)
    );
    let mut superuser = w.db.connect_superuser();
    let mut raw_insert = |parent: ItemId| -> Option<String> {
        superuser
            .execute(
                "INSERT INTO drive_items \
                    (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, \
                     encryption_mode) \
                 VALUES ($1, $2, $3, $4, 'folder', 'vault', $5, 'vault')",
                &[
                    &w.sc.tenant_id.0,
                    &w.sc.workspace_id.0,
                    &w.fresh(),
                    &parent.0,
                    &w.owner.actor_id.0,
                ],
            )
            .err()
            .map(|err| {
                err.as_db_error()
                    .map(|db| db.message().to_owned())
                    .unwrap_or_default()
            })
    };
    assert_eq!(
        raw_insert(ordinary).as_deref(),
        Some("vault boundary violation")
    );
    // Under a Vault parent the same INSERT gets past the Vault rule. (It still lacks its
    // closure rows, which the tree service writes, so the table refuses it for that.)
    assert_ne!(
        raw_insert(vault).as_deref(),
        Some("vault boundary violation")
    );
}

#[test]
fn a_retried_mutation_replays_its_receipt_and_never_repeats_its_effect() {
    let Some(w) = World::new("receipts") else {
        return;
    };
    let file = w.file(w.root, "مكرر.docx");
    let member = w.add_member(0xB0B);

    // A retried link create returns the same link and makes no second secret.
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("retry-passcode"));
    let link_id = LinkId(w.fresh());
    let op_id = w.op();
    let create = |request: &CreateLinkRequest| {
        w.try_app(|tx| w.links.create(tx, &w.owner, op_id, file, link_id, request))
    };
    let stored = || -> (i64, Vec<u8>, String, i64) {
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT (SELECT count(*) FROM share_links), token_mac, passcode_phc, \
                            generation \
                       FROM share_links WHERE link_id = $1",
                    &[&link_id.0],
                )
                .expect("link row");
        (row.get(0), row.get(1), row.get(2), row.get(3))
    };
    let first = create(&request).expect("create link");
    let url = first.url.clone().expect("the URL is returned once");
    let before = stored();
    assert_eq!(before.0, 1);
    let again = create(&request).expect("retried create");
    assert_eq!(
        (again.link_id, again.generation, again.epoch),
        (first.link_id, first.generation, first.epoch)
    );
    // The secret is stored sealed, so a replay returns the same URL.
    assert_eq!(again.url.as_deref(), Some(url.as_str()));
    assert_eq!(stored(), before);
    let token = share_db::token_of(&url);
    assert_eq!(
        w.locate_link(&token).map(|location| location.link_id),
        Some(link_id)
    );
    // The same key with other input is refused, and nothing changes.
    let mut other = request.clone();
    other.otp_required = true;
    assert_eq!(
        code_of(create(&other)),
        Some(DriveErrorCode::IdempotencyConflict)
    );
    let mut other = request.clone();
    other.passcode = Some(String::from("another-passcode"));
    assert_eq!(
        code_of(create(&other)),
        Some(DriveErrorCode::IdempotencyConflict)
    );
    assert_eq!(stored(), before);

    // The same holds for a grant: one epoch, one row, one audit record.
    let subject = AclSubject::User(member.actor_id);
    let grant_op = w.op();
    let put = |role: ShareRole| {
        w.try_app(|tx| {
            w.perms.put(
                tx,
                &w.owner,
                grant_op,
                file,
                subject,
                PutPermissionRequest {
                    role,
                    signer: false,
                },
            )
        })
    };
    let granted = put(ShareRole::Viewer).expect("grant").epoch;
    assert_eq!(
        put(ShareRole::Viewer).expect("retried grant").epoch,
        granted
    );
    assert_eq!(w.permissions(&w.owner, file).expect("epoch").epoch, granted);
    assert_eq!(
        code_of(put(ShareRole::Editor)),
        Some(DriveErrorCode::IdempotencyConflict)
    );
    // A key belongs to one operation.
    assert_eq!(
        code_of(w.try_app(|tx| w.perms.delete(tx, &w.owner, grant_op, file, subject))),
        Some(DriveErrorCode::IdempotencyConflict)
    );
    assert_eq!(w.role_of(&member, file), Some(ShareRole::Viewer));
    let puts = w
        .audit_events()
        .into_iter()
        .filter(|record| record.event == ShareAuditEvent::GrantPut)
        .count();
    assert_eq!(puts, 1);

    // A retried acceptance returns the stored grant instead of "already used".
    let invited = invite(
        &w,
        &w.owner,
        file,
        "retry@example.com",
        ShareRole::Commenter,
        3600,
    );
    let newcomer = actor(0x9E57);
    let accept_op = w.op();
    let accept_again = || {
        w.try_app(|tx| {
            w.invites.accept(
                tx,
                accept_op,
                invited.location,
                &identity(&newcomer, "retry@example.com"),
                &invited.token,
            )
        })
    };
    let accepted = accept_again().expect("accept");
    let replayed = accept_again().expect("retried accept");
    assert_eq!(
        (replayed.item_id, replayed.role, replayed.epoch),
        (accepted.item_id, ShareRole::Commenter, accepted.epoch)
    );
    // Under a new key the invitation is simply used up.
    assert_eq!(
        accept(&w, &invited, &newcomer, "retry@example.com"),
        Err(DriveErrorCode::NotFound)
    );
    // A replay never reports a grant the owner has removed since.
    w.try_app(|tx| {
        w.perms.delete(
            tx,
            &w.owner,
            w.op(),
            file,
            AclSubject::User(newcomer.actor_id),
        )
    })
    .expect("remove the accepted grant");
    assert_eq!(code_of(accept_again()), Some(DriveErrorCode::NotFound));

    // A replay is authorized again first: a stored result is not a way back in.
    let co_owner = w.add_member(0xC0);
    w.grant(
        w.root,
        AclSubject::User(co_owner.actor_id),
        ShareRole::Editor,
        false,
    );
    let theirs = w.folder_by(&co_owner, w.root, "مشترك");
    let their_link = LinkId(w.fresh());
    let their_op = w.op();
    let their_request = w.link_request(LinkAudience::Workspace, ShareRole::Viewer);
    let theirs_create = || {
        w.try_app(|tx| {
            w.links
                .create(tx, &co_owner, their_op, theirs, their_link, &their_request)
        })
    };
    theirs_create().expect("co-owner link");
    assert!(theirs_create().expect("retried").url.is_some());
    w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, co_owner.actor_id));
    assert_eq!(code_of(theirs_create()), Some(DriveErrorCode::NotFound));

    // The sweeper retires receipts after seven days, and only the sweeper can. Until
    // then a replay returns the stored result and does nothing: the grant stays removed.
    w.try_app(|tx| w.perms.delete(tx, &w.owner, w.op(), file, subject))
        .expect("remove the grant");
    assert_eq!(
        put(ShareRole::Viewer).expect("replayed grant").epoch,
        granted
    );
    assert_eq!(w.role_of(&member, file), None);
    let receipts = || -> i64 {
        w.db.connect_superuser()
            .query_one("SELECT count(*) FROM share_receipts", &[])
            .expect("receipt count")
            .get(0)
    };
    let kept = receipts();
    assert!(kept > 0);
    assert_eq!(
        code_of(w.try_app(|tx| purge_share_receipts(tx, w.now()))),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(
        w.purge(|tx| purge_share_receipts(tx, w.now())).ok(),
        Some(0)
    );
    assert_eq!(receipts(), kept);
    w.clock.advance(RECEIPT_RETENTION_SECS + 1);
    let swept = w
        .purge(|tx| purge_share_receipts(tx, w.now()))
        .expect("sweep");
    assert_eq!(i64::try_from(swept).ok(), Some(kept));
    assert_eq!(receipts(), 0);
    // A key used again after the sweep is a new request: it runs again.
    assert!(put(ShareRole::Viewer).expect("grant again").epoch.0 > granted.0);
    assert_eq!(w.role_of(&member, file), Some(ShareRole::Viewer));
}

#[test]
fn sharing_changes_leave_audit_records_of_codes_and_opaque_ids() {
    let Some(w) = World::new("audit") else {
        return;
    };
    let file = w.folder(w.root, "سجل");
    let member = w.add_member(0xB0B);
    let subject = AclSubject::User(member.actor_id);

    w.grant(file, subject, ShareRole::Viewer, false);
    w.try_app(|tx| w.perms.delete(tx, &w.owner, w.op(), file, subject))
        .expect("remove grant");
    w.try_app(|tx| {
        w.perms
            .set_boundary(tx, &w.owner, w.op(), file, AccessBoundary::Restricted)
    })
    .expect("restrict");
    let (link_id, _) = w.link(
        file,
        &w.link_request(LinkAudience::Workspace, ShareRole::Viewer),
    );
    w.try_app(|tx| {
        w.links.patch(
            tx,
            &w.owner,
            w.op(),
            file,
            link_id,
            &PatchLinkRequest {
                rotate_secret: true,
                ..PatchLinkRequest::default()
            },
        )
    })
    .expect("patch");
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link_id))
        .expect("revoke");
    let invited = invite(
        &w,
        &w.owner,
        file,
        "audit-canary@example.com",
        ShareRole::Viewer,
        3600,
    );
    let newcomer = actor(0x9E57);
    assert_eq!(
        accept(&w, &invited, &newcomer, "audit-canary@example.com"),
        Ok(ShareRole::Viewer)
    );
    let cancelled = invite(
        &w,
        &w.owner,
        file,
        "audit-gone@example.com",
        ShareRole::Viewer,
        3600,
    );
    w.try_app(|tx| {
        w.invites
            .cancel(tx, &w.owner, w.op(), file, cancelled.invite_id)
    })
    .expect("cancel");
    w.try_app(|tx| {
        w.perms
            .offer_transfer(tx, &w.owner, w.op(), file, member.actor_id)
    })
    .expect("offer");
    w.try_app(|tx| w.perms.accept_transfer(tx, &member, w.op(), file))
        .expect("accept transfer");

    let records = w.audit_events();
    for event in [
        ShareAuditEvent::GrantPut,
        ShareAuditEvent::GrantDelete,
        ShareAuditEvent::BoundarySet,
        ShareAuditEvent::LinkCreate,
        ShareAuditEvent::LinkPatch,
        ShareAuditEvent::LinkRevoke,
        ShareAuditEvent::InviteAccept,
        ShareAuditEvent::InviteCancel,
        ShareAuditEvent::TransferOffer,
        ShareAuditEvent::TransferAccept,
    ] {
        let matching: Vec<_> = records
            .iter()
            .filter(|record| record.event == event)
            .collect();
        assert!(!matching.is_empty(), "{}", event.as_str());
        for record in matching {
            assert_eq!(record.item_id, Some(file), "{}", event.as_str());
            assert_eq!(record.at, w.now(), "{}", event.as_str());
        }
    }
    let of = |event: ShareAuditEvent| {
        *records
            .iter()
            .find(|record| record.event == event)
            .expect("record")
    };
    let created = of(ShareAuditEvent::LinkCreate);
    assert_eq!(
        (created.actor, created.object),
        (Some(w.owner.actor_id), Some(link_id.0))
    );
    let accepted = of(ShareAuditEvent::TransferAccept);
    assert_eq!(
        (accepted.actor, accepted.object),
        (Some(member.actor_id), Some(w.owner.actor_id.0))
    );
    assert_eq!(
        of(ShareAuditEvent::InviteAccept).actor,
        Some(newcomer.actor_id)
    );
    // The records are written sealed, in the same outbox as the change they describe.
    let stored: String =
        w.db.connect_superuser()
            .query_one(
                "SELECT coalesce(string_agg(o::text, ' '), '') FROM outbox o \
                  WHERE topic = 'drive.audit.share'",
                &[],
            )
            .expect("outbox")
            .get(0);
    for clear in ["audit-canary@example.com", "audit-gone@example.com"] {
        assert!(!stored.contains(clear));
        assert!(!stored.contains(&hex(clear.as_bytes())));
    }
    for record in &records {
        assert!(!stored.contains(&hex(record.event.as_str().as_bytes())));
    }
}

/// One passcode attempt through `gateway`.
fn try_passcode<'a>(
    w: &World,
    gateway: &ShareGateway,
    location: LinkLocation,
    gate: GateRequest<'a>,
    passcode: &'a SecretString,
) -> Gate<OpaqueSession> {
    let input = Redemption {
        gate: GateRequest {
            passcode: Some(passcode),
            ..gate
        },
        otp: None,
    };
    w.try_app(|tx| gateway.redeem(tx, location, &input))
        .expect("redeem")
}

#[test]
fn failed_attempts_back_off_per_source_in_the_shared_store_and_never_lock_out_others() {
    let Some(w) = World::new("backoff") else {
        return;
    };
    let file = w.file(w.root, "محاولات.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    request.expires_at = w.now().plus(3 * 24 * 3600);
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    // One guesser: the same browser on the same network.
    let guesser = share_db::browser_nonce();
    let attempt_on = |gateway: &ShareGateway, passcode: &SecretString| {
        try_passcode(&w, gateway, location, w.gate(&token, &guesser), passcode)
    };
    let attempt = |passcode: &SecretString| attempt_on(&w.gateway, passcode);
    // Somebody else with the same link: another browser.
    let recipient = share_db::browser_nonce();
    let recipient_opens =
        || try_passcode(&w, &w.gateway, location, w.gate(&token, &recipient), &right);
    // The guesser's counters: the busiest source of the link.
    let counters = || -> (i32, i32) {
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT failures, day_failures FROM link_failures WHERE link_id = $1 \
                      ORDER BY day_failures DESC, failures DESC LIMIT 1",
                    &[&link_id.0],
                )
                .expect("failure row");
        (row.get(0), row.get(1))
    };
    let pressure = || -> i32 {
        w.db.connect_superuser()
            .query_one(
                "SELECT day_failures FROM link_pressure WHERE link_id = $1",
                &[&link_id.0],
            )
            .expect("pressure row")
            .get(0)
    };
    let free = i32::try_from(LINK_FREE_FAILURES).expect("small");
    let cap = i32::try_from(LINK_DAILY_FAILURE_CAP).expect("small");
    let lockouts = || {
        w.audit_events()
            .into_iter()
            .filter(|record| record.event == ShareAuditEvent::PasscodeLockout)
            .count()
    };

    // Within the free allowance a refusal is counted and committed, and nothing waits.
    for _ in 1..free {
        assert_eq!(
            refused(attempt(&wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert_eq!(counters(), (free - 1, free - 1));
    // A successful redemption ends the run and gives its reservation back. The day's
    // total of failures stays.
    assert!(attempt(&right).granted().is_some());
    assert_eq!(counters(), (0, free - 1));
    for _ in 1..free {
        assert_eq!(
            refused(attempt(&wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert_eq!(lockouts(), 0);

    // The next failure starts the back-off: even the right passcode has to wait.
    assert_eq!(
        refused(attempt(&wrong)),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert_eq!(lockouts(), 1);
    let waiting = attempt(&right).refusal().expect("backed off");
    assert_eq!(
        (waiting.code, waiting.retry_after_secs),
        (GateErrorCode::RateLimited, Some(1))
    );
    // Another gateway process, with its own empty in-memory limiter, sees the same.
    let elsewhere = w.gateway_with_ceiling(LINK_DAILY_CEILING);
    assert_eq!(
        refused(attempt_on(&elsewhere, &right)),
        Some(GateErrorCode::RateLimited)
    );
    // A blocked attempt is not verified, so it is not counted either.
    assert_eq!(counters().0, free);
    // The wait belongs to the guesser. The real recipient opens the link meanwhile, and
    // so does the same browser from another network.
    assert!(recipient_opens().granted().is_some());
    let moved = GateRequest {
        network: NetworkKey([7; 32]),
        ..w.gate(&token, &guesser)
    };
    assert!(try_passcode(&w, &w.gateway, location, moved, &right)
        .granted()
        .is_some());
    assert_eq!(counters().0, free);
    // The wait doubles with each further failure.
    w.clock.advance(1);
    assert_eq!(
        refused(attempt_on(&elsewhere, &wrong)),
        Some(GateErrorCode::PasscodeRequired)
    );
    let waiting = attempt(&right).refusal().expect("backed off");
    assert_eq!(
        (waiting.code, waiting.retry_after_secs),
        (GateErrorCode::RateLimited, Some(2))
    );
    w.clock.advance(1);
    assert_eq!(
        attempt(&right).refusal().and_then(|r| r.retry_after_secs),
        Some(1)
    );
    w.clock.advance(1);
    assert!(attempt(&right).granted().is_some());
    let audit = w.audit_events();
    let lockout = audit
        .iter()
        .find(|record| record.event == ShareAuditEvent::PasscodeLockout)
        .expect("lockout record");
    assert_eq!(
        (lockout.actor, lockout.item_id, lockout.object),
        (None, Some(file), Some(link_id.0))
    );

    // The daily cap: failures spread out under the back-off still add up.
    loop {
        let (_, today) = counters();
        if today >= cap {
            break;
        }
        for _ in 0..(free - 1).min(cap - today) {
            assert_eq!(
                refused(attempt(&wrong)),
                Some(GateErrorCode::PasscodeRequired)
            );
        }
        if counters().1 < cap {
            assert!(attempt(&right).granted().is_some());
        }
    }
    assert_eq!(counters().1, cap);
    // Every failure also counted toward the link's own total, far below its ceiling.
    assert_eq!(pressure(), cap);
    let now = w.now().secs();
    let next_day = (now / 86_400 + 1) * 86_400;
    let closed = attempt(&right).refusal().expect("out for the day");
    assert_eq!(
        (closed.code, closed.retry_after_secs),
        (GateErrorCode::RateLimited, Some(next_day - now))
    );
    // The link itself is not closed: the recipient still gets in.
    assert!(recipient_opens().granted().is_some());
    w.clock.advance(next_day - now - 1);
    assert_eq!(refused(attempt(&right)), Some(GateErrorCode::RateLimited));
    w.clock.advance(1);
    assert!(attempt(&right).granted().is_some());

    // A signed-in visitor is their account: a new browser or network is no fresh start.
    let outsider = w.add_member(0x57A);
    let outsider_id = identity(&outsider, "outsider@example.com");
    for round in 0..LINK_FREE_FAILURES {
        let nonce = share_db::browser_nonce();
        let gate = GateRequest {
            visitor: Some(&outsider_id),
            network: NetworkKey([u8::try_from(round).unwrap_or(0); 32]),
            ..w.gate(&token, &nonce)
        };
        assert_eq!(
            refused(try_passcode(&w, &w.gateway, location, gate, &wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    let nonce = share_db::browser_nonce();
    let gate = GateRequest {
        visitor: Some(&outsider_id),
        network: NetworkKey([200; 32]),
        ..w.gate(&token, &nonce)
    };
    assert_eq!(
        refused(try_passcode(&w, &w.gateway, location, gate, &right)),
        Some(GateErrorCode::RateLimited)
    );
    // Their lockout record names the account, by its opaque ID.
    assert!(w.audit_events().iter().any(|record| {
        record.event == ShareAuditEvent::PasscodeLockout && record.actor == Some(outsider.actor_id)
    }));

    // Someone the owner shared the item with directly is never slowed.
    let friend = w.add_member(0xF12E);
    w.grant(
        file,
        AclSubject::User(friend.actor_id),
        ShareRole::Viewer,
        false,
    );
    let friend_id = identity(&friend, "friend@example.com");
    // Each row is (source MAC, blocked?).
    let sources = || -> Vec<(Vec<u8>, bool)> {
        w.db.connect_superuser()
            .query(
                "SELECT source_mac, blocked_until IS NOT NULL FROM link_failures \
                 WHERE link_id = $1 ORDER BY source_mac",
                &[&link_id.0],
            )
            .expect("sources")
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect()
    };
    let before = sources();
    let friend_nonce = share_db::browser_nonce();
    let friend_gate = GateRequest {
        visitor: Some(&friend_id),
        ..w.gate(&token, &friend_nonce)
    };
    for _ in 0..(LINK_FREE_FAILURES + 5) {
        assert_eq!(
            refused(try_passcode(&w, &w.gateway, location, friend_gate, &wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert!(try_passcode(&w, &w.gateway, location, friend_gate, &right)
        .granted()
        .is_some());
    // The friend gains no back-off row of their own. The one new row is the
    // per-account counter that caps their share of the link's daily ceiling,
    // and nothing ever blocks it.
    let after = sources();
    let added: Vec<_> = after.iter().filter(|row| !before.contains(row)).collect();
    assert_eq!(after.len(), before.len() + 1, "{after:?}");
    assert_eq!(added.len(), 1, "{added:?}");
    assert!(!added[0].1, "the account counter is never blocked");
    assert!(before.iter().all(|row| after.contains(row)));
}

#[test]
fn a_link_under_pressure_asks_for_a_code_alerts_its_owner_and_stays_open() {
    let Some(w) = World::new("ceiling") else {
        return;
    };
    // Keep the test inside one UTC day: the ceiling is counted per day.
    let into_day = w.now().secs() % 86_400;
    if into_day > 86_400 - 600 {
        w.clock.advance(86_400 - into_day);
    }
    let file = w.file(w.root, "ضغط.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    request.expires_at = w.now().plus(3 * 24 * 3600);
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    let mailbox = SecretString::new("visitor@example.com");
    // A gateway with a ceiling of three failed attempts a day, for the test.
    let pressed = w.gateway_with_ceiling(3);
    let ceilings = || -> Vec<_> {
        w.audit_events()
            .into_iter()
            .filter(|record| record.event == ShareAuditEvent::LinkCeiling)
            .collect()
    };

    // Three strangers guess once each. Nobody is backed off, and the link's own total
    // reaches the ceiling.
    for expected in [0_usize, 0, 1] {
        let nonce = share_db::browser_nonce();
        assert_eq!(
            refused(try_passcode(
                &w,
                &pressed,
                location,
                w.gate(&token, &nonce),
                &wrong
            )),
            Some(GateErrorCode::PasscodeRequired)
        );
        assert_eq!(ceilings().len(), expected);
        assert_eq!(
            usize::try_from(w.queued(TOPIC_LINK_ALERT)).ok(),
            Some(expected)
        );
    }
    let reached = ceilings();
    assert_eq!(
        (reached[0].actor, reached[0].item_id, reached[0].object),
        (None, Some(file), Some(link_id.0))
    );

    // The link is not closed and nobody waits. It now asks every visitor for a code.
    let visitor = share_db::browser_nonce();
    assert_eq!(
        refused(try_passcode(
            &w,
            &pressed,
            location,
            w.gate(&token, &visitor),
            &right
        )),
        Some(GateErrorCode::OtpRequired)
    );
    // At the ceiling no passcode is looked at before a one-time code was redeemed, so
    // asking for a code tells a guesser nothing: a wrong passcode gets a code mailed too.
    let guessing = GateRequest {
        passcode: Some(&wrong),
        ..w.gate(&token, &visitor)
    };
    let (challenge, code, _) = w
        .challenge_on(&pressed, location, guessing, Some(&mailbox))
        .expect("a code is mailed without a passcode check");
    let guess = Redemption {
        gate: guessing,
        otp: Some((challenge, &code)),
    };
    assert_eq!(
        refused(
            w.try_app(|tx| pressed.redeem(tx, location, &guess))
                .expect("redeem")
        ),
        Some(GateErrorCode::PasscodeRequired)
    );
    // A further failure raises no second alert.
    assert_eq!(ceilings().len(), 1);
    assert_eq!(w.queued(TOPIC_LINK_ALERT), 1);

    // With a code and the right passcode a visitor gets in. The passcode checks of a
    // link at its ceiling share a few slots a minute, across every source and gateway.
    let enter = |gateway: &ShareGateway, n: u32| -> Gate<OpaqueSession> {
        let nonce = share_db::browser_nonce();
        let mailbox = SecretString::new(format!("visitor{n}@example.com"));
        let gate = GateRequest {
            passcode: Some(&right),
            ..w.gate(&token, &nonce)
        };
        let (challenge, code, _) = w
            .challenge_on(gateway, location, gate, Some(&mailbox))
            .expect("code");
        let input = Redemption {
            gate,
            otp: Some((challenge, &code)),
        };
        w.try_app(|tx| gateway.redeem(tx, location, &input))
            .expect("redeem")
    };
    // The wrong guess above took the first slot of this minute.
    for n in 1..LINK_SLOW_LANE_PER_MINUTE {
        assert!(enter(&pressed, n).granted().is_some());
    }
    // Another gateway process finds the lane full, for a new source with the right
    // passcode as well. It waits for the next minute at most.
    let elsewhere = w.gateway_with_ceiling(3);
    let slowed = enter(&elsewhere, 100)
        .refusal()
        .expect("the slow lane is full");
    assert_eq!(slowed.code, GateErrorCode::RateLimited);
    assert!(slowed
        .retry_after_secs
        .is_some_and(|wait| (1..=60).contains(&wait)));
    let lane: (i64, i32) = {
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT lane_minute, lane_checks FROM link_pressure WHERE link_id = $1",
                    &[&link_id.0],
                )
                .expect("pressure row");
        (row.get(0), row.get(1))
    };
    assert_eq!(
        lane,
        (
            i64::try_from(w.now().secs() / 60).expect("minute"),
            i32::try_from(LINK_SLOW_LANE_PER_MINUTE).expect("small")
        )
    );
    w.clock.advance(60);
    assert!(enter(&elsewhere, 101).granted().is_some());
    // Nothing about the link itself changed.
    let row =
        w.db.connect_superuser()
            .query_one(
                "SELECT otp_required, revoked_at IS NULL, generation FROM share_links \
                  WHERE link_id = $1",
                &[&link_id.0],
            )
            .expect("link row");
    assert_eq!(
        (
            row.get::<_, bool>(0),
            row.get::<_, bool>(1),
            row.get::<_, i64>(2)
        ),
        (false, true, 1)
    );

    // The next day the passcode alone is enough again.
    let now = w.now().secs();
    w.clock.advance((now / 86_400 + 1) * 86_400 - now);
    let tomorrow = share_db::browser_nonce();
    assert!(
        try_passcode(&w, &pressed, location, w.gate(&token, &tomorrow), &right)
            .granted()
            .is_some()
    );
}

#[test]
fn changing_the_browser_value_gives_no_fresh_allowance_and_old_counters_are_purged() {
    let Some(w) = World::new("rotate") else {
        return;
    };
    let file = w.file(w.root, "تدوير.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    request.expires_at = w.now().plus(5 * 24 * 3600);
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    // One network, and a browser value made up anew for every request.
    let network = NetworkKey([42; 32]);
    let from = |network: NetworkKey, passcode: &SecretString| {
        let nonce = share_db::browser_nonce();
        let gate = GateRequest {
            network,
            ..w.gate(&token, &nonce)
        };
        try_passcode(&w, &w.gateway, location, gate, passcode)
    };
    let rows = |table: &str| -> i64 {
        w.db.connect_superuser()
            .query_one(
                &format!("SELECT count(*) FROM {table} WHERE link_id = $1"),
                &[&link_id.0],
            )
            .expect("row count")
            .get(0)
    };

    // The network has its own allowance, a few times one browser's. No fresh browser
    // value gets past it.
    let allowance = LINK_FREE_FAILURES * LINK_NETWORK_ALLOWANCE;
    for _ in 0..allowance {
        assert_eq!(
            refused(from(network, &wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    let waiting = from(network, &right).refusal().expect("the network waits");
    assert_eq!(
        (waiting.code, waiting.retry_after_secs),
        (GateErrorCode::RateLimited, Some(1))
    );
    // Nothing was checked, so nothing more was counted: one row for the network and one
    // for each browser value that failed.
    assert_eq!(rows("link_failures"), i64::from(allowance) + 1);
    // The wait doubles like any other, and belongs to this network only.
    w.clock.advance(1);
    assert_eq!(
        refused(from(network, &wrong)),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert_eq!(
        from(network, &right)
            .refusal()
            .and_then(|refusal| refusal.retry_after_secs),
        Some(2)
    );
    assert!(from(NetworkKey([43; 32]), &right).granted().is_some());

    // The counters are swept by the purge role only, once their day is over.
    assert_eq!(
        code_of(w.try_app(|tx| purge_link_counters(tx, w.now()))),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(w.purge(|tx| purge_link_counters(tx, w.now())).ok(), Some(0));
    assert!(rows("link_failures") > i64::from(allowance));
    assert_eq!(rows("link_pressure"), 1);
    w.clock.advance(2 * 86_400);
    let swept = w
        .purge(|tx| purge_link_counters(tx, w.now()))
        .expect("purge");
    assert!(swept > u64::from(allowance));
    assert_eq!(rows("link_failures"), 0);
    assert_eq!(rows("link_pressure"), 0);
    // The link is as it was.
    assert!(from(network, &right).granted().is_some());
    // The sweeper cannot write the counters.
    let (mut purge_client, _) = w.db.connect_purge();
    let denied = purge_client
        .batch_execute(
            "BEGIN; SET LOCAL ROLE maktab_drive_purge; \
             UPDATE link_pressure SET day_failures = 0; COMMIT;",
        )
        .expect_err("purge role has no UPDATE");
    assert_eq!(denied.code(), Some(&SqlState::INSUFFICIENT_PRIVILEGE));
}

#[test]
fn a_lesser_grant_is_backed_off_and_every_failure_counts_toward_the_ceiling() {
    let Some(w) = World::new("lesser") else {
        return;
    };
    let file = w.file(w.root, "أقل.docx");
    let mut request = w.link_request(LinkAudience::Workspace, ShareRole::Editor);
    request.passcode = Some(String::from("open sesame"));
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    let count = |sql: &str| -> i64 {
        w.db.connect_superuser()
            .query_one(sql, &[&link_id.0])
            .expect("count")
            .get(0)
    };
    let pressure = || count("SELECT day_failures::bigint FROM link_pressure WHERE link_id = $1");
    let sources = || count("SELECT count(*) FROM link_failures WHERE link_id = $1");

    // A direct Viewer would gain Editor through this link, so guessing its passcode is
    // slowed like anybody's.
    let viewer = w.add_member(0x71E);
    w.grant(
        file,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    let viewer_id = identity(&viewer, "viewer@example.com");
    let as_viewer = |passcode: &SecretString| {
        let nonce = share_db::browser_nonce();
        let gate = GateRequest {
            visitor: Some(&viewer_id),
            ..w.gate(&token, &nonce)
        };
        try_passcode(&w, &w.gateway, location, gate, passcode)
    };
    for _ in 0..LINK_FREE_FAILURES {
        assert_eq!(
            refused(as_viewer(&wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert_eq!(refused(as_viewer(&right)), Some(GateErrorCode::RateLimited));
    assert_eq!(sources(), 1);
    assert_eq!(pressure(), i64::from(LINK_FREE_FAILURES));

    // A direct Editor gains nothing from the link and is not slowed. Their failures
    // still count toward the link's daily ceiling.
    let editor = w.add_member(0xED17);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    let editor_id = identity(&editor, "editor@example.com");
    let as_editor = |passcode: &SecretString| {
        let nonce = share_db::browser_nonce();
        let gate = GateRequest {
            visitor: Some(&editor_id),
            ..w.gate(&token, &nonce)
        };
        try_passcode(&w, &w.gateway, location, gate, passcode)
    };
    for _ in 0..(LINK_FREE_FAILURES + 5) {
        assert_eq!(
            refused(as_editor(&wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert!(as_editor(&right).granted().is_some());
    // The editor has no back-off counter, only the one that caps their share of the
    // ceiling, which these few failures are far below.
    assert_eq!(sources(), 2);
    assert_eq!(pressure(), i64::from(2 * LINK_FREE_FAILURES + 5));
}

#[test]
fn the_owner_can_copy_a_link_again_and_the_stored_secret_is_sealed() {
    let Some(w) = World::new("copylink") else {
        return;
    };
    let file = w.file(w.root, "نسخ.docx");
    let other = w.file(w.root, "آخر.docx");
    let viewer = w.add_member(0x71E3);
    w.grant(
        file,
        AclSubject::User(viewer.actor_id),
        ShareRole::Viewer,
        false,
    );
    let request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    let link_id = LinkId(w.fresh());
    let create_op = w.op();
    let create = || {
        w.try_app(|tx| {
            w.links
                .create(tx, &w.owner, create_op, file, link_id, &request)
        })
    };
    let url = create().expect("create").url.expect("url");
    assert_eq!(
        create().expect("retried create").url.as_deref(),
        Some(url.as_str())
    );

    // "Copy link": whoever may manage the item's links reads the URL again.
    let copy = |who: &Actor, item: ItemId| w.try_app(|tx| w.links.get(tx, who, item, link_id));
    let seen = copy(&w.owner, file).expect("copy link");
    assert_eq!(
        (
            seen.link_id,
            seen.url.as_str(),
            seen.generation,
            seen.has_passcode,
            seen.otp_required,
            seen.tiles_only
        ),
        (link_id, url.as_str(), 1, false, false, false)
    );
    assert_eq!(
        (seen.audience, seen.role, seen.expires_at),
        (LinkAudience::Anyone, ShareRole::Viewer, request.expires_at)
    );
    assert!(copy(&viewer, file).is_err());
    assert_eq!(
        code_of(copy(&actor(0x5747), file)),
        Some(DriveErrorCode::NotFound)
    );
    assert_eq!(
        code_of(copy(&w.owner, other)),
        Some(DriveErrorCode::NotFound)
    );

    // At rest the secret is a sealed box, never the secret itself.
    let boxed = || -> Vec<u8> {
        w.db.connect_superuser()
            .query_one(
                "SELECT token_box FROM share_links WHERE link_id = $1",
                &[&link_id.0],
            )
            .expect("link row")
            .get(0)
    };
    let first_box = boxed();
    let secret = share_db::token_of(&url);
    let holds = |haystack: &[u8], needle: &[u8]| {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    };
    assert!(first_box.len() > secret.expose().len());
    assert!(!holds(&first_box, secret.expose()));
    assert!(!holds(
        &first_box,
        secret.to_base64url().expose().as_bytes()
    ));

    // A change that keeps the secret seals it again for the new generation.
    let patch = |op_id: OperationId, request: &PatchLinkRequest| {
        w.try_app(|tx| w.links.patch(tx, &w.owner, op_id, file, link_id, request))
    };
    let later = PatchLinkRequest {
        expires_at: Some(w.now().plus(3600)),
        ..PatchLinkRequest::default()
    };
    assert_eq!(patch(w.op(), &later).expect("patch").generation, 2);
    assert_ne!(boxed(), first_box);
    let seen = copy(&w.owner, file).expect("copy link");
    assert_eq!((seen.url.as_str(), seen.generation), (url.as_str(), 2));

    // Rotation replaces the box with the secret. A retry returns the same new URL.
    let rotate = PatchLinkRequest {
        rotate_secret: true,
        ..PatchLinkRequest::default()
    };
    let rotate_op = w.op();
    let new_url = patch(rotate_op, &rotate)
        .expect("rotate")
        .url
        .expect("new url");
    assert_ne!(new_url, url);
    assert_eq!(
        patch(rotate_op, &rotate)
            .expect("retried rotate")
            .url
            .as_deref(),
        Some(new_url.as_str())
    );
    assert_eq!(copy(&w.owner, file).expect("copy link").url, new_url);
    assert_eq!(w.locate_link(&secret), None);
    assert_eq!(
        w.locate_link(&share_db::token_of(&new_url))
            .map(|location| location.link_id),
        Some(link_id)
    );
    assert!(!holds(&boxed(), share_db::token_of(&new_url).expose()));

    // A revoked link is gone: nothing to copy, and no replay returns its URL.
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link_id))
        .expect("revoke");
    assert_eq!(
        code_of(copy(&w.owner, file)),
        Some(DriveErrorCode::NotFound)
    );
    assert!(create().expect("replayed create").url.is_none());
    assert!(patch(rotate_op, &rotate)
        .expect("replayed rotate")
        .url
        .is_none());
}

#[test]
fn a_refused_gateway_step_persists_only_when_it_is_settled() {
    let Some(w) = World::new("settle") else {
        return;
    };
    let file = w.file(w.root, "تسوية.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let wrong = SecretString::new("battery staple");
    let nonce = share_db::browser_nonce();
    let input = Redemption {
        gate: GateRequest {
            passcode: Some(&wrong),
            ..w.gate(&token, &nonce)
        },
        otp: None,
    };
    let counted = || -> i64 {
        w.db.connect_superuser()
            .query_one(
                "SELECT count(*) FROM link_failures WHERE link_id = $1 AND failures = 1",
                &[&link_id.0],
            )
            .expect("failure rows")
            .get(0)
    };
    let (mut client, verified) = w.db.connect_app();

    // A handler that rolls a refusal back loses the counted attempt.
    let mut tx = PgDriveTx::begin(&mut client, &verified, w.sc, true).expect("begin");
    let outcome = w
        .gateway
        .redeem(&mut tx.scoped(), location, &input)
        .expect("redeem");
    assert_eq!(refused(outcome), Some(GateErrorCode::PasscodeRequired));
    tx.rollback().expect("rollback");
    assert_eq!(counted(), 0);

    // `Gate::settle` commits whatever the outcome, so the attempt stays counted.
    let mut tx = PgDriveTx::begin(&mut client, &verified, w.sc, true).expect("begin");
    let outcome = w
        .gateway
        .redeem(&mut tx.scoped(), location, &input)
        .expect("redeem");
    let outcome = outcome.settle(|| tx.commit()).expect("settle");
    assert_eq!(refused(outcome), Some(GateErrorCode::PasscodeRequired));
    // On both counters of the source: its network, and its browser within it.
    assert_eq!(counted(), 2);
}

#[test]
fn ownership_offers_expire_and_cannot_be_stretched_or_dated_ahead() {
    let Some(w) = World::new("transfers") else {
        return;
    };
    let file = w.file(w.root, "ملكية.docx");
    let successor = w.add_member(0x5CC);
    let offer = || {
        w.try_app(|tx| {
            w.perms
                .offer_transfer(tx, &w.owner, w.op(), file, successor.actor_id)
        })
    };
    let take = || w.try_app(|tx| w.perms.accept_transfer(tx, &successor, w.op(), file));

    // A cancelled offer leaves one audit record naming the owner and the successor.
    offer().expect("offer");
    w.try_app(|tx| w.perms.cancel_transfer(tx, &w.owner, w.op(), file))
        .expect("cancel");
    assert_eq!(code_of(take()), Some(DriveErrorCode::NotFound));
    let cancelled: Vec<_> = w
        .audit_events()
        .into_iter()
        .filter(|record| record.event == ShareAuditEvent::TransferCancel)
        .collect();
    assert_eq!(cancelled.len(), 1);
    assert_eq!(
        (
            cancelled[0].actor,
            cancelled[0].item_id,
            cancelled[0].object
        ),
        (
            Some(w.owner.actor_id),
            Some(file),
            Some(successor.actor_id.0)
        )
    );

    // The store refuses an offer that lasts longer than seven days, or one dated ahead
    // of its own clock, whoever writes it.
    let mut superuser = w.db.connect_superuser();
    let mut insert = |created_at: &str, expires_at: &str| {
        superuser
            .batch_execute(&format!(
                "INSERT INTO ownership_transfers \
                    (tenant_id, workspace_id, item_id, from_owner, successor, created_at, \
                     expires_at) \
                 VALUES ('{}', '{}', '{}', '{}', '{}', {created_at}, {expires_at})",
                w.sc.tenant_id.0,
                w.sc.workspace_id.0,
                file.0,
                w.owner.actor_id.0,
                successor.actor_id.0,
            ))
            .err()
            .and_then(|err| err.code().cloned())
    };
    assert_eq!(
        insert("now()", "now() + interval '7 days 1 second'"),
        Some(SqlState::CHECK_VIOLATION)
    );
    assert_eq!(
        insert(
            "now() + interval '1 hour'",
            "now() + interval '1 hour 5 minutes'"
        ),
        Some(SqlState::RAISE_EXCEPTION)
    );
    assert_eq!(insert("now()", "now() + interval '7 days'"), None);
    superuser
        .batch_execute("DELETE FROM ownership_transfers")
        .expect("clear");

    // An offer nobody accepted in time is dead.
    offer().expect("offer again");
    w.clock.advance(TRANSFER_OFFER_TTL_SECS - 1);
    w.clock.advance(1);
    assert_eq!(code_of(take()), Some(DriveErrorCode::NotFound));
    assert_eq!(w.role_of(&successor, file), None);
    assert_eq!(
        w.permissions(&w.owner, file).map(|seen| seen.role).ok(),
        Some(ShareRole::Owner)
    );
}

#[test]
fn mail_workers_check_again_before_sending() {
    let Some(w) = World::new("workers") else {
        return;
    };
    let file = w.file(w.root, "بريد.docx");
    let request = |email: &str| CreateInviteRequest {
        email: String::from(email),
        role: ShareRole::Viewer,
        signer: false,
        expires_at: w.now().plus(3600),
    };
    let queue = |issuer: &Actor, item: ItemId, email: &str| {
        let invite_id = InviteId(w.fresh());
        w.try_app(|tx| {
            w.invites
                .create(tx, issuer, w.op(), item, invite_id, &request(email))
        })
        .expect("create invite");
        invite_id
    };
    let deliver = |invite_id: InviteId| {
        w.try_app(|tx| w.invites.deliver(tx, invite_id))
            .expect("deliver")
    };

    // The issuer lost the right to share while the invitation waited in the outbox.
    let co_owner = w.add_member(0xC0);
    w.grant(
        w.root,
        AclSubject::User(co_owner.actor_id),
        ShareRole::Editor,
        false,
    );
    let theirs = w.folder_by(&co_owner, w.root, "مشترك");
    let orphaned = queue(&co_owner, theirs, "friend@example.com");
    w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, co_owner.actor_id));
    assert!(!deliver(orphaned));

    // The item was trashed while the invitation waited.
    let doomed = w.file(w.root, "محذوف.docx");
    let late = queue(&w.owner, doomed, "late@example.com");
    let kept = queue(&w.owner, file, "kept@example.com");
    w.try_app(|tx| {
        w.tree.trash(
            tx,
            Trash {
                actor_id: w.owner.actor_id,
                op_id: OperationId(w.fresh()),
                item_id: doomed,
            },
        )
    })
    .expect("trash");
    assert!(!deliver(late));
    assert_eq!(w.mailer.delivered_count(), 0);
    assert!(deliver(kept));
    assert_eq!(w.mailer.take().len(), 1);

    // A one-time code: the challenge only queues the mail. The worker mints and mails
    // the code afterwards, once, and not for a link that changed in the meantime.
    let mut link = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    link.otp_required = true;
    let (link_id, token) = w.link(file, &link);
    let location = w.locate_link(&token).expect("routable");
    let browser = share_db::browser_nonce();
    let mailbox = SecretString::new("visitor@example.com");
    let ask = || {
        let challenge_id = ChallengeId(w.fresh());
        let input = ChallengeInput {
            gate: w.gate(&token, &browser),
            challenge_id,
            mailbox: Some(&mailbox),
        };
        let issued = w
            .try_app(|tx| w.gateway.challenge(tx, location, &input))
            .expect("challenge")
            .granted()
            .expect("challenge queued");
        assert_eq!(issued.challenge_id, challenge_id);
        challenge_id
    };
    let challenge_rows = || -> i64 {
        w.db.connect_superuser()
            .query_one("SELECT count(*) FROM link_challenges", &[])
            .expect("challenges")
            .get(0)
    };
    let first = ask();
    assert_eq!((challenge_rows(), w.mailer.delivered_count()), (0, 0));
    // A failed delivery leaves no code behind and can be retried.
    w.mailer.fail_next();
    assert_eq!(
        code_of(w.deliver_code(first)),
        Some(DriveErrorCode::Unavailable)
    );
    assert_eq!((challenge_rows(), w.mailer.delivered_count()), (0, 0));
    assert!(w.deliver_code(first).expect("deliver code"));
    assert_eq!((challenge_rows(), w.mailer.delivered_count()), (1, 1));
    // The outbox may hand the same message over twice: one code, one mail.
    assert!(!w.deliver_code(first).expect("redelivery"));
    assert_eq!((challenge_rows(), w.mailer.take().len()), (1, 1));
    // The link's policy changed after the challenge: its mail is stale.
    let stale = ask();
    w.try_app(|tx| {
        w.links.patch(
            tx,
            &w.owner,
            w.op(),
            file,
            link_id,
            &PatchLinkRequest {
                expires_at: Some(w.now().plus(7200)),
                ..PatchLinkRequest::default()
            },
        )
    })
    .expect("patch");
    assert!(!w.deliver_code(stale).expect("stale delivery"));
    // And so is the mail of a revoked link.
    let doomed_challenge = ask();
    w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), file, link_id))
        .expect("revoke");
    assert!(!w.deliver_code(doomed_challenge).expect("revoked delivery"));
    assert_eq!((challenge_rows(), w.mailer.delivered_count()), (1, 0));
}

/// Advance `w`'s clock to `secs_before` seconds before the next UTC midnight.
fn to_before_midnight(w: &World, secs_before: u64) {
    let into_day = w.now().secs() % 86_400;
    let target = 86_400 - secs_before;
    if into_day <= target {
        w.clock.advance(target - into_day);
    } else {
        w.clock.advance(86_400 - into_day + target);
    }
}

#[test]
fn a_code_asked_for_at_the_ceiling_before_midnight_still_needs_the_passcode_after_it() {
    let Some(w) = World::new("midnight") else {
        return;
    };
    // 23:50 UTC. The link's ceiling is counted per UTC day.
    to_before_midnight(&w, 600);
    let file = w.file(w.root, "منتصف الليل.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    request.otp_required = true;
    request.expires_at = w.now().plus(3 * 24 * 3600);
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    let mailbox = SecretString::new("visitor@example.com");
    // A gateway whose links reach their ceiling at the first failure, for the test.
    let pressed = w.gateway_with_ceiling(1);
    let checked = |challenge: ChallengeId| -> bool {
        w.db.connect_superuser()
            .query_one(
                "SELECT passcode_checked FROM link_challenges WHERE challenge_id = $1",
                &[&challenge.0],
            )
            .expect("challenge row")
            .get(0)
    };

    // One wrong passcode brings the link to its ceiling for the rest of the day.
    let first = share_db::browser_nonce();
    let guess = GateRequest {
        passcode: Some(&wrong),
        ..w.gate(&token, &first)
    };
    assert_eq!(
        w.challenge_on(&pressed, location, guess, Some(&mailbox))
            .err(),
        Some(GateErrorCode::PasscodeRequired)
    );

    // At 23:55 two browsers ask for codes. At the ceiling they are mailed without a
    // passcode check, and the challenges say so.
    w.clock.advance(300);
    let browser_a = share_db::browser_nonce();
    let gate_a = GateRequest {
        passcode: Some(&wrong),
        ..w.gate(&token, &browser_a)
    };
    let (challenge_a, code_a, _) = w
        .challenge_on(&pressed, location, gate_a, Some(&mailbox))
        .expect("a code is mailed at the ceiling");
    let browser_b = share_db::browser_nonce();
    let gate_b = w.gate(&token, &browser_b);
    let (challenge_b, code_b, _) = w
        .challenge_on(&pressed, location, gate_b, Some(&mailbox))
        .expect("a code is mailed at the ceiling");
    assert!(!checked(challenge_a));
    assert!(!checked(challenge_b));

    // 00:01 the next day: the link is below its ceiling again, but these codes were
    // mailed without a passcode check, so redeeming them checks it.
    w.clock.advance(360);
    assert!(w.now().secs() % 86_400 < 120);
    let redeem = |gate: GateRequest<'_>, otp: (ChallengeId, &SecretString)| {
        let input = Redemption {
            gate,
            otp: Some(otp),
        };
        w.try_app(|tx| pressed.redeem(tx, location, &input))
            .expect("redeem")
    };
    assert_eq!(
        refused(redeem(gate_a, (challenge_a, &code_a))),
        Some(GateErrorCode::PasscodeRequired)
    );
    // The wrong passcode was looked at, so the code is spent.
    let retry_a = GateRequest {
        passcode: Some(&right),
        ..gate_a
    };
    assert_eq!(
        refused(redeem(retry_a, (challenge_a, &code_a))),
        Some(GateErrorCode::OtpRejected)
    );
    // No passcode at all looks at nothing and leaves the code for the right one.
    assert_eq!(
        refused(redeem(gate_b, (challenge_b, &code_b))),
        Some(GateErrorCode::PasscodeRequired)
    );
    let with_b = GateRequest {
        passcode: Some(&right),
        ..gate_b
    };
    assert!(redeem(with_b, (challenge_b, &code_b)).granted().is_some());

    // Below the ceiling a challenge checks the passcode first, records it, and the code
    // alone then completes the redemption. (A gateway with the standard ceiling, which
    // the failures above do not reach.)
    let browser_c = share_db::browser_nonce();
    let gate_c = GateRequest {
        passcode: Some(&wrong),
        ..w.gate(&token, &browser_c)
    };
    assert_eq!(
        w.challenge_on(&w.gateway, location, gate_c, Some(&mailbox))
            .err(),
        Some(GateErrorCode::PasscodeRequired)
    );
    let gate_c = GateRequest {
        passcode: Some(&right),
        ..gate_c
    };
    let (challenge_c, code_c, _) = w
        .challenge_on(&w.gateway, location, gate_c, Some(&mailbox))
        .expect("code after the passcode");
    assert!(checked(challenge_c));
    assert!(redeem(w.gate(&token, &browser_c), (challenge_c, &code_c))
        .granted()
        .is_some());
    assert_eq!(location.link_id, link_id);
}

#[test]
fn a_full_slow_lane_does_not_spend_a_visitors_code() {
    let Some(w) = World::new("lane") else {
        return;
    };
    // Start a minute well inside the day: the slow lane is counted per minute.
    to_before_midnight(&w, 3600);
    let into_minute = w.now().secs() % 60;
    w.clock.advance(60 - into_minute);
    let file = w.file(w.root, "مسار.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    request.expires_at = w.now().plus(3 * 24 * 3600);
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    let pressed = w.gateway_with_ceiling(1);
    let consumed = |challenge: ChallengeId| -> bool {
        w.db.connect_superuser()
            .query_one(
                "SELECT consumed_at IS NOT NULL FROM link_challenges WHERE challenge_id = $1",
                &[&challenge.0],
            )
            .expect("challenge row")
            .get(0)
    };
    let attempt = |gate: GateRequest<'_>, otp: (ChallengeId, &SecretString)| {
        let input = Redemption {
            gate,
            otp: Some(otp),
        };
        w.try_app(|tx| pressed.redeem(tx, location, &input))
            .expect("redeem")
    };

    // One failure brings the link to its ceiling.
    let first = share_db::browser_nonce();
    assert_eq!(
        refused(try_passcode(
            &w,
            &pressed,
            location,
            w.gate(&token, &first),
            &wrong
        )),
        Some(GateErrorCode::PasscodeRequired)
    );

    // Someone fills the minute's slow lane with codes of their own and wrong passcodes.
    for n in 0..LINK_SLOW_LANE_PER_MINUTE {
        let nonce = share_db::browser_nonce();
        let mailbox = SecretString::new(format!("filler{n}@example.com"));
        let gate = GateRequest {
            passcode: Some(&wrong),
            ..w.gate(&token, &nonce)
        };
        let (challenge, code, _) = w
            .challenge_on(&pressed, location, gate, Some(&mailbox))
            .expect("filler code");
        assert_eq!(
            refused(attempt(gate, (challenge, &code))),
            Some(GateErrorCode::PasscodeRequired)
        );
    }

    // A visitor with the right passcode and a good code finds the lane full. Their code
    // is not spent, because no passcode was looked at.
    let visitor = share_db::browser_nonce();
    let mailbox = SecretString::new("visitor@example.com");
    let gate = GateRequest {
        passcode: Some(&right),
        ..w.gate(&token, &visitor)
    };
    let (challenge, code, _) = w
        .challenge_on(&pressed, location, gate, Some(&mailbox))
        .expect("visitor code");
    let slowed = attempt(gate, (challenge, &code))
        .refusal()
        .expect("the lane is full");
    assert_eq!(slowed.code, GateErrorCode::RateLimited);
    assert!(!consumed(challenge));

    // In the next minute the same code gets them in, once.
    w.clock.advance(60);
    assert!(attempt(gate, (challenge, &code)).granted().is_some());
    assert!(consumed(challenge));
    assert_eq!(
        refused(attempt(gate, (challenge, &code))),
        Some(GateErrorCode::OtpRejected)
    );
    assert_eq!(location.link_id, link_id);
}

#[test]
fn one_unslowed_account_cannot_bring_a_link_to_its_ceiling_alone() {
    let Some(w) = World::new("exemptcap") else {
        return;
    };
    to_before_midnight(&w, 3600);
    let file = w.file(w.root, "سقف.docx");
    let mut request = w.link_request(LinkAudience::Workspace, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    // A ceiling of three failed attempts a day, for the test.
    let pressed = w.gateway_with_ceiling(3);
    let pressure = || -> i64 {
        w.db.connect_superuser()
            .query_opt(
                "SELECT day_failures::bigint FROM link_pressure WHERE link_id = $1",
                &[&link_id.0],
            )
            .expect("pressure")
            .map_or(0, |row| row.get(0))
    };
    let ceilings = || {
        w.audit_events()
            .into_iter()
            .filter(|record| record.event == ShareAuditEvent::LinkCeiling)
            .count()
    };

    // A direct Editor is not slowed on a Viewer link. However often they fail, fewer of
    // their failures count than the ceiling.
    let editor = w.add_member(0xED17);
    w.grant(
        file,
        AclSubject::User(editor.actor_id),
        ShareRole::Editor,
        false,
    );
    let editor_id = identity(&editor, "editor@example.com");
    let as_editor = |passcode: &SecretString| {
        let nonce = share_db::browser_nonce();
        let gate = GateRequest {
            visitor: Some(&editor_id),
            ..w.gate(&token, &nonce)
        };
        try_passcode(&w, &pressed, location, gate, passcode)
    };
    for _ in 0..10 {
        assert_eq!(
            refused(as_editor(&wrong)),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert_eq!(pressure(), 2);
    assert_eq!(ceilings(), 0);
    assert_eq!(w.queued(TOPIC_LINK_ALERT), 0);
    // The link still takes a passcode alone.
    assert!(as_editor(&right).granted().is_some());

    // Anyone else's failure still counts, and brings the link to its ceiling.
    let member = w.add_member(0x3E3B);
    let member_id = identity(&member, "member@example.com");
    let nonce = share_db::browser_nonce();
    let gate = GateRequest {
        visitor: Some(&member_id),
        ..w.gate(&token, &nonce)
    };
    assert_eq!(
        refused(try_passcode(&w, &pressed, location, gate, &wrong)),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert_eq!(pressure(), 3);
    assert_eq!(ceilings(), 1);
    assert_eq!(w.queued(TOPIC_LINK_ALERT), 1);
}

#[test]
fn sharing_records_join_the_hash_chain_in_every_region() {
    let Some(w) = World::new("regions") else {
        return;
    };
    for (n, region, code) in [
        (2_u128, maktab_protocol::HomeRegion::MeKsa, "me-ksa"),
        (3, maktab_protocol::HomeRegion::Ae, "ae"),
        (4, maktab_protocol::HomeRegion::Us, "us"),
    ] {
        let sc = DriveScope {
            region,
            ..scope(0x7E57_0000 + n, 0x0000_0100 + n)
        };
        let root = ItemId(Uuid::from_u128(0x2000 + n));
        w.bootstrap(sc, root, w.owner);
        w.app_in(sc, |tx| {
            w.perms.put(
                tx,
                &w.owner,
                w.op(),
                root,
                AclSubject::Workspace,
                PutPermissionRequest {
                    role: ShareRole::Viewer,
                    signer: false,
                },
            )
        })
        .expect("grant in the region");
        // The record is a link of the tenant's chain, which the database verifies on
        // insert, in the workspace's own region.
        let rows: Vec<(String, String)> =
            w.db.connect_superuser()
                .query(
                    "SELECT region, event_code FROM drive_audit_events \
                      WHERE tenant_id = $1 ORDER BY seq",
                    &[&sc.tenant_id.0],
                )
                .expect("audit chain")
                .iter()
                .map(|row| (row.get(0), row.get(1)))
                .collect();
        assert_eq!(
            rows,
            vec![(String::from(code), String::from("share.grant.put"))]
        );
    }
    // The sweeper writes no sharing records, so it cannot leave one outside the chain.
    assert_eq!(
        code_of(w.purge(|tx| {
            w.perms.put(
                tx,
                &w.owner,
                w.op(),
                w.root,
                AclSubject::Workspace,
                PutPermissionRequest {
                    role: ShareRole::Viewer,
                    signer: false,
                },
            )
        })),
        Some(DriveErrorCode::Forbidden)
    );
}

#[test]
fn a_right_code_keeps_the_passcode_back_off_until_the_passcode_passes() {
    let Some(w) = World::new("keepcount") else {
        return;
    };
    to_before_midnight(&w, 3600);
    let file = w.file(w.root, "عداد.docx");
    let mut request = w.link_request(LinkAudience::Anyone, ShareRole::Viewer);
    request.passcode = Some(String::from("open sesame"));
    request.expires_at = w.now().plus(3 * 24 * 3600);
    let (link_id, token) = w.link(file, &request);
    let location = w.locate_link(&token).expect("routable");
    let right = SecretString::new("open sesame");
    let wrong = SecretString::new("battery staple");
    let mailbox = SecretString::new("visitor@example.com");
    let pressed = w.gateway_with_ceiling(3);
    // The most failures any counter of the link holds: here the network's.
    let most = || -> i32 {
        w.db.connect_superuser()
            .query_one(
                "SELECT max(failures) FROM link_failures WHERE link_id = $1",
                &[&link_id.0],
            )
            .expect("failure counters")
            .get(0)
    };

    // Three wrong passcodes from one network, each from a new browser value, bring the
    // link to its ceiling. The network has counted all three.
    for _ in 0..3 {
        let nonce = share_db::browser_nonce();
        assert_eq!(
            refused(try_passcode(
                &w,
                &pressed,
                location,
                w.gate(&token, &nonce),
                &wrong
            )),
            Some(GateErrorCode::PasscodeRequired)
        );
    }
    assert_eq!(most(), 3);

    // The same network gets a code at the ceiling and redeems it right, without a
    // passcode yet. The right code does not wipe the network's passcode failures.
    let nonce = share_db::browser_nonce();
    let gate = w.gate(&token, &nonce);
    let (challenge, code, _) = w
        .challenge_on(&pressed, location, gate, Some(&mailbox))
        .expect("code at the ceiling");
    let attempt = |gate: GateRequest<'_>| {
        let input = Redemption {
            gate,
            otp: Some((challenge, &code)),
        };
        w.try_app(|tx| pressed.redeem(tx, location, &input))
            .expect("redeem")
    };
    assert_eq!(
        refused(attempt(gate)),
        Some(GateErrorCode::PasscodeRequired)
    );
    assert_eq!(most(), 3);
    // The right passcode passes, and only then is the run of failures over.
    let right_attempt = GateRequest {
        passcode: Some(&right),
        ..gate
    };
    assert!(attempt(right_attempt).granted().is_some());
    assert_eq!(most(), 1);
}

//! S06-02 integration tests: the role matrix through real tables, invitations, the
//! `/s/:token` gateway, revocation fences, tiles-only pixels, row-level isolation and the
//! locator role.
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
    ChallengeId, CreateInviteRequest, GateErrorCode, GrantSource, InviteId, LinkAudience,
    PatchLinkRequest, ShareAction, ShareChannel, ShareRole, LINK_SESSION_TTL_SECS,
    OTP_MAX_ATTEMPTS, OTP_TTL_SECS,
};
use maktab_protocol::OperationId;
use maktab_server::drive::acl::{
    AclSubject, Actor, Authority, Authorizer, Denied, IdentityFence, MemberRow, Permit, Standing,
    TransferOwnership,
};
use maktab_server::drive::gateway::{
    inert_shell_response, GateRequest, GatedRelease, LinkLocation, Redemption,
};
use maktab_server::drive::invites::InviteLocation;
use maktab_server::drive::pg::{verify_locator_login, verify_runtime_login_role, PgDriveTx};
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
    assert_eq!(ids.iter().filter(|id| **id == "0602_acl").count(), 1);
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
            .set_boundary(tx, &w.owner, closed, AccessBoundary::Restricted)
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
                file,
                AclSubject::User(plain.actor_id),
                maktab_protocol::sharing::PutPermissionRequest {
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

    // Transfer: only the item's owner, only to a confirmed active member.
    let transfer = |who: &Actor, successor: &Actor, confirmed: bool| {
        w.try_app(|tx| {
            w.perms.transfer(
                tx,
                who,
                file,
                TransferOwnership {
                    successor: successor.actor_id,
                    successor_confirmed: confirmed,
                },
            )
        })
    };
    assert_eq!(
        code_of(transfer(&editor, &plain, true)),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(
        code_of(transfer(&w.owner, &plain, false)),
        Some(DriveErrorCode::InvalidInput)
    );
    assert_eq!(
        code_of(transfer(&w.owner, &guest, true)),
        Some(DriveErrorCode::InvalidInput)
    );
    let before = w.permissions(&w.owner, file).expect("epoch").epoch;
    let after = transfer(&w.owner, &plain, true).expect("transfer").epoch;
    assert!(after.0 > before.0);
    let seen = w.permissions(&plain, file).expect("successor");
    assert_eq!(
        (seen.role, seen.source),
        (ShareRole::Owner, GrantSource::Owner)
    );
    // The former owner keeps only what the ancestors give, and can no longer transfer.
    let seen = w.permissions(&w.owner, file).expect("former owner");
    assert_eq!(seen.source, GrantSource::InheritedOwner);
    assert_eq!(
        code_of(transfer(&w.owner, &editor, true)),
        Some(DriveErrorCode::Forbidden)
    );

    // Group removal fences at once. The decision cache is warm and its invalidation
    // message is never delivered here: the epoch read from the primary is the fence.
    assert_eq!(w.role_of(&editor, file), Some(ShareRole::Editor));
    assert!(!w.cache.is_empty());
    w.admin(|tx| IdentityFence::remove_group_member(tx, group, editor.actor_id));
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
            file,
            AclSubject::Workspace,
            maktab_protocol::sharing::PutPermissionRequest {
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
            editor.actor_id,
            MemberRow {
                active: false,
                ..member_row()
            },
        )
    });
    assert_eq!(w.role_of(&editor, file), None);
    w.admin(|tx| IdentityFence::remove_member(tx, signer.actor_id));
    assert!(can(&w, &signer, file, ShareAction::OpenSignCeremony).is_err());

    // The identity projection is not writable by the application role.
    assert_eq!(
        code_of(w.try_app(|tx| IdentityFence::put_member(tx, guest.actor_id, member_row()))),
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
    w.try_app(|tx| w.invites.create(tx, issuer, item, invite_id, &request))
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
    w.try_app(|tx| w.invites.cancel(tx, &w.owner, file, cancelled.invite_id))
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
    w.admin(|tx| IdentityFence::remove_member(tx, co_owner.actor_id));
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
                .create(tx, &editor, file, InviteId(w.fresh()), &request)
        })),
        Some(DriveErrorCode::Forbidden)
    );
    assert_eq!(
        code_of(w.try_app(|tx| {
            w.invites
                .create(tx, &other, file, InviteId(w.fresh()), &request)
        })),
        Some(DriveErrorCode::NotFound)
    );
}

fn refused(gate: maktab_server::drive::gateway::Gate<impl Sized>) -> Option<GateErrorCode> {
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
        w.perms
            .delete(tx, &w.owner, file, AclSubject::User(viewer.actor_id))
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
    w.admin(|tx| IdentityFence::remove_member(tx, stranger.actor_id));
    assert_eq!(
        check(&w, location, member.cookie(), file, ShareAction::Comment).err(),
        Some(Denied::Hidden)
    );

    // Link policy: anyone and tiles-only links are Viewer, expiry is in the future, links
    // are owner only and never carry Owner.
    let create = |who: &Actor, request| {
        code_of(w.try_app(|tx| {
            w.links.create(
                tx,
                who,
                file,
                maktab_protocol::sharing::LinkId(w.fresh()),
                &request,
            )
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
    w.try_app(|tx| {
        w.perms
            .set_boundary(tx, &w.owner, closed, AccessBoundary::Restricted)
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
    let version = VersionId(Uuid::from_u128(0x7E));
    let coord = TileCoord {
        page: 0,
        level: 2,
        x: 1,
        y: 3,
    };
    let tile_permit = || check(&w, location, cookie, file, ShareAction::Tile);
    let served = tiles
        .serve(
            tile_permit().expect("permit"),
            w.sc,
            &viewer,
            version,
            coord,
        )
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
    // A permit for anything else serves no tile, and an invalid address is hidden.
    assert_eq!(
        tiles
            .serve(
                check(&w, location, cookie, file, ShareAction::List).expect("list permit"),
                w.sc,
                &viewer,
                version,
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
                version,
                TileCoord { x: 4, ..coord }
            )
            .err(),
        Some(Denied::Hidden)
    );
    // A warm hit still needs a fresh permit.
    assert_eq!(tiles.cached(), 1);
    assert_eq!(
        tiles
            .serve(
                tile_permit().expect("permit"),
                w.sc,
                &viewer,
                version,
                coord
            )
            .expect("warm tile"),
        served
    );
    assert_eq!(tiles.cached(), 1);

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
            .set_boundary(tx, &w.owner, sub, AccessBoundary::Restricted)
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
    w.db.connect_superuser()
        .execute("SELECT pg_catalog.pg_terminate_backend($1)", &[&cut_pid])
        .expect("cut the gateway connection");
    let mut observer = w.db.connect_superuser();
    for _ in 0..500 {
        let alive: i64 = observer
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

    w.try_app(|tx| w.links.revoke(tx, &w.owner, outside, stream_link))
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
        code_of(w.try_app(|tx| w.links.revoke(tx, &w.owner, outside, stream_link))),
        Some(DriveErrorCode::NotFound)
    );
    assert_eq!(
        code_of(w.try_app(|tx| {
            w.links.patch(
                tx,
                &w.owner,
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

const SHARE_TABLES: [&str; 8] = [
    "workspace_members",
    "workspace_groups",
    "group_members",
    "acl_entries",
    "invites",
    "share_links",
    "link_challenges",
    "link_sessions",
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
    w.try_app(|tx| w.links.revoke(tx, &w.owner, file, link_id))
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
    assert_eq!(forced, 8);

    // The locator role: unprivileged, owns nothing, reachable only by SET ROLE.
    let posture = superuser
        .query_one(
            "SELECT r.rolcanlogin OR r.rolsuper OR r.rolbypassrls OR r.rolcreaterole \
                    OR r.rolcreatedb OR r.rolreplication, \
                    (SELECT count(*) FROM pg_catalog.pg_auth_members m WHERE m.member = r.oid), \
                    (SELECT count(*) FROM pg_catalog.pg_auth_members m \
                      WHERE m.roleid = r.oid AND (m.inherit_option OR NOT m.set_option)), \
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

//! No restore may give anyone more access than they had before it (S06-02, S03-01).
//!
//! [`OPS`] lists every operation that can take access away. Each one is made after a
//! backup; the database then goes back to that backup, starts, and is reconciled from the
//! revocation ledger, and what every person, link, invitation and ownership offer can do is
//! compared with what it could do just before the restore.
//!
//! [`WRITES`] keeps the list complete: it names every function that changes or deletes a
//! row access is decided from, and who calls it. A new one fails
//! `every_write_to_an_access_table_is_accounted_for` until it has a row in [`OPS`] or a
//! reason why it takes nothing away.
//!
//! Runs against the PostgreSQL named by `DATABASE_URL`. With `MAKTAB_REQUIRE_POSTGRES=1`
//! (Linux CI) a missing `DATABASE_URL` fails the tests instead of skipping them.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/share_db.rs"]
mod share_db;

use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::share::ShareToken;
use maktab_crypto::{OsRandom, SecretBytes};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, BlobId, DriveErrorCode, ItemId, Revision, StorageMac,
};
use maktab_protocol::drive_gateway::{BlobRegion, RolloutMode};
use maktab_protocol::sharing::{
    CreateInviteRequest, GroupId, InviteId, LinkAudience, LinkId, PatchLinkRequest, ShareAction,
    ShareChannel, ShareRole,
};
use maktab_protocol::DocumentId;
use maktab_server::clock::ManualClock;
use maktab_server::drive::acl::{
    AclAuthority, AclRevocation, AclSubject, Actor, IdentityFence, MemberRow, PermissionsService,
    ShareOrgPolicy, ShareOutbox, Standing,
};
use maktab_server::drive::gateway::pg_store::{PgDriveStore, PgDriveStoreBuilder};
use maktab_server::drive::gateway::{
    BlobDocumentRow, DriveStore, ObjectLockedLedgerSink, RevocationLedgerEntry,
    RevocationLedgerSink, RlsScope,
};
use maktab_server::drive::invites::InviteLocation;
use maktab_server::drive::share_blob::link_subject;
use maktab_server::drive::share_gateway::{LinkLocation, Redemption};
use maktab_server::drive::trash::{DriveTrashService, RestoreItem};
use maktab_server::drive::tree::{DriveTree, MoveItem, Trash};
use maktab_server::drive::{DriveError, InMemoryRetentionHolds};
use share_db::World;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const FRIEND: &str = "friend@example.com";
const DAY: u64 = 24 * 3600;

/// A workspace where everyone has some access, each in a different way.
struct Stage {
    w: World,
    store: PgDriveStore,
    /// The permissions service with a ledger of its own, for changes that are rolled back:
    /// in the real ledger, such an entry is a change to make after a restore.
    dry_perms: PermissionsService,
    /// The connection that copies tables: a new one would open every file again.
    copies: RefCell<postgres::Client>,
    /// How many ledger entries came before the row under test.
    known: Cell<usize>,
    /// Editor and signer of `shared`.
    editor: Actor,
    /// Viewer of `shared`.
    viewer: Actor,
    /// In `group`, a Commenter of `shared`.
    grouped: Actor,
    /// Only what the whole workspace has: Viewer of `open`.
    plain: Actor,
    /// A guest, Viewer of `report`.
    guest: Actor,
    /// Holds a pending offer of `private`.
    heir: Actor,
    friend: Actor,
    group: GroupId,
    /// A folder in the root, holding `report` and `sub`.
    shared: ItemId,
    report: ItemId,
    /// A folder in `shared`, holding `deep`.
    sub: ItemId,
    deep: ItemId,
    /// A folder in the root nobody else has access to.
    private: ItemId,
    open: ItemId,
    memo: ItemId,
    /// Anyone with it may view `shared`, with a session opened.
    folder_link: Link,
    /// Any member with it may edit `report`.
    team_link: Link,
    invite: (InviteId, InviteLocation, ShareToken),
}

struct Link {
    id: LinkId,
    token: ShareToken,
    location: LinkLocation,
    session: ShareToken,
}

/// What each key could do: a role's rank, or 1 for allowed. A missing key is 0.
type Access = BTreeMap<String, i16>;

impl Stage {
    fn new(suffix: &str) -> Option<Self> {
        let w = World::new(suffix)?;
        let [editor, viewer, grouped, plain, heir] =
            [0xE1, 0xE2, 0xE3, 0xE4, 0xE5].map(|id| w.add_member(id));
        let guest = w.add_guest(0xE6);
        let group = w.add_group(0x61, &[&grouped]);
        let shared = w.folder(w.root, "shared");
        let report = w.file(shared, "report");
        w.add_version(report);
        let sub = w.folder(shared, "sub");
        let deep = w.file(sub, "deep");
        let private = w.folder(w.root, "private");
        let open = w.folder(w.root, "open");
        let memo = w.file(open, "memo");
        w.grant(shared, user(&editor), ShareRole::Editor, true);
        w.grant(shared, user(&viewer), ShareRole::Viewer, false);
        let team = AclSubject::Group(group);
        w.grant(shared, team, ShareRole::Commenter, false);
        w.grant(open, AclSubject::Workspace, ShareRole::Viewer, false);
        w.grant(report, user(&guest), ShareRole::Viewer, false);
        let link = |item, audience, role| {
            let (id, token) = w.link(item, &w.link_request(audience, role));
            let location = w.locate_link(&token).expect("routable link");
            let nonce = share_db::browser_nonce();
            let mut gate = w.gate(&token, &nonce);
            let visitor = share_db::identity(&plain, "plain@example.com");
            gate.visitor = Some(&visitor);
            let input = Redemption { gate, otp: None };
            let session = w.redeem(location, &input).granted().expect("session");
            Link {
                id,
                session: session.cookie().clone(),
                token: token.clone(),
                location,
            }
        };
        let folder_link = link(shared, LinkAudience::Anyone, ShareRole::Viewer);
        let team_link = link(report, LinkAudience::Workspace, ShareRole::Editor);
        let invite = {
            let id = InviteId(w.fresh());
            let request = CreateInviteRequest {
                email: String::from(FRIEND),
                role: ShareRole::Viewer,
                signer: false,
                expires_at: w.now().plus(DAY),
            };
            w.try_app(|tx| {
                w.invites
                    .create(tx, &w.owner, w.op(), report, id, &request)?;
                Ok(())
            })
            .expect("invite");
            w.try_app(|tx| w.invites.deliver(tx, id)).expect("deliver");
            let mail = w.mailer.take().pop().expect("invitation mail");
            let token = ShareToken::parse(mail.secret.expose()).expect("invitation secret");
            let location = w
                .locate(|locator| w.gateway.locate_invite(locator, &token))
                .expect("locator")
                .expect("routable invitation");
            (id, location, token)
        };
        w.try_app(|tx| {
            w.perms
                .offer_transfer(tx, &w.owner, w.op(), private, heir.actor_id)
        })
        .expect("offer");
        let store = PgDriveStore::connect(
            BlobRegion::Eu,
            w.db.app_url(),
            SecretBytes::from_slice(&[7; 32]),
            w.ledger.clone(),
        )
        .expect("blob store")
        .with_admin_connection(w.db.admin_role_url())
        .and_then(|builder: PgDriveStoreBuilder| builder.with_acl_authority(w.authority.clone()))
        .expect("acl authority");
        store
            .ensure_region_epoch(RolloutMode::Enabled, true)
            .expect("region epoch");
        // The stored original of `report`, so the gateway has a row for a link to it.
        let row =
            w.db.connect_superuser()
                .query_one(
                    "SELECT v.original, b.storage_mac \
                       FROM versions v \
                       JOIN blobs b USING (tenant_id, workspace_id) \
                      WHERE v.item_id = $1 AND b.blob_id = v.original",
                    &[&report.0],
                )
                .expect("the committed version");
        let bytes = |at: usize| <[u8; 32]>::try_from(row.get::<_, Vec<u8>>(at)).expect("32 bytes");
        store
            .upsert_document(&BlobDocumentRow {
                tenant_id: w.sc.tenant_id,
                workspace_id: w.sc.workspace_id,
                doc_id: DocumentId(report.0),
                object_version: String::from("ver-1"),
                home_region: w.sc.region,
                blob_id: BlobId::from_bytes(bytes(0)),
                storage_mac: StorageMac::from_bytes(bytes(1)),
                total_bytes: 2048,
                watermarked_tile_blob_id: None,
                watermarked_tile_storage_mac: None,
                watermarked_tile_bytes: None,
            })
            .expect("document storage row");
        let dry_authority = AclAuthority::new(w.clock.clone(), ShareOrgPolicy::default())
            .with_revocation_ledger(Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu)));
        let dry_perms = PermissionsService::new(
            Arc::new(dry_authority),
            ShareOutbox::new(w.keys.clone(), Arc::new(OsRandom)),
        );
        Some(Self {
            store,
            dry_perms,
            copies: RefCell::new(w.db.connect_superuser()),
            known: Cell::new(w.ledger.read_all().expect("ledger").len()),
            editor,
            viewer,
            grouped,
            plain,
            guest,
            heir,
            friend: share_db::actor(0xE7),
            group,
            shared,
            report,
            sub,
            deep,
            private,
            open,
            memo,
            folder_link,
            team_link,
            invite,
            w,
        })
    }

    /// What everyone can do now, read by a process that remembers nothing.
    fn access(&self) -> Access {
        let w = &self.w;
        w.cache.invalidate_workspace(w.sc);
        let items = [
            ("shared", self.shared),
            ("report", self.report),
            ("sub", self.sub),
            ("deep", self.deep),
            ("private", self.private),
            ("open", self.open),
            ("memo", self.memo),
        ];
        let people = [
            ("owner", &w.owner),
            ("editor", &self.editor),
            ("viewer", &self.viewer),
            ("grouped", &self.grouped),
            ("plain", &self.plain),
            ("guest", &self.guest),
            ("heir", &self.heir),
            ("friend", &self.friend),
        ];
        let mut access = Access::new();
        w.app(|tx| {
            for (name, who) in people {
                for (item_name, item) in items {
                    if let Ok(seen) = w.perms.get(tx, who, item) {
                        access.insert(format!("{name} role on {item_name}"), seen.role.rank());
                        access.insert(format!("{name} signs {item_name}"), seen.signer.into());
                    }
                }
            }
        });
        let links = [
            ("folder link", &self.folder_link),
            ("team link", &self.team_link),
        ];
        let plain = share_db::identity(&self.plain, "plain@example.com");
        let visitors = [("anyone", None), ("plain", Some(&plain))];
        for (link_name, link) in links {
            let see = |access: &mut Access, how: &str, cookie: &ShareToken| {
                w.app(|tx| {
                    for (item_name, item) in items {
                        for action in [ShareAction::Tile, ShareAction::Download, ShareAction::Edit]
                        {
                            let api = ShareChannel::Api;
                            let seen =
                                w.gateway
                                    .check(tx, link.location, cookie, item, action, api);
                            if seen.is_ok() {
                                let key = format!("{link_name}, {how}: {action:?} {item_name}");
                                access.insert(key, 1);
                            }
                        }
                    }
                });
            };
            see(&mut access, "old session", &link.session);
            for (visitor_name, visitor) in visitors {
                let Some(location) = w.locate_link(&link.token) else {
                    continue;
                };
                let nonce = share_db::browser_nonce();
                let mut gate = w.gate(&link.token, &nonce);
                gate.visitor = visitor;
                let input = Redemption { gate, otp: None };
                let redeemed = w.try_app(|tx| w.gateway.redeem(tx, location, &input));
                if let Some(session) = redeemed.ok().and_then(|gate| gate.granted()) {
                    access.insert(format!("{link_name} opens for {visitor_name}"), 1);
                    see(&mut access, visitor_name, session.cookie());
                }
            }
        }
        // Taking up the invitation and the offer, rolled back.
        let rolled_back = || DriveError::new(DriveErrorCode::Conflict);
        let mut invited = false;
        let _ = w.try_app(|tx| {
            let (_, location, token) = &self.invite;
            let identity = share_db::identity(&self.friend, FRIEND);
            invited = w
                .invites
                .accept(tx, w.op(), *location, &identity, token)
                .is_ok();
            Err::<(), _>(rolled_back())
        });
        access.insert(
            String::from("friend accepts the invitation"),
            invited.into(),
        );
        let mut offered = false;
        let _ = w.try_app(|tx| {
            offered = self
                .dry_perms
                .accept_transfer(tx, &self.heir, w.op(), self.private)
                .is_ok();
            Err::<(), _>(rolled_back())
        });
        access.insert(String::from("heir accepts the offer"), offered.into());
        // Both moved the epoch before they were rolled back.
        w.cache.invalidate_workspace(w.sc);
        access
    }

    fn ungrant(&self, item: ItemId, subject: AclSubject) {
        let w = &self.w;
        w.try_app(|tx| w.perms.delete(tx, &w.owner, w.op(), item, subject))
            .expect("remove a grant");
    }

    fn put_member(&self, who: &Actor, standing: Standing, active: bool, ends: Option<u64>) {
        let w = &self.w;
        let row = MemberRow {
            standing,
            active,
            expires_at: ends.map(|secs| -> UnixTime { w.now().plus(secs) }),
        };
        w.admin(|tx| IdentityFence::put_member(tx, &w.authority, who.actor_id, row));
    }

    fn patch(&self, item: ItemId, link: &Link, request: PatchLinkRequest) {
        let w = &self.w;
        w.try_app(|tx| w.links.patch(tx, &w.owner, w.op(), item, link.id, &request))
            .expect("patch a link");
    }

    fn move_to(&self, item: ItemId, destination: ItemId) {
        let w = &self.w;
        let revision: i64 =
            w.db.connect_superuser()
                .query_one(
                    "SELECT revision FROM drive_items WHERE item_id = $1",
                    &[&item.0],
                )
                .expect("the item's revision")
                .get(0);
        let command = MoveItem {
            actor_id: w.owner.actor_id,
            op_id: w.op(),
            item_id: item,
            destination_id: destination,
            expected_revision: Revision(revision),
        };
        w.try_app(|tx| w.tree.move_item(tx, command)).expect("move");
    }

    fn trash(&self, item: ItemId) {
        let w = &self.w;
        let command = Trash {
            actor_id: w.owner.actor_id,
            op_id: w.op(),
            item_id: item,
        };
        w.try_app(|tx| w.tree.trash(tx, command)).expect("trash");
    }

    /// The Trash service as it runs `later` seconds from now.
    fn trash_service(&self, later: u64) -> DriveTrashService {
        let w = &self.w;
        DriveTrashService::new(
            w.authority.clone(),
            Arc::new(InMemoryRetentionHolds::new()),
            Arc::new(ManualClock::new(w.now().plus(later))),
            Arc::new(OsRandom),
            WorkspaceBlobKeys::derive_from_regional_root(
                w.sc.region,
                w.sc.tenant_id,
                w.sc.workspace_id,
                &SecretBytes::from_slice(&[7; 32]),
            )
            .expect("workspace keys"),
        )
    }

    fn take_out_of_trash(&self, item: ItemId, into: Option<ItemId>) {
        let w = &self.w;
        let command = RestoreItem {
            actor_id: w.owner.actor_id,
            op_id: w.op(),
            item_id: item,
            target_parent_id: into,
        };
        let service = self.trash_service(0);
        w.try_app(|tx| service.restore(tx, command))
            .expect("take out of the Trash");
    }

    /// The sweeper, once the 30 days are over.
    fn purge(&self, items: usize) {
        let w = &self.w;
        let service = self.trash_service(31 * DAY);
        let report = w
            .purge(|tx| service.purge_due(tx, w.op()))
            .expect("purge what is due");
        assert_eq!(report.purged_items, items);
    }

    /// The ledger entries of the row under test.
    fn ledger(&self) -> Vec<RevocationLedgerEntry> {
        self.w.ledger.read_all().expect("ledger")[self.known.get()..].to_vec()
    }

    fn fence(&self) -> usize {
        self.store
            .fence_unreconciled_workspaces(&self.ledger())
            .expect("fence")
    }

    fn reconcile(&self) {
        let owner = self.w.owner.actor_id;
        self.store
            .reconcile_revocations_and_rotate_epoch(&self.ledger(), owner, self.w.now())
            .expect("reconcile");
    }

    /// Copy every table, as a backup does. Two are kept: `start`, the workspace as it was
    /// set up, and `backup`, the one a row restores.
    fn backup(&self, name: &str) {
        let mut client = self.copies.borrow_mut();
        let mut script = format!("BEGIN; CREATE SCHEMA IF NOT EXISTS {name};");
        for (table, _) in tables(&mut client) {
            script += &format!(
                "CREATE TABLE IF NOT EXISTS {name}.{table} AS TABLE public.{table} WITH NO DATA; \
                 DELETE FROM {name}.{table}; \
                 INSERT INTO {name}.{table} TABLE public.{table};"
            );
        }
        client
            .batch_execute(&format!("{script} COMMIT;"))
            .expect("backup");
    }

    /// Put every table back. The revocation ledger is not in the database.
    fn restore(&self, name: &str) {
        let mut client = self.copies.borrow_mut();
        let mut script = String::from("BEGIN; SET LOCAL session_replication_role = replica;");
        for (table, columns) in tables(&mut client) {
            script += &format!(
                "DELETE FROM public.{table}; \
                 INSERT INTO public.{table} ({columns}) OVERRIDING SYSTEM VALUE \
                 SELECT {columns} FROM {name}.{table};"
            );
        }
        client
            .batch_execute(&format!("{script} COMMIT;"))
            .expect("restore");
        // The epoch went back too, and a restarted process remembers no decision.
        self.w.cache.invalidate_workspace(self.w.sc);
    }
}

/// Every table, with the columns a restore fills in: a generated one is computed again.
fn tables(client: &mut postgres::Client) -> Vec<(String, String)> {
    client
        .query(
            "SELECT quote_ident(c.relname), \
                    string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum) \
               FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
                AND a.attnum > 0 AND NOT a.attisdropped AND a.attgenerated = '' \
              GROUP BY c.relname ORDER BY 1",
            &[],
        )
        .expect("tables")
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

fn user(who: &Actor) -> AclSubject {
    AclSubject::User(who.actor_id)
}

/// The names of [`AclRevocation`]'s variants. A new variant does not compile here until it
/// is named; add it to [`KINDS`] and give it a row in [`OPS`].
fn kind(revocation: AclRevocation) -> &'static str {
    match revocation {
        AclRevocation::Grant { .. } => "Grant",
        AclRevocation::Restricted { .. } => "Restricted",
        AclRevocation::OwnerTransferred { .. } => "OwnerTransferred",
        AclRevocation::GroupRemoved { .. } => "GroupRemoved",
        AclRevocation::GroupMemberRemoved { .. } => "GroupMemberRemoved",
        AclRevocation::MemberRemoved { .. } => "MemberRemoved",
        AclRevocation::MemberDeactivated { .. } => "MemberDeactivated",
        AclRevocation::MemberToGuest { .. } => "MemberToGuest",
        AclRevocation::MemberEnds { .. } => "MemberEnds",
        AclRevocation::CeilingLowered { .. } => "CeilingLowered",
        AclRevocation::Moved { .. } => "Moved",
        AclRevocation::Trashed { .. } => "Trashed",
        AclRevocation::Purged { .. } => "Purged",
        AclRevocation::LinkRevoked { .. } => "LinkRevoked",
        AclRevocation::LinkChanged { .. } => "LinkChanged",
        AclRevocation::InviteCancelled { .. } => "InviteCancelled",
        AclRevocation::TransferWithdrawn { .. } => "TransferWithdrawn",
        AclRevocation::LinkLockout { .. } => "LinkLockout",
        AclRevocation::LinkCeiling { .. } => "LinkCeiling",
    }
}

/// Entries that keep a count, not access: no row of [`OPS`] takes access away with them.
/// `a_restore_keeps_passcode_lockouts_and_the_link_ceiling` covers them.
const COUNTER_KINDS: [&str; 2] = ["LinkLockout", "LinkCeiling"];

const KINDS: [&str; 17] = [
    "Grant",
    "Restricted",
    "OwnerTransferred",
    "GroupRemoved",
    "GroupMemberRemoved",
    "MemberRemoved",
    "MemberDeactivated",
    "MemberToGuest",
    "MemberEnds",
    "CeilingLowered",
    "Moved",
    "Trashed",
    "Purged",
    "LinkRevoked",
    "LinkChanged",
    "InviteCancelled",
    "TransferWithdrawn",
];

/// One way to take access away.
struct Op {
    name: &'static str,
    /// Before the backup.
    first: fn(&Stage),
    /// After the backup.
    run: fn(&Stage),
    /// What the ledger says about it, in order. `blob` is an entry of the blob gateway.
    ledger: &'static [&'static str],
    /// What an owner may do after the reconcile that must not open anything to the others.
    then: fn(&Stage),
    /// The access was already gone at the backup, so neither `run` nor the bare restore
    /// changes it. Only `then` could bring it back.
    gone_before: bool,
}

const fn op(name: &'static str, ledger: &'static [&'static str], run: fn(&Stage)) -> Op {
    Op {
        name,
        first: |_| {},
        run,
        ledger,
        then: |_| {},
        gone_before: false,
    }
}

const OPS: &[Op] = &[
    // Grants.
    op("grant removed", &["Grant"], |s| {
        s.ungrant(s.shared, user(&s.viewer))
    }),
    op("group's grant removed", &["Grant"], |s| {
        s.ungrant(s.shared, AclSubject::Group(s.group))
    }),
    op("workspace's grant removed", &["Grant"], |s| {
        s.ungrant(s.open, AclSubject::Workspace)
    }),
    op("role lowered", &["Grant"], |s| {
        s.w.grant(s.shared, user(&s.editor), ShareRole::Viewer, true)
    }),
    op("signing right taken away", &["Grant"], |s| {
        s.w.grant(s.shared, user(&s.editor), ShareRole::Editor, false)
    }),
    op("inheritance broken", &["Restricted"], |s| {
        let w = &s.w;
        let boundary = AccessBoundary::Restricted;
        w.try_app(|tx| w.perms.set_boundary(tx, &w.owner, w.op(), s.sub, boundary))
            .expect("restrict");
    }),
    // Ownership.
    op("ownership changed", &["OwnerTransferred"], |s| {
        let w = &s.w;
        w.try_app(|tx| w.perms.accept_transfer(tx, &s.heir, w.op(), s.private))
            .expect("accept");
    }),
    op("ownership offer withdrawn", &["TransferWithdrawn"], |s| {
        let w = &s.w;
        w.try_app(|tx| w.perms.cancel_transfer(tx, &w.owner, w.op(), s.private))
            .expect("withdraw");
    }),
    op("ownership offer replaced", &["TransferWithdrawn"], |s| {
        let w = &s.w;
        let other = s.plain.actor_id;
        w.try_app(|tx| {
            w.perms
                .offer_transfer(tx, &w.owner, w.op(), s.private, other)
        })
        .expect("offer to someone else");
    }),
    // Invitations.
    op("invitation cancelled", &["InviteCancelled"], |s| {
        let w = &s.w;
        let id = s.invite.0;
        w.try_app(|tx| w.invites.cancel(tx, &w.owner, w.op(), s.report, id))
            .expect("cancel");
    }),
    op(
        "invitation used, then its access removed",
        &["Grant"],
        |s| {
            let w = &s.w;
            let (_, location, token) = &s.invite;
            let identity = share_db::identity(&s.friend, FRIEND);
            w.try_app(|tx| w.invites.accept(tx, w.op(), *location, &identity, token))
                .expect("accept");
            s.ungrant(s.report, user(&s.friend));
        },
    ),
    // Links.
    op("link revoked", &["LinkRevoked"], |s| {
        let w = &s.w;
        let link = s.folder_link.id;
        w.try_app(|tx| w.links.revoke(tx, &w.owner, w.op(), s.shared, link))
            .expect("revoke");
    }),
    op("link revoked by the blob gateway", &["blob"], |s| {
        let w = &s.w;
        let scope = RlsScope {
            tenant_id: w.sc.tenant_id,
            workspace_id: w.sc.workspace_id,
            region: w.sc.region,
        };
        let (doc, link) = (DocumentId(s.report.0), link_subject(s.team_link.id));
        s.store
            .revoke_subject_locked(&scope, doc, &link, w.owner.actor_id, w.now())
            .expect("revoke");
    }),
    op("link secret rotated", &["LinkChanged"], |s| {
        let request = PatchLinkRequest {
            rotate_secret: true,
            ..PatchLinkRequest::default()
        };
        s.patch(s.shared, &s.folder_link, request);
    }),
    op(
        "link end date brought forward, and passed",
        &["LinkChanged"],
        |s| {
            let request = PatchLinkRequest {
                expires_at: Some(s.w.now().plus(60)),
                ..PatchLinkRequest::default()
            };
            s.patch(s.shared, &s.folder_link, request);
            s.w.clock.advance(120);
        },
    ),
    op("link given a passcode", &["LinkChanged"], |s| {
        let request = PatchLinkRequest {
            passcode: Some(Some(String::from("correct horse battery"))),
            ..PatchLinkRequest::default()
        };
        s.patch(s.shared, &s.folder_link, request);
    }),
    op("link asks for a one-time code", &["LinkChanged"], |s| {
        let request = PatchLinkRequest {
            otp_required: Some(true),
            ..PatchLinkRequest::default()
        };
        s.patch(s.shared, &s.folder_link, request);
    }),
    op("link downloads turned off", &["LinkChanged"], |s| {
        let request = PatchLinkRequest {
            tiles_only: Some(true),
            ..PatchLinkRequest::default()
        };
        s.patch(s.shared, &s.folder_link, request);
    }),
    op("link audience narrowed", &["LinkChanged"], |s| {
        let request = PatchLinkRequest {
            audience: Some(LinkAudience::Restricted),
            ..PatchLinkRequest::default()
        };
        s.patch(s.shared, &s.folder_link, request);
    }),
    op("link role lowered", &["LinkChanged"], |s| {
        let request = PatchLinkRequest {
            role: Some(ShareRole::Viewer),
            ..PatchLinkRequest::default()
        };
        s.patch(s.report, &s.team_link, request);
    }),
    // Members and groups.
    op("member removed", &["MemberRemoved"], |s| {
        let w = &s.w;
        w.admin(|tx| IdentityFence::remove_member(tx, &w.authority, s.viewer.actor_id));
    }),
    op("account suspended", &["MemberDeactivated"], |s| {
        s.put_member(&s.viewer, Standing::Member, false, None)
    }),
    op("member made a guest", &["MemberToGuest"], |s| {
        s.put_member(&s.plain, Standing::Guest, true, None)
    }),
    op("member's end date set, and passed", &["MemberEnds"], |s| {
        s.put_member(&s.viewer, Standing::Member, true, Some(60));
        s.w.clock.advance(120);
    }),
    Op {
        first: |s| s.put_member(&s.viewer, Standing::Member, true, Some(DAY)),
        ..op(
            "member's end date brought forward, and passed",
            &["MemberEnds"],
            |s| {
                s.put_member(&s.viewer, Standing::Member, true, Some(60));
                s.w.clock.advance(120);
            },
        )
    },
    op(
        "member made a guest with an end date, and it passed",
        &["MemberToGuest", "MemberEnds"],
        |s| {
            s.put_member(&s.viewer, Standing::Guest, true, Some(60));
            s.w.clock.advance(120);
        },
    ),
    op("group removed", &["GroupRemoved"], |s| {
        let w = &s.w;
        w.admin(|tx| IdentityFence::remove_group(tx, &w.authority, s.group));
    }),
    op(
        "member taken out of a group",
        &["GroupMemberRemoved"],
        |s| {
            let w = &s.w;
            let who = s.grouped.actor_id;
            w.admin(|tx| IdentityFence::remove_group_member(tx, &w.authority, s.group, who));
        },
    ),
    // The organization.
    op("permission ceiling lowered", &["CeilingLowered"], |s| {
        s.w.set_ceiling(Permissions::READ)
    }),
    op("permission ceiling closed", &["CeilingLowered"], |s| {
        s.w.set_ceiling(Permissions::NONE)
    }),
    // Items.
    op("file moved out of a shared folder", &["Moved"], |s| {
        s.move_to(s.report, s.private)
    }),
    op("folder moved out of a shared folder", &["Moved"], |s| {
        s.move_to(s.sub, s.w.root)
    }),
    op(
        "moved into a folder newer than the backup",
        &["Moved"],
        |s| {
            let folder = s.w.folder(s.w.root, "new");
            s.move_to(s.sub, folder);
        },
    ),
    op(
        "moved twice, by way of a folder newer than the backup",
        &["Moved", "Moved"],
        |s| {
            let folder = s.w.folder(s.w.root, "new");
            s.move_to(s.sub, folder);
            s.move_to(s.sub, s.private);
        },
    ),
    op(
        "moved out, then the old folder trashed",
        &["Moved", "Trashed"],
        |s| {
            let folder = s.w.folder(s.w.root, "new");
            s.move_to(s.sub, folder);
            s.trash(s.shared);
        },
    ),
    op("file trashed", &["Trashed"], |s| s.trash(s.report)),
    op("folder trashed", &["Trashed"], |s| s.trash(s.shared)),
    Op {
        // Reconciled, it is in the Trash again, under its new folder.
        then: |s| s.take_out_of_trash(s.sub, None),
        ..op(
            "trashed, then taken out into another folder",
            &["Trashed", "Moved"],
            |s| {
                s.trash(s.sub);
                s.take_out_of_trash(s.sub, Some(s.private));
            },
        )
    },
    Op {
        then: |s| s.take_out_of_trash(s.report, None),
        ..op("file deleted permanently", &["Trashed", "Purged"], |s| {
            s.trash(s.report);
            s.purge(1);
        })
    },
    Op {
        then: |s| s.take_out_of_trash(s.shared, None),
        ..op(
            "folder deleted permanently",
            &["Trashed", "Purged"],
            |s| {
                s.trash(s.shared);
                s.purge(4);
            },
        )
    },
    Op {
        first: |s| s.trash(s.report),
        then: |s| s.take_out_of_trash(s.report, None),
        gone_before: true,
        ..op(
            "deleted permanently, in the Trash at the backup",
            &["Purged"],
            |s| s.purge(1),
        )
    },
    Op {
        then: |s| s.take_out_of_trash(s.report, None),
        ..op(
            "deleted permanently in a folder newer than the backup",
            &["Moved", "Trashed", "Purged"],
            |s| {
                let folder = s.w.folder(s.w.root, "new");
                s.move_to(s.report, folder);
                s.trash(folder);
                s.purge(2);
            },
        )
    },
];

/// What `now` allows beyond `before`.
fn more(now: &Access, before: &Access) -> Vec<String> {
    now.iter()
        .filter(|(key, value)| **value > before.get(*key).copied().unwrap_or(0))
        .map(|(key, value)| format!("{key} ({value})"))
        .collect()
}

/// One row, from backup to reconcile, on a workspace as it was set up. Returns the kinds of ledger entries it wrote.
fn check(s: &Stage, op: &Op) -> Vec<&'static str> {
    s.restore("start");
    (op.first)(s);
    s.known.set(s.known.get() + s.ledger().len());
    let full = s.access();
    s.backup("backup");
    (op.run)(s);
    let before = s.access();
    let kinds: Vec<&'static str> = s
        .ledger()
        .iter()
        .map(|entry| entry.acl.map_or("blob", kind))
        .collect();

    s.restore("backup");
    let bare = more(&s.access(), &before);
    let fenced_now = s.fence();
    let fenced = s.access();
    s.reconcile();
    let after = s.access();
    assert_eq!(more(&after, &before), [""; 0], "after the reconcile");
    assert_eq!(kinds, op.ledger, "ledger entries");
    assert_eq!(fenced_now, 1, "startup fences the workspace");
    assert!(
        fenced.values().all(|value| *value == 0),
        "a fenced workspace opens something: {fenced:#?}"
    );
    // The row means something: it took access away, and only the reconcile kept it so.
    assert_eq!(more(&full, &before).is_empty(), op.gone_before);
    assert_eq!(bare.is_empty(), op.gone_before);
    // The owner keeps what they had. A trashed item is in the Trash again.
    if !op.ledger.contains(&"Trashed") {
        let owned = |access: &Access| -> Vec<(String, i16)> {
            access
                .iter()
                .filter(|(key, _)| key.starts_with("owner role"))
                .map(|(key, value)| (key.clone(), *value))
                .collect()
        };
        assert_eq!(owned(&after), owned(&before), "the owner's own access");
    }
    s.reconcile();
    assert_eq!(s.fence(), 0, "nothing left to apply");
    assert_eq!(s.access(), after, "a second reconcile changes nothing");

    (op.then)(s);
    let mut last = s.access();
    last.retain(|key, _| !key.starts_with("owner "));
    assert_eq!(more(&last, &before), [""; 0], "after the owner's next step");
    kinds
}

/// The rows are shared out to a few databases, side by side.
#[test]
fn no_one_has_more_access_after_a_restore() {
    if share_db::base_database_url().is_none() {
        return;
    }
    let next = AtomicUsize::new(0);
    let work = &|worker: usize| {
        let s = Stage::new(&format!("access{worker}")).expect("PostgreSQL");
        s.backup("start");
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::SeqCst);
            let Some(op) = OPS.get(index) else {
                return done;
            };
            let result = catch_unwind(AssertUnwindSafe(|| check(&s, op))).map_err(|panic| {
                panic
                    .downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_else(|| String::from("failed"))
            });
            done.push((op.name, result));
        }
    };
    let results: Vec<_> = std::thread::scope(|scope| {
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let workers: Vec<_> = (0..cores.clamp(4, 6))
            .map(|worker| scope.spawn(move || work(worker)))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("worker"))
            .collect()
    });
    let failed: String = results
        .iter()
        .filter_map(|(name, result)| Some(format!("\n- {name}: {}", result.as_ref().err()?)))
        .collect();
    assert!(failed.is_empty(), "rows that failed:{failed}");
    let seen: BTreeSet<&str> = results
        .into_iter()
        .flat_map(|(_, result)| result.unwrap_or_default())
        .filter(|kind| *kind != "blob")
        .collect();
    assert_eq!(
        seen,
        BTreeSet::from(KINDS),
        "every kind of ledger entry has a row in OPS"
    );
}

/// Why a caller of a write is accounted for.
enum Why {
    /// It can take access away: the rows of [`OPS`] that make it do so.
    Rows(&'static [&'static str]),
    /// It takes nothing away that a restore would give back.
    No(&'static str),
}
use Why::{No, Rows};

const RECONCILE: Why = No("the reconcile itself");
const COUNTS: Why = No("counts bytes");
const EPOCH: Why = No("moves the epoch; the change itself is another write");
const PASSES_ON: Why = No("passes it on to its own callers");
const LINK_PATCHES: Why = Rows(&[
    "link secret rotated",
    "link end date brought forward, and passed",
    "link given a passcode",
    "link asks for a one-time code",
    "link downloads turned off",
    "link audience narrowed",
    "link role lowered",
]);

/// The tables access is decided from.
const ACCESS_TABLES: [&str; 12] = [
    "workspaces",
    "workspace_members",
    "workspace_groups",
    "group_members",
    "acl_entries",
    "share_links",
    "link_sessions",
    "invites",
    "ownership_transfers",
    "drive_items",
    "item_ancestors",
    "drive_access_grants",
];

/// A function that writes and its callers, as `file::function`.
type Write = (&'static str, &'static [(&'static str, Why)]);

/// Every function in `src` with an `UPDATE`, `DELETE` or `TRUNCATE` of an access table, or
/// that only passes one on, and everything that calls it. An `INSERT` is not here: a new
/// row takes nothing away.
const WRITES: &[Write] = &[
    // Sharing.
    (
        "drive/pg/share.rs::acl_upsert_entry",
        &[
            (
                "drive/acl.rs::put",
                Rows(&["role lowered", "signing right taken away"]),
            ),
            ("drive/invites.rs::accept", No("keeps the higher role")),
            ("drive/gateway/pg_store.rs::redo_acl", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::acl_delete_entry",
        &[
            (
                "drive/acl.rs::delete",
                Rows(&[
                    "grant removed",
                    "group's grant removed",
                    "workspace's grant removed",
                    "invitation used, then its access removed",
                ]),
            ),
            ("drive/gateway/pg_store.rs::redo_acl", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::acl_set_boundary",
        &[
            ("drive/acl.rs::set_boundary", Rows(&["inheritance broken"])),
            ("drive/gateway/pg_store.rs::redo_acl", RECONCILE),
            ("drive/gateway/pg_store.rs::redo_move", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::acl_set_owner",
        &[
            (
                "drive/acl.rs::accept_transfer",
                Rows(&["ownership changed"]),
            ),
            ("drive/gateway/pg_store.rs::redo_acl", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::transfer_delete",
        &[
            (
                "drive/acl.rs::cancel_transfer",
                Rows(&["ownership offer withdrawn"]),
            ),
            (
                "drive/acl.rs::offer_transfer",
                Rows(&["ownership offer replaced"]),
            ),
            (
                "drive/pg/share.rs::transfer_put",
                No("its one caller, offer_transfer, deletes the old offer itself first"),
            ),
            ("drive/gateway/pg_store.rs::redo_acl", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::transfer_take",
        &[(
            "drive/acl.rs::accept_transfer",
            Rows(&["ownership changed"]),
        )],
    ),
    (
        "drive/pg/share.rs::transfers_delete_all",
        &[("drive/gateway/pg_store.rs::reconcile_workspace", RECONCILE)],
    ),
    (
        "drive/pg/share.rs::invite_mark_revoked",
        &[
            ("drive/invites.rs::cancel", Rows(&["invitation cancelled"])),
            ("drive/gateway/pg_store.rs::redo_acl", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::invite_mark_accepted",
        &[(
            "drive/invites.rs::accept",
            Rows(&["invitation used, then its access removed"]),
        )],
    ),
    (
        "drive/pg/share.rs::invite_set_token",
        &[(
            "drive/invites.rs::deliver",
            No("mails the secret; the reconcile cancels every pending invitation"),
        )],
    ),
    (
        "drive/pg/share.rs::invites_cancel_pending",
        &[("drive/gateway/pg_store.rs::reconcile_workspace", RECONCILE)],
    ),
    (
        "drive/pg/share.rs::link_update",
        &[
            ("drive/links.rs::patch", LINK_PATCHES),
            ("drive/links.rs::revoke", Rows(&["link revoked"])),
        ],
    ),
    (
        "drive/pg/share.rs::sessions_revoke",
        &[
            ("drive/links.rs::patch", LINK_PATCHES),
            ("drive/links.rs::revoke", Rows(&["link revoked"])),
        ],
    ),
    // Members, groups and the organization.
    (
        "drive/pg/share.rs::acl_put_member",
        &[
            (
                "drive/acl.rs::put_member",
                Rows(&[
                    "account suspended",
                    "member made a guest",
                    "member's end date set, and passed",
                    "member's end date brought forward, and passed",
                    "member made a guest with an end date, and it passed",
                ]),
            ),
            ("drive/gateway/pg_store.rs::redo_identity", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::acl_remove_member",
        &[
            ("drive/acl.rs::remove_member", Rows(&["member removed"])),
            ("drive/gateway/pg_store.rs::redo_identity", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::acl_remove_group",
        &[
            ("drive/acl.rs::remove_group", Rows(&["group removed"])),
            ("drive/gateway/pg_store.rs::redo_identity", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::acl_remove_group_member",
        &[
            (
                "drive/acl.rs::remove_group_member",
                Rows(&["member taken out of a group"]),
            ),
            ("drive/gateway/pg_store.rs::redo_identity", RECONCILE),
        ],
    ),
    (
        "drive/pg/share.rs::ceiling_narrow",
        &[("drive/gateway/pg_store.rs::redo_identity", RECONCILE)],
    ),
    (
        "storage/pg.rs::set_workspace_policy",
        &[(
            "storage/pg.rs::set_workspace_policy",
            Rows(&["permission ceiling lowered", "permission ceiling closed"]),
        )],
    ),
    // Items.
    (
        "drive/pg.rs::move_subtree_fenced",
        &[
            ("drive/pg.rs::move_subtree_closure", PASSES_ON),
            ("drive/gateway/pg_store.rs::redo_move", RECONCILE),
        ],
    ),
    (
        "drive/pg.rs::move_subtree_closure",
        &[
            (
                "drive/tree.rs::move_item",
                Rows(&[
                    "file moved out of a shared folder",
                    "folder moved out of a shared folder",
                    "moved into a folder newer than the backup",
                    "moved twice, by way of a folder newer than the backup",
                    "moved out, then the old folder trashed",
                ]),
            ),
            (
                "drive/trash.rs::restore",
                Rows(&["trashed, then taken out into another folder"]),
            ),
            ("drive/pg.rs::reparent_subtree_for_purge", PASSES_ON),
        ],
    ),
    (
        "drive/pg.rs::reparent_subtree_for_purge",
        &[(
            "drive/trash.rs::purge_due",
            No(
                "tested by a_trashed_item_kept_by_a_purge_does_not_go_back_to_its_folder: \
                the item is in the Trash before and after",
            ),
        )],
    ),
    (
        "drive/pg.rs::mark_item_trashed",
        &[
            (
                "drive/tree.rs::trash",
                Rows(&["file trashed", "folder trashed"]),
            ),
            ("drive/gateway/pg_store.rs::redo_trash", RECONCILE),
        ],
    ),
    (
        "drive/pg.rs::clear_item_trashed",
        &[("drive/trash.rs::restore", No("gives access back"))],
    ),
    (
        "drive/pg.rs::purge_items_cascade",
        &[(
            "drive/trash.rs::purge_due",
            Rows(&[
                "file deleted permanently",
                "folder deleted permanently",
                "deleted permanently, in the Trash at the backup",
                "deleted permanently in a folder newer than the backup",
            ]),
        )],
    ),
    (
        "drive/pg.rs::insert_version_and_advance_head",
        &[("drive/blobs.rs::finalize_version", No("new content"))],
    ),
    (
        "drive/pg.rs::rename_item",
        &[("drive/tree.rs::rename_item", No("a name"))],
    ),
    (
        "drive/pg.rs::set_legal_hold",
        &[("drive/trash.rs::set_legal_hold", No("stops a purge"))],
    ),
    // The blob gateway. The ACL decides; its rows follow it.
    (
        "drive/gateway/pg_store.rs::revoke_link_tx",
        &[
            (
                "drive/gateway/pg_store.rs::revoke_subject_locked",
                Rows(&["link revoked by the blob gateway"]),
            ),
            ("drive/gateway/pg_store.rs::reconcile_workspace", RECONCILE),
        ],
    ),
    (
        "drive/gateway/pg_store.rs::revoke_subject_locked",
        &[(
            "drive/gateway/authorize_blob.rs::revoke_subject",
            Rows(&["link revoked by the blob gateway"]),
        )],
    ),
    (
        "drive/gateway/pg_store.rs::revoke_row_tx",
        &[
            (
                "drive/gateway/pg_store.rs::reconcile_standalone_entry",
                RECONCILE,
            ),
            ("drive/gateway/pg_store.rs::reconcile_workspace", RECONCILE),
        ],
    ),
    (
        "drive/gateway/pg_store.rs::reconcile_workspace",
        &[(
            "drive/gateway/pg_store.rs::reconcile_revocations_and_rotate_epoch",
            RECONCILE,
        )],
    ),
    ("drive/gateway/pg_store.rs::upsert_access_grant", &[]),
    (
        "drive/pg/share.rs::blob_access_project",
        &[(
            "drive/share_blob.rs::project_blob_access",
            No("copies what the ACL decides"),
        )],
    ),
    // Counters and the epoch.
    (
        "drive/pg.rs::bump_acl_epoch",
        &[
            ("drive/acl.rs::bump_epoch", EPOCH),
            ("drive/acl.rs::put_group", EPOCH),
            ("drive/acl.rs::put_group_member", EPOCH),
            ("drive/acl.rs::put_member", EPOCH),
            ("drive/acl.rs::remove_group", EPOCH),
            ("drive/acl.rs::remove_group_member", EPOCH),
            ("drive/acl.rs::remove_member", EPOCH),
            ("drive/pg.rs::move_subtree_closure", EPOCH),
            ("drive/trash.rs::restore", EPOCH),
            ("drive/tree.rs::trash", EPOCH),
        ],
    ),
    (
        "drive/pg.rs::adjust_workspace_counters",
        &[
            ("drive/blobs.rs::finalize_version", COUNTS),
            ("drive/pg.rs::delete_deleting_blob_and_free_used", COUNTS),
            ("drive/pg.rs::purge_items_cascade", COUNTS),
            ("drive/pg.rs::reap_expired_uploads", COUNTS),
        ],
    ),
    (
        "drive/pg.rs::reconcile_workspace_counters",
        &[("drive/quota.rs::reconcile_counters", COUNTS)],
    ),
    (
        "drive/pg.rs::set_workspace_quota",
        &[("drive/quota.rs::set_quota_bytes", COUNTS)],
    ),
    (
        "drive/pg.rs::try_reserve_quota",
        &[
            ("drive/quota.rs::extend_reservation", COUNTS),
            ("drive/quota.rs::reserve_upload", COUNTS),
        ],
    ),
];

/// The same for the functions of the migrations, and the one-off statements in them.
const SQL_WRITES: &[(&str, &str)] = &[
    (
        "0605_storage.sql::workspaces_epoch_fences_gateway",
        "ends gateway grants when the epoch moves",
    ),
    (
        "0605_storage.sql::(statement)",
        "fills in the encryption mode when it is applied",
    ),
    (
        "0606_quarantine_audit.sql::quarantine_publish",
        "counts bytes",
    ),
    (
        "0606_quarantine_audit.sql::quarantine_register_tile",
        "counts bytes",
    ),
    (
        "0607_restore_reconcile_fence.sql::drive_reconcile_fence",
        "the restore fence",
    ),
    (
        "0607_restore_reconcile_fence.sql::drive_reconcile_lift",
        "the restore fence",
    ),
];

/// Whether a line of SQL updates, deletes from or truncates an access table. `inserting` is
/// the table of the `INSERT` it may belong to, for `ON CONFLICT DO UPDATE`.
fn writes_access_table(line: &str, inserting: &mut Option<String>) -> bool {
    let word = |rest: &str| -> String {
        rest.trim_start()
            .trim_start_matches("ONLY ")
            .trim_start_matches("public.")
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect()
    };
    if let Some((_, rest)) = line.split_once("INSERT INTO ") {
        *inserting = Some(word(rest));
    }
    let is_access = |table: &str| ACCESS_TABLES.contains(&table);
    (line.contains("DO UPDATE") && inserting.as_deref().is_some_and(is_access))
        || ["UPDATE ", "DELETE FROM ", "TRUNCATE ", "TRUNCATE TABLE "]
            .iter()
            .any(|verb| {
                line.match_indices(verb)
                    .any(|(at, _)| is_access(&word(&line[at + verb.len()..])))
            })
}

/// The name of the function a line of Rust declares.
fn declared(line: &str) -> Option<String> {
    let mut rest = line;
    for prefix in [
        "pub(crate) ",
        "pub(super) ",
        "pub ",
        "const ",
        "async ",
        "unsafe ",
    ] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest);
    }
    let name: String = rest
        .strip_prefix("fn ")?
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    Some(name)
}

fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source folder") {
        let path = entry.expect("source entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The code lines of `src`, each with the file and function it is in, without tests.
fn source_lines() -> Vec<(String, String)> {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut lines = Vec::new();
    for path in files {
        let file = path
            .strip_prefix(&src)
            .expect("inside src")
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&path)
            .expect("source file")
            .replace("\r\n", "\n");
        let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
        let mut function = String::from("(module)");
        for line in code.lines().map(str::trim) {
            if line.starts_with("//") {
                continue;
            }
            if let Some(name) = declared(line) {
                function = name;
            }
            lines.push((format!("{file}::{function}"), String::from(line)));
        }
    }
    lines
}

#[test]
fn every_write_to_an_access_table_is_accounted_for() {
    let lines = source_lines();
    let mut found: BTreeSet<&str> = BTreeSet::new();
    let (mut inserting, mut current) = (None, "");
    for (at, line) in &lines {
        if at != current {
            (inserting, current) = (None, at);
        }
        if writes_access_table(line, &mut inserting) {
            found.insert(at);
        }
    }
    let listed: BTreeSet<&str> = WRITES.iter().map(|(write, _)| *write).collect();
    let unlisted: Vec<_> = found.difference(&listed).collect();
    assert!(
        unlisted.is_empty(),
        "these change a table access is decided from; if they can take access away, ledger \
         it, add a row to OPS, and list them in WRITES: {unlisted:#?}"
    );

    let rows: BTreeSet<&str> = OPS.iter().map(|op| op.name).collect();
    assert_eq!(rows.len(), OPS.len(), "row names are unique");
    let mut used = BTreeSet::new();
    for (write, callers) in WRITES {
        let (_, name) = write.split_once("::").expect("file::function");
        let calls_it = |line: &str| {
            [".", "::"]
                .iter()
                .any(|dot| line.contains(&format!("{dot}{name}(")))
        };
        let mut calls: BTreeSet<&str> = lines
            .iter()
            .filter(|(at, line)| at != write && declared(line).is_none() && calls_it(line))
            .map(|(at, _)| at.as_str())
            .collect();
        // A public entry point is listed as its own caller.
        if callers.iter().any(|(caller, _)| caller == write) {
            calls.insert(write);
        }
        let expected: BTreeSet<&str> = callers.iter().map(|(caller, _)| *caller).collect();
        assert_eq!(
            calls, expected,
            "the callers of {write} changed; if a new one can take access away, ledger it \
             and add a row to OPS"
        );
        for (caller, why) in *callers {
            match why {
                Rows(names) => {
                    for name in *names {
                        assert!(rows.contains(name), "{caller}: no row named {name}");
                        used.insert(*name);
                    }
                }
                No(reason) => assert!(!reason.is_empty(), "{caller}"),
            }
        }
    }
    assert_eq!(used, rows, "every row belongs to a write");
}

#[test]
fn every_migration_that_writes_an_access_table_is_accounted_for() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(dir).expect("migrations") {
        let path = entry.expect("migration").path();
        let file = path.file_name().expect("name").to_string_lossy();
        let text = std::fs::read_to_string(&path).expect("migration text");
        let mut function = String::from("(statement)");
        let mut inserting = None;
        for line in text.lines() {
            if line.trim_start().starts_with("--") {
                continue;
            }
            if let Some((_, rest)) = line.split_once("FUNCTION ") {
                if line.starts_with("CREATE ") {
                    function = rest.split('(').next().unwrap_or_default().to_owned();
                }
            }
            if writes_access_table(line, &mut inserting) {
                found.insert(format!("{file}::{function}"));
            }
            // The end of a function body.
            if line.starts_with("$$") {
                function = String::from("(statement)");
            }
        }
    }
    let listed: BTreeSet<String> = SQL_WRITES
        .iter()
        .map(|(write, _)| String::from(*write))
        .collect();
    assert_eq!(
        found, listed,
        "if a new one can take access away, ledger it and add a row to OPS"
    );
}

/// A folder trashed on its own, inside one that is purged before it, is kept, in the root.
/// Back in its old folder after a restore, taking it out of the Trash would share it.
#[test]
fn a_trashed_item_kept_by_a_purge_does_not_go_back_to_its_folder() {
    let Some(s) = Stage::new("accesskept") else {
        return;
    };
    s.trash(s.sub);
    s.backup("backup");
    s.trash(s.shared);
    // Only the outer folder's 30 days are over.
    let age = format!(
        "BEGIN; SET LOCAL session_replication_role = replica; \
         UPDATE drive_items SET trashed_at = trashed_at - interval '40 days', \
                                purge_after = purge_after - interval '40 days' \
          WHERE item_id = '{}'; COMMIT;",
        s.shared.0
    );
    let mut client = s.w.db.connect_superuser();
    client.batch_execute(&age).expect("age the folder");
    let service = s.trash_service(0);
    let report = s.w.purge(|tx| service.purge_due(tx, s.w.op()));
    assert_eq!(report.expect("purge").preserved_nested_tombstones, 1);
    s.restore("backup");
    assert_eq!(s.fence(), 1);
    s.reconcile();
    s.take_out_of_trash(s.sub, None);
    s.w.cache.invalidate_workspace(s.w.sc);
    assert_eq!(s.w.role_of(&s.w.owner, s.deep), Some(ShareRole::Owner));
    for who in [&s.editor, &s.viewer, &s.grouped] {
        assert_eq!(s.w.role_of(who, s.deep), None);
    }
}

/// A move the restored database cannot repeat leaves the item to its owner alone, out of
/// the folder it left.
#[test]
fn an_item_moved_to_a_missing_folder_is_left_to_its_owner() {
    let Some(s) = Stage::new("accessmissing") else {
        return;
    };
    s.backup("backup");
    let folder = s.w.folder(s.w.root, "new");
    s.move_to(s.sub, folder);
    s.restore("backup");
    s.reconcile();
    s.w.cache.invalidate_workspace(s.w.sc);
    let row =
        s.w.db
            .connect_superuser()
            .query_one(
                "SELECT parent_id, boundary FROM drive_items WHERE item_id = $1",
                &[&s.sub.0],
            )
            .expect("item");
    assert_eq!(row.get::<_, uuid::Uuid>(0), s.w.root.0);
    assert_eq!(row.get::<_, String>(1), "restricted");
    for item in [s.sub, s.deep] {
        assert_eq!(s.w.role_of(&s.w.owner, item), Some(ShareRole::Owner));
        for who in [&s.editor, &s.viewer, &s.grouped, &s.plain] {
            assert_eq!(s.w.role_of(who, item), None);
        }
    }
}

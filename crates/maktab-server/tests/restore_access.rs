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

#[cfg(unix)]
#[path = "support/membership.rs"]
mod membership;
#[path = "support/share_db.rs"]
mod share_db;
#[path = "support/write_guard.rs"]
mod write_guard;

use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::share::ShareToken;
use maktab_crypto::{OsRandom, SecretBytes, SecretString};
use maktab_protocol::acl::Permissions;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, BlobId, DriveErrorCode, ItemId, Revision, StorageMac,
};
use maktab_protocol::drive_gateway::{BlobRegion, RolloutMode};
use maktab_protocol::sharing::{
    CreateInviteRequest, CreateLinkRequest, GroupId, InviteId, LinkAudience, LinkId,
    PatchLinkRequest, ShareAction, ShareChannel, ShareRole,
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
use maktab_server::drive::share_gateway::{GateRequest, LinkLocation, Redemption};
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

    fn live_change(
        &self,
        change: impl FnOnce(&mut maktab_server::drive::pg::PgDriveTx<'_>) -> Result<(), DriveError>,
    ) -> Result<(), DriveError> {
        let w = &self.w;
        w.db.connect_superuser()
            .batch_execute("UPDATE sharing_settings SET enabled=true")
            .unwrap();
        let (mut client, login) = w.db.connect_app();
        let mut tx = maktab_server::drive::pg::PgDriveTx::begin_as(
            &mut client,
            &login,
            w.sc,
            w.owner.actor_id,
        )?;
        change(&mut tx)?;
        tx.commit()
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
        let ordered = tables(&mut client);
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
                         SELECT *, 0 AS _ord FROM {name}.drive_items WHERE parent_id IS NULL \
                         UNION ALL \
                         SELECT c.*, o._ord + 1 FROM {name}.drive_items c \
                           JOIN ordered o ON o.tenant_id = c.tenant_id \
                            AND o.workspace_id = c.workspace_id AND o.item_id = c.parent_id \
                     ) \
                     INSERT INTO public.drive_items ({columns}) OVERRIDING SYSTEM VALUE \
                     SELECT {columns} FROM ordered ORDER BY _ord;"
                );
            } else if table == "versions" {
                script += &format!(
                    "INSERT INTO public.versions ({columns}) OVERRIDING SYSTEM VALUE \
                     SELECT {columns} FROM {name}.versions ORDER BY seq ASC;"
                );
            } else {
                script += &format!(
                    "INSERT INTO public.{table} ({columns}) OVERRIDING SYSTEM VALUE \
                     SELECT {columns} FROM {name}.{table};"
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
        // The epoch went back too, and a restarted process remembers no decision.
        self.w.cache.invalidate_workspace(self.w.sc);
    }
}

/// Every table in `public` in parent-before-child foreign-key order (excluding self-FKs
/// and the deferrable `own_head` cycle), with the columns a restore fills in: a generated
/// one is computed again.
fn tables(client: &mut postgres::Client) -> Vec<(String, String)> {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    let rows = client
        .query(
            "SELECT c.relname::text, \
                    string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum) \
               FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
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
        AclRevocation::SharingStopped { .. } => "SharingStopped",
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

const KINDS: [&str; 18] = [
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
    "SharingStopped",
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
    op("live invite revoked", &["Grant"], |s| {
        s.live_change(|tx| tx.live_grant(&s.w.authority, s.shared.0, s.viewer.actor_id, None))
            .unwrap();
    }),
    op("live editor downgraded", &["Grant"], |s| {
        s.live_change(|tx| {
            tx.live_grant(
                &s.w.authority,
                s.shared.0,
                s.editor.actor_id,
                Some((ShareRole::Viewer, 4_102_444_800_000)),
            )
        })
        .unwrap();
    }),
    Op {
        then: |s| s.take_out_of_trash(s.report, None),
        ..op("live sharing stopped", &["SharingStopped"], |s| {
            s.live_change(|tx| tx.live_stop(&s.w.authority, s.report.0, s.w.owner.actor_id))
                .unwrap();
        })
    },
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
    Op {
        then: |s| s.take_out_of_trash(s.report, None),
        ..op("sharing stopped", &["Trashed", "SharingStopped"], |s| {
            use maktab_protocol::shared_document::StopSharing;
            use maktab_server::{
                collab::RoomScope,
                drive::sharing::{Editors, Sharing},
            };
            struct Dispatch(bool);
            impl Editors for Dispatch {
                fn revoke(&mut self, _: RoomScope, _: u64, _: uuid::Uuid) {
                    self.0 = true;
                }
            }
            let w = &s.w;
            w.db.connect_superuser()
                .batch_execute("UPDATE sharing_settings SET enabled=true")
                .unwrap();
            let (mut client, login) = w.db.connect_app();
            let mut editors = Dispatch(false);
            let mut service = Sharing {
                client: &mut client,
                login: &login,
                scope: w.sc,
                actor: w.owner.actor_id,
                tree: &w.tree,
                blobs: &w.uploader().blobs,
                editors: &mut editors,
            };
            let copy = service.latest(s.report).unwrap();
            service.stop(copy.seal).unwrap();
            assert!(editors.0);
        })
    },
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
        ..op("folder deleted permanently", &["Trashed", "Purged"], |s| {
            s.trash(s.shared);
            s.purge(4);
        })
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
    (
        "drive/pg/live.rs::live_grant",
        &[(
            "drive/pg/live.rs::live_regrant",
            Rows(&["live invite revoked", "live editor downgraded"]),
        )],
    ),
    (
        "drive/pg/live.rs::live_regrant",
        &[
            (
                "bin/maktab-server/live_policy.rs::manage",
                Rows(&["live invite revoked", "live editor downgraded"]),
            ),
            (
                "bin/maktab-server/live_policy.rs::enter",
                No("adds what a link gives next to what somebody has"),
            ),
        ],
    ),
    (
        "drive/pg/live.rs::live_stop",
        &[(
            "bin/maktab-server/live_policy.rs::manage",
            Rows(&["live sharing stopped"]),
        )],
    ),
    // Sharing.
    (
        "drive/sharing.rs::revoke_sharing",
        &[
            ("drive/sharing.rs::stop", Rows(&["sharing stopped"])),
            (
                "drive/pg/live.rs::live_stop",
                Rows(&["live sharing stopped"]),
            ),
            ("drive/gateway/pg_store.rs::reconcile_workspace", RECONCILE),
        ],
    ),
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
        "drive/pg/share.rs::link_visits_end_all",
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
        "drive/pg/membership.rs::restrict_member",
        &[
            (
                "drive/pg/membership.rs::revoke_membership",
                Rows(&[
                    "member removed",
                    "account suspended",
                    "member made a guest",
                    "member's end date brought forward, and passed",
                    "member made a guest with an end date, and it passed",
                ]),
            ),
            ("drive/pg/membership.rs::reconcile_membership", RECONCILE),
        ],
    ),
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
            ("drive/pg/membership.rs::restrict_member", PASSES_ON),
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
            ("drive/gateway/pg_store.rs::redo_move", RECONCILE),
            (
                "drive/templates.rs::abandon",
                No("trashes the empty document its own request just made; it never had content"),
            ),
        ],
    ),
    (
        "drive/pg.rs::clear_item_trashed",
        &[
            ("drive/trash.rs::restore", No("gives access back")),
            ("drive/gateway/pg_store.rs::redo_move", RECONCILE),
        ],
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
        &[
            ("drive/blobs.rs::finalize_version", No("new content")),
            (
                "drive/history.rs::append",
                No("seals and restores advance only the item head and revision, preserving access"),
            ),
        ],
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
            ("drive/pg/membership.rs::revoke_membership", EPOCH),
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
    (
        "0609_identity_restore.sql::drive_reconcile_lift",
        "the restore fence, and a new restore generation",
    ),
];

/// Functions that build the name of a table they write at run time, with why that is
/// safe. Any other is refused: the guards cannot tell which table it writes.
const DYNAMIC_WRITES: &[(&str, &str)] = &[];

#[test]
fn regional_workspace_recovery_has_no_serving_caller() {
    for body in write_guard::rust_functions() {
        for entry in ["revoke_membership", "reconcile_membership"] {
            assert!(!write_guard::references(&body.code, entry), "{}", body.at);
        }
    }
}

#[test]
fn every_write_to_an_access_table_is_accounted_for() {
    let bodies = write_guard::rust_functions();
    let mut found: BTreeSet<&str> = BTreeSet::new();
    let mut dynamic: BTreeSet<&str> = BTreeSet::new();
    for body in &bodies {
        let writes = write_guard::writes(&body.sql, &ACCESS_TABLES);
        if !writes.tables.is_empty() {
            found.insert(&body.at);
        }
        if writes.dynamic {
            dynamic.insert(&body.at);
        }
    }
    let allowed: BTreeSet<&str> = DYNAMIC_WRITES.iter().map(|(at, _)| *at).collect();
    assert_eq!(
        dynamic, allowed,
        "these write a table named at run time; write the table out, or list them in \
         DYNAMIC_WRITES with why it cannot be an access table"
    );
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
        let mut calls: BTreeSet<&str> = bodies
            .iter()
            .filter(|body| body.at != *write && write_guard::references(&body.code, name))
            .map(|body| body.at.as_str())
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
    let mut found = BTreeSet::new();
    for body in write_guard::sql_functions() {
        let writes = write_guard::writes(&body.sql, &ACCESS_TABLES);
        assert!(
            !writes.dynamic || SQL_DYNAMIC.contains(&body.at.as_str()),
            "{} writes a table named at run time",
            body.at
        );
        if !writes.tables.is_empty() {
            found.insert(body.at);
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

/// Migration functions with dynamic SQL that cannot reach an access table.
const SQL_DYNAMIC: &[&str] = &[];

/// The guard reads functions whole, in any case, and through quotes, and refuses a table
/// named at run time.
#[test]
fn the_guard_sees_split_quoted_lower_case_and_dynamic_writes() {
    let tables = ["acl_entries"];
    for (sql, expected) in [
        ("UPDATE acl_entries SET role = 1", true),
        ("update public.\"acl_entries\" set role = 1", true),
        ("DELETE\n   FROM\n acl_entries WHERE true", true),
        ("TRUNCATE TABLE ONLY acl_entries", true),
        (
            "INSERT INTO acl_entries (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = 2",
            true,
        ),
        ("SELECT 1 FROM acl_entries FOR UPDATE", false),
        ("UPDATE share_links SET revoked = true", false),
        // A comment between the keyword and the table.
        ("UPDATE /* the grants */ acl_entries SET role = 1", true),
        ("DELETE -- every row\n FROM acl_entries", true),
        (
            "UPDATE /* outer /* nested */ still */ acl_entries SET a = 1",
            true,
        ),
        // `--` inside a string literal is not a comment.
        ("SELECT '--'; UPDATE acl_entries SET role = 1", true),
        ("SELECT 'it''s -- fine'; DELETE FROM acl_entries", true),
        // A comment is not a write.
        ("SELECT 1; -- UPDATE acl_entries SET role = 1", false),
        ("SELECT 1 /* DELETE FROM acl_entries */", false),
        // MERGE writes the merged table when it updates or deletes.
        (
            "MERGE INTO acl_entries e USING src s ON e.a = s.a \
             WHEN MATCHED THEN UPDATE SET role = s.role",
            true,
        ),
        (
            "merge into public.acl_entries e using src s on true when matched then delete",
            true,
        ),
        // PL/pgSQL `IF ... THEN UPDATE/DELETE` must not be swallowed by the MERGE arm.
        (
            "IF cond THEN UPDATE public.acl_entries SET role = 1; END IF;",
            true,
        ),
        (
            "IF cond THEN DELETE FROM acl_entries WHERE true; END IF;",
            true,
        ),
        (
            "MERGE INTO share_links s USING src ON true WHEN MATCHED THEN UPDATE SET a = 1; \
             IF cond THEN UPDATE acl_entries SET role = 1; END IF;",
            true,
        ),
        (
            "MERGE INTO share_links l USING acl_entries e ON true WHEN MATCHED THEN DELETE",
            false,
        ),
    ] {
        let found = write_guard::writes(&write_guard::normalize(sql), &tables);
        assert_eq!(!found.tables.is_empty(), expected, "{sql}");
        assert!(!found.dynamic, "{sql}");
    }
    for sql in [
        "UPDATE {table} SET role = 1",
        "EXECUTE format('UPDATE %I SET role = 1', t)",
        "EXECUTE 'DELETE FROM ' || quote_ident(t)",
    ] {
        assert!(
            write_guard::writes(&write_guard::normalize(sql), &tables).dynamic,
            "{sql}"
        );
    }
    // Rust: a statement over two lines and in two string pieces, and a table name added
    // in code.
    for source in [
        "tx.execute(\"UPDATE \\\n  acl_entries SET a = 1\", &[])",
        "tx.execute(concat!(\"DELETE FROM \", \"acl_entries\"), &[])",
    ] {
        let found = write_guard::writes(&write_guard::rust_sql(source), &tables);
        assert_eq!(found.tables, ["acl_entries"], "{source}");
    }
    let built = "let q = String::from(\"DELETE FROM \") + table; tx.execute(&q, &[])";
    assert!(write_guard::writes(&write_guard::rust_sql(built), &tables).dynamic);
    let locked = "tx.query(\"SELECT 1 FROM acl_entries FOR UPDATE\", &[&a])";
    assert!(!write_guard::writes(&write_guard::rust_sql(locked), &tables).dynamic);
    // A `--` in a Rust string ends with that string.
    let pieces =
        "tx.execute(\"SELECT 1 -- note\", &[]); tx.execute(\"DELETE FROM acl_entries\", &[])";
    assert_eq!(
        write_guard::writes(&write_guard::rust_sql(pieces), &tables).tables,
        ["acl_entries"]
    );
    let commented = "tx.execute(\"UPDATE /* x */ acl_entries SET a = 1\", &[])";
    assert_eq!(
        write_guard::writes(&write_guard::rust_sql(commented), &tables).tables,
        ["acl_entries"]
    );
    // A function body under any dollar tag is read whole, also past a `$$` inside it.
    let migration = "-- header\n\
        CREATE FUNCTION f() RETURNS void LANGUAGE plpgsql AS $body$\n\
        BEGIN\n\
            EXECUTE $q$SELECT 1$q$;\n\
            PERFORM '$$';\n\
            DELETE FROM acl_entries;\n\
        END\n\
        $body$;\n\
        CREATE FUNCTION g() RETURNS void LANGUAGE sql AS $$ SELECT 1 $$;\n\
        UPDATE acl_entries SET a = 1; -- a one-off statement\n";
    let bodies = write_guard::migration_functions("x.sql", migration);
    let found: Vec<(&str, Vec<String>)> = bodies
        .iter()
        .map(|body| {
            (
                body.at.as_str(),
                write_guard::writes(&body.sql, &tables).tables,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("x.sql::f", vec![String::from("acl_entries")]),
            ("x.sql::g", vec![]),
            ("x.sql::(statement)", vec![String::from("acl_entries")]),
        ]
    );
    // Tests are left out, and code after them is refused, not skipped.
    let code = "fn a() {}\n\n";
    let tests = "#[cfg(test)]\nmod tests {\n    fn b() {}\n}\n";
    assert_eq!(write_guard::without_tests(code), Ok(code));
    assert_eq!(
        write_guard::without_tests(&format!("{code}{tests}")),
        Ok(code)
    );
    assert!(write_guard::without_tests(&format!("{code}{tests}\nfn c() {{}}\n")).is_err());
    assert!(write_guard::without_tests(&format!("{code}{tests}{tests}")).is_err());
    assert!(write_guard::without_tests("#[cfg(test)]\nmod tests;\nfn c() {}\n").is_err());
    let hidden = "\nfn c() {\n    write();\n}\n";
    for module in [
        "mod tests;\n",
        "mod tests {}\n",
        "mod tests { fn b() {} }\n",
        "mod tests {\n    fn b() {}\n}\n",
        "mod tests {\n    fn b() {}\n} // tests\n",
    ] {
        let file = format!("{code}#[cfg(test)]\n{module}{hidden}");
        assert!(write_guard::without_tests(&file).is_err(), "{file}");
    }
    for module in ["mod tests;\n", "mod tests {}\n"] {
        let file = format!("{code}#[cfg(test)]\n{module}");
        assert_eq!(write_guard::without_tests(&file), Ok(code), "{file}");
    }
    // A name passed on rather than called.
    let code = "fn caller() { let f = Store::acl_delete_entry; tx.map(f) }";
    assert!(write_guard::references(code, "acl_delete_entry"));
    assert!(!write_guard::references(
        "fn acl_delete_entry() {}",
        "acl_delete_entry"
    ));
    assert!(!write_guard::references(
        "x.acl_delete_entry_all()",
        "acl_delete_entry"
    ));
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
        "BEGIN; ALTER TABLE drive_items DISABLE TRIGGER fixed_drive_item; \
         UPDATE drive_items SET trashed_at = trashed_at - interval '40 days', \
                                purge_after = purge_after - interval '40 days' \
          WHERE item_id = '{}'; \
         ALTER TABLE drive_items ENABLE TRIGGER fixed_drive_item; COMMIT;",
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

/// The failed-attempt counters of the folder link: per source (failures, day, day
/// failures, wait), and the link's own (day, day failures, alerted day).
type Counters = (
    BTreeMap<Vec<u8>, (i32, i64, i32, Option<i64>)>,
    Option<(i64, i32, Option<i64>)>,
);

fn counters(s: &Stage) -> Counters {
    let mut client = s.w.db.connect_superuser();
    let link = s.folder_link.id.0;
    let sources = client
        .query(
            "SELECT source_mac, failures, day, day_failures, \
                    EXTRACT(EPOCH FROM blocked_until)::bigint \
               FROM link_failures WHERE link_id = $1",
            &[&link],
        )
        .expect("link_failures")
        .iter()
        .map(|row| (row.get(0), (row.get(1), row.get(2), row.get(3), row.get(4))))
        .collect();
    let pressure = client
        .query_opt(
            "SELECT day, day_failures, alerted_day FROM link_pressure WHERE link_id = $1",
            &[&link],
        )
        .expect("link_pressure")
        .map(|row| (row.get(0), row.get(1), row.get(2)));
    (sources, pressure)
}

/// A restore must not reopen a one-time code that was used after the backup, or keep a
/// link visitor's session alive across the restore.
#[test]
fn a_restore_ends_one_time_codes_and_link_sessions() {
    let Some(s) = Stage::new("link_visits") else {
        return;
    };
    let w = &s.w;
    let request = CreateLinkRequest {
        passcode: Some(String::from("open sesame")),
        otp_required: true,
        ..w.link_request(LinkAudience::Anyone, ShareRole::Viewer)
    };
    let (_, token) = w.link(s.shared, &request);
    let location = w.locate_link(&token).expect("routable");
    let passcode = SecretString::new("open sesame");
    let nonce = share_db::browser_nonce();
    let bare = w.gate(&token, &nonce);
    let gated = GateRequest {
        passcode: Some(&passcode),
        ..bare
    };
    let mailbox = SecretString::new("visitor@example.com");
    let (challenge, code, _) = w
        .challenge(location, gated, Some(&mailbox))
        .expect("a code is mailed");
    let live_sessions = || -> i64 {
        w.db.connect_superuser()
            .query_one(
                "SELECT count(*) FROM link_sessions WHERE revoked_at IS NULL",
                &[],
            )
            .expect("link sessions")
            .get(0)
    };
    let open_challenges = || -> i64 {
        w.db.connect_superuser()
            .query_one(
                "SELECT count(*) FROM link_challenges WHERE consumed_at IS NULL",
                &[],
            )
            .expect("challenges")
            .get(0)
    };
    assert!(live_sessions() > 0, "the stage's visitors have sessions");
    s.known.set(w.ledger.read_all().expect("ledger").len());
    s.backup("backup");

    // After the backup the visitor uses the code, once.
    let redeem = || {
        w.redeem(
            location,
            &Redemption {
                gate: bare,
                otp: Some((challenge, &code)),
            },
        )
        .granted()
        .is_some()
    };
    assert!(redeem());
    assert!(!redeem(), "a code opens the link once");
    // Something is taken away after the backup, so the workspace is reconciled.
    let narrow = PatchLinkRequest {
        tiles_only: Some(true),
        ..PatchLinkRequest::default()
    };
    s.patch(s.shared, &s.folder_link, narrow);

    s.restore("backup");
    assert_eq!(open_challenges(), 1, "the restored code is open again");
    assert_eq!(s.fence(), 1);
    s.reconcile();
    assert_eq!(open_challenges(), 0);
    assert!(!redeem(), "the code used after the backup stays used");
    assert_eq!(live_sessions(), 0, "every visitor opens the link again");
    // A new code works as usual.
    let (again, again_code, _) = w
        .challenge(location, gated, Some(&mailbox))
        .expect("a new code");
    assert!(w
        .redeem(
            location,
            &Redemption {
                gate: bare,
                otp: Some((again, &again_code)),
            },
        )
        .granted()
        .is_some());
}

/// A restore must not reset a passcode lockout or take a link off its daily ceiling of
/// wrong attempts: the guesser would get their guesses back.
#[test]
fn a_restore_keeps_passcode_lockouts_and_the_link_ceiling() {
    let Some(s) = Stage::new("counters") else {
        return;
    };
    let w = &s.w;
    let passcode = PatchLinkRequest {
        passcode: Some(Some(String::from("open sesame"))),
        ..PatchLinkRequest::default()
    };
    s.patch(s.shared, &s.folder_link, passcode);
    s.known.set(w.ledger.read_all().expect("ledger").len());
    s.backup("backup");

    // Ten free failures per source, then a wait; the link's ceiling a little higher.
    let gateway = w.gateway_with_ceiling(12);
    let location = w.locate_link(&s.folder_link.token).expect("routable");
    let wrong = SecretString::new("battery staple");
    let right = SecretString::new("open sesame");
    let guesser = share_db::browser_nonce();
    let another = share_db::browser_nonce();
    let attempt_from = |nonce: &[u8], passcode: &SecretString| {
        let input = Redemption {
            gate: GateRequest {
                passcode: Some(passcode),
                ..w.gate(&s.folder_link.token, nonce)
            },
            otp: None,
        };
        w.try_app(|tx| gateway.redeem(tx, location, &input))
            .ok()
            .and_then(|gate| gate.granted())
            .is_some()
    };
    let attempt = |passcode: &SecretString| attempt_from(&guesser, passcode);
    for _ in 0..12 {
        assert!(!attempt(&wrong));
    }
    // Someone else takes the link to its ceiling.
    for _ in 0..4 {
        assert!(!attempt_from(&another, &wrong));
    }
    assert!(!attempt(&right), "the guesser waits");
    let before = counters(&s);
    let locked: Vec<_> = before
        .0
        .iter()
        .filter(|(_, (.., until))| until.is_some())
        .collect();
    assert!(
        !locked.is_empty(),
        "the guesser was made to wait: {before:?}"
    );
    let (_, day_failures, alerted) = before.1.expect("the link's count");
    assert!(day_failures >= 12 && alerted.is_some(), "{before:?}");
    let kinds: BTreeSet<&str> = s
        .ledger()
        .iter()
        .map(|entry| entry.acl.map_or("blob", kind))
        .collect();
    assert_eq!(kinds, BTreeSet::from(COUNTER_KINDS), "ledger entries");

    s.restore("backup");
    assert_eq!(
        counters(&s),
        Counters::default(),
        "the backup has no counts"
    );
    assert_eq!(s.fence(), 1, "startup fences the workspace");
    s.reconcile();
    let after = counters(&s);
    for (source, (failures, day, day_failures, until)) in locked {
        let (kept_failures, kept_day, kept_day_failures, kept_until) =
            after.0.get(source).copied().expect("the lockout is kept");
        assert!(kept_failures >= *failures);
        assert_eq!(kept_day, *day);
        assert!(kept_day_failures >= *day_failures);
        assert!(kept_until >= *until);
    }
    let (_, kept, kept_alert) = after.1.expect("the link's count is kept");
    assert!(kept >= 12 && kept_alert == alerted, "{after:?}");
    assert!(
        !attempt(&right),
        "the guesser still waits after the restore"
    );
    // Applied once: a second reconcile changes nothing.
    s.reconcile();
    assert_eq!(counters(&s), after);
}

/// A permanent deletion is one ledger entry, whatever it deletes, naming every item.
#[test]
fn a_permanent_deletion_is_one_ledger_entry_with_every_item() {
    let Some(s) = Stage::new("purgeone") else {
        return;
    };
    s.backup("start");
    s.trash(s.shared);
    s.known.set(s.w.ledger.read_all().expect("ledger").len());
    s.purge(4);
    let ledger = s.ledger();
    assert_eq!(ledger.len(), 1, "one entry");
    let entry = &ledger[0];
    assert_eq!(entry.acl, Some(AclRevocation::Purged { item_id: s.shared }));
    assert_eq!(entry.items.first(), Some(&s.shared), "top down");
    let items: BTreeSet<ItemId> = entry.items.iter().copied().collect();
    assert_eq!(
        items,
        BTreeSet::from([s.shared, s.report, s.sub, s.deep]),
        "every item of the deletion"
    );
}

/// A deletion the ledger cannot take deletes nothing and leaves nothing for a restore to
/// apply: no one is locked out of the workspace.
#[test]
fn a_deletion_the_ledger_refuses_deletes_nothing_and_fences_nothing() {
    let Some(s) = Stage::new("purgefail") else {
        return;
    };
    let w = &s.w;
    s.trash(s.shared);
    s.known.set(w.ledger.read_all().expect("ledger").len());
    let service = s.trash_service(31 * DAY);
    w.ledger.set_failing(true);
    assert!(w.purge(|tx| service.purge_due(tx, w.op())).is_err());
    w.ledger.set_failing(false);
    assert!(s.ledger().is_empty(), "nothing in the ledger");
    let live: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT count(*) FROM drive_items WHERE item_id = ANY($1)",
                &[&vec![s.shared.0, s.report.0, s.sub.0, s.deep.0]],
            )
            .expect("items")
            .get(0);
    assert_eq!(live, 4, "nothing deleted");
    assert_eq!(s.fence(), 0, "nothing to fence");
}

/// A deletion whose commit failed after its entry was appended: the database did none of
/// it, and its applied record says so. The reconcile makes the whole deletion (the items
/// stay in the Trash, restricted, without grants or links), and then the workspace is open
/// to everyone again.
#[test]
fn a_deletion_whose_commit_failed_is_made_whole_by_the_reconcile() {
    let Some(s) = Stage::new("purgerollback") else {
        return;
    };
    let w = &s.w;
    s.trash(s.shared);
    let before = s.access();
    s.known.set(w.ledger.read_all().expect("ledger").len());
    let service = s.trash_service(31 * DAY);
    let rolled_back = w.purge(|tx| {
        service.purge_due(tx, w.op())?;
        Err::<(), _>(DriveError::new(DriveErrorCode::Conflict))
    });
    assert!(rolled_back.is_err());
    assert_eq!(s.ledger().len(), 1, "the entry was appended");
    assert_eq!(s.fence(), 1, "startup fences the workspace");
    s.reconcile();
    assert_eq!(s.fence(), 0, "open again");
    assert_eq!(more(&s.access(), &before), [""; 0]);
    let restricted: i64 =
        w.db.connect_superuser()
            .query_one(
                "SELECT count(*) FROM drive_items \
                  WHERE item_id = ANY($1) AND boundary = 'restricted'",
                &[&vec![s.shared.0, s.report.0, s.sub.0, s.deep.0]],
            )
            .expect("items")
            .get(0);
    assert_eq!(restricted, 4, "every item of the deletion is restricted");
}

/// A socket authenticated before the backup cannot resume, even after the
/// owner has recovered the stopped document from Trash.
#[test]
fn restoring_before_stop_sharing_does_not_revive_the_editor_socket() {
    use maktab_protocol::{
        collab::{Codec, Digest, PeerId, WireErrorCode, COLLAB_SCHEMA_VERSION},
        DocumentId, DocumentRole,
    };
    use maktab_server::collab::{
        admission::authorize_session_for_room, AuthSessionRef, AuthenticatedSession,
        CollabSocketSession, RoomRow, RoomScope,
    };
    let Some(s) = Stage::new("stopped_socket") else {
        return;
    };
    let sc = s.w.sc;
    let scope = RoomScope {
        tenant_id: sc.tenant_id,
        workspace_id: sc.workspace_id,
        region: sc.region,
        doc_id: DocumentId(s.report.0),
    };
    let read_room = || {
        let row = s
            .copies
            .borrow_mut()
            .query_one(
                "SELECT w.acl_epoch,w.restore_generation,d.trashed_at IS NOT NULL
             FROM workspaces w JOIN drive_items d USING (tenant_id,workspace_id)
             WHERE d.item_id=$1",
                &[&s.report.0],
            )
            .unwrap();
        RoomRow {
            scope,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            head_lsn: 0,
            floor_lsn: 0,
            checkpoint_id: None,
            prev_checkpoint_id: None,
            manifest_digest: Digest([0; 32]),
            acl_generation: row.get::<_, i64>(0) as u64,
            restore_generation: row.get(1),
            policy_rev: 1,
            writer_fence: 1,
            lease_owner: None,
            lease_until_ms: None,
            restore_fenced: false,
            is_vault: false,
            trashed: row.get(2),
        }
    };
    let before = read_room();
    let socket = CollabSocketSession::new(
        AuthenticatedSession {
            session_id: s.w.fresh(),
            scope,
            request_region: sc.region,
            actor_id: s.editor.actor_id,
            role: DocumentRole::Editor,
            bound_peer: PeerId(2),
            acl_generation: before.acl_generation,
            restore_generation: before.restore_generation,
            expires_at_ms: None,
            auth_session: AuthSessionRef::WebSession(s.w.fresh()),
            tile_only: false,
            revoked: false,
        },
        0,
    );
    authorize_session_for_room(socket.session(), &before, true).unwrap();
    s.backup("start");
    check(
        &s,
        OPS.iter().find(|op| op.name == "sharing stopped").unwrap(),
    );
    let recovered = read_room();
    assert!(!recovered.trashed);
    assert_ne!(before.restore_generation, recovered.restore_generation);
    assert_eq!(
        authorize_session_for_room(socket.session(), &recovered, true),
        Err(WireErrorCode::Revoked)
    );
}

/// What the counter must equal: live documents of each owner, counted from the tree.
fn assert_sharing_counts(s: &Stage, when: &str) {
    let wrong: Vec<(uuid::Uuid, i64, i64)> = s
        .copies
        .borrow_mut()
        .query(
            "WITH actual AS (
                 SELECT owner_id, count(*) AS n FROM drive_items i
                  WHERE head_id IS NOT NULL AND NOT EXISTS (
                      SELECT 1 FROM item_ancestors a JOIN drive_items p
                        ON (p.tenant_id,p.workspace_id,p.item_id)=(a.tenant_id,a.workspace_id,a.ancestor_id)
                       WHERE (a.tenant_id,a.workspace_id,a.descendant_id)=(i.tenant_id,i.workspace_id,i.item_id)
                         AND p.trashed_at IS NOT NULL)
                  GROUP BY owner_id)
             SELECT owner_id, coalesce(live,0), coalesce(n,0)
               FROM sharing_counts FULL JOIN actual USING (owner_id)
              WHERE coalesce(live,0) <> coalesce(n,0)",
            &[],
        )
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect();
    assert!(
        wrong.is_empty(),
        "{when}: (owner, counted, actual) {wrong:?}"
    );
}

/// The backup has the folder in the Trash. Since then its owner took it out, and moved a
/// document out of it. The replayed move makes that document live again, so it counts.
#[test]
fn a_replayed_move_out_of_a_trashed_folder_counts_the_document() {
    let Some(s) = Stage::new("move_count") else {
        return;
    };
    s.trash(s.shared);
    s.known.set(s.known.get() + s.ledger().len());
    assert_sharing_counts(&s, "at the backup");
    s.backup("backup");
    s.take_out_of_trash(s.shared, None);
    s.move_to(s.report, s.private);
    s.move_to(s.sub, s.private);
    assert_sharing_counts(&s, "before the restore");
    s.restore("backup");
    s.fence();
    s.reconcile();
    assert_sharing_counts(&s, "after the reconcile");
    s.trash(s.report);
    assert_sharing_counts(&s, "after trashing the moved document");
}

/// A limit refuses new sharing. It must not keep a restored workspace closed: the transfer
/// was accepted before the restore, and the settings may have gone back with the database.
#[test]
fn a_limit_does_not_block_the_reconcile_of_an_accepted_transfer() {
    let Some(s) = Stage::new("transfer_limit") else {
        return;
    };
    let w = &s.w;
    let heir = s.heir.actor_id;
    w.try_app(|tx| w.perms.offer_transfer(tx, &w.owner, w.op(), s.report, heir))
        .expect("offer");
    let mut admin = w.db.connect_superuser();
    admin
        .batch_execute("UPDATE sharing_settings SET enabled=true, documents=0")
        .unwrap();
    s.backup("backup");
    admin
        .batch_execute("UPDATE sharing_settings SET documents=10")
        .unwrap();
    w.try_app(|tx| w.perms.accept_transfer(tx, &s.heir, w.op(), s.report))
        .expect("accept");
    s.restore("backup");
    assert_eq!(s.fence(), 1);
    s.reconcile();
    assert_eq!(s.fence(), 0, "the workspace opens again");
    assert_sharing_counts(&s, "after the reconcile");
}

#[test]
fn live_access_changes_roll_back_when_the_ledger_is_unavailable() {
    let Some(s) = Stage::new("liveledger") else {
        return;
    };
    let before = s.access();
    s.w.ledger.set_failing(true);
    assert!(s
        .live_change(|tx| tx.live_grant(&s.w.authority, s.shared.0, s.viewer.actor_id, None))
        .is_err());
    assert!(s
        .live_change(|tx| tx.live_stop(&s.w.authority, s.report.0, s.w.owner.actor_id))
        .is_err());
    s.w.ledger.set_failing(false);
    assert_eq!(before, s.access());
    assert!(s.ledger().is_empty());
    assert_eq!(s.fence(), 0);
}

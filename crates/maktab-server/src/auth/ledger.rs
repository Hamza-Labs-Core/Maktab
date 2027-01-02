//! Identity revocation ledger: sign-outs, device removals and membership changes survive a
//! database restore (S04-01, S04-02, S06-02 follow-up).
//!
//! A restore takes the regional identity tables (`web_sessions`, `devices`,
//! `grant_families`, `refreshes`, `org_members`, `org_identity_bindings`) back to the
//! backup. Without a record outside the database, a session or device ended after the
//! backup would be valid again: a stolen session that was signed out would work once more.
//!
//! So every way a session, a native sign-in, a device, a membership or an organization
//! binding is ended or narrowed writes an [`IdentityLedgerEntry`] to the region's
//! object-locked ledger, outside the database, and records the entry's id as applied in
//! the same transaction (`auth_ledger_applied`, for a sign-out `auth_signout_applied`, or
//! the in-memory store's state). After a restore:
//!
//! 1. The store is fenced before anything serves from it. The database fences itself when
//!    it runs somewhere other than where the last reconcile left it (another cluster, or a
//!    new WAL timeline after a point-in-time recovery: `0610_identity_restore_fence`), and
//!    the restore path fences it as well ([`IdentityRestore::mark_restored`],
//!    `auth_restore_fence()`). While fenced, no one can sign in, and no session, refresh
//!    or sign-in transaction is honored.
//!
//!    Startup ([`startup`]) leaves a fenced store fenced. Otherwise it makes again only the
//!    entries the store lacks: an entry whose change failed to commit after the append
//!    names exactly what to end, so nothing else is fenced or signed out.
//! 2. The reconcile ([`IdentityRestore::reconcile_identity`]) makes every entry the
//!    database lacks again, then, as the safe default for what cannot be recorded (a
//!    refresh secret spent after the backup, a session touched or rotated after it, a
//!    record that failed), signs out every session and native sign-in issued before the
//!    later of the restore point and the newest ledger entry. Everyone signs in again;
//!    devices, memberships and bindings keep what the ledger says.
//! 3. Only then is the fence lifted.
//!
//! Each store keeps a checkpoint: every entry older than it is applied. The reconcile and
//! startup read the ledger from there ([`IdentityLedgerSink::read_since`]), not from the
//! start. A restore takes the checkpoint back with the rest of the database. A sink
//! combining independent histories can instead require full replay and leave the
//! PostgreSQL checkpoint unchanged.
//!
//! Sign-outs (a session, a native sign-in, an upstream logout) never fail because the
//! ledger cannot be written: step 2 already ends every session a restore brings back, and
//! refusing a sign-out would leave a stolen session working now. A device removal, a
//! membership ending and a binding change outlive step 2, so they fail closed, as Drive's
//! revocations do, and the caller retries.

use super::store::StoreError;
use super::MemberStatus;
use maktab_crypto::{random_array, Mac32, SecureRandom};
use maktab_protocol::auth::{ClientId, Issuer, RegisteredClient, Subject, UnixTime};
use maktab_protocol::{ActorId, DeviceId, HomeRegion, TenantId};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// A single enrollment in the region of the entry. Never scoped to a tenant.
/// A later enrollment of even the same pair has a different enrollment ID.
#[derive(Clone, Eq, PartialEq)]
pub struct RegionalBindingRemoval {
    pub enrollment_id: Uuid,
    pub issuer: Issuer,
    pub client_id: ClientId,
    pub auth_user_id: String,
    pub actor: ActorId,
    pub oidc_sub: Subject,
}

impl std::fmt::Debug for RegionalBindingRemoval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegionalBindingRemoval")
            .finish_non_exhaustive()
    }
}

/// One identity change that took something away. Each names exactly what to do again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IdentityRevocation {
    /// A browser session ended: sign-out, rotation (the old handle), a planted handle
    /// replaced, the binding or the membership no longer current, or a timeout.
    Session { tenant: TenantId, handle_mac: Mac32 },
    /// Upstream back-channel logout of one upstream session (also how a password change
    /// or an account closed at the identity provider reaches the region): every browser
    /// session of it.
    SessionsForSid { issuer: Issuer, sid_mac: Mac32 },
    /// A member was suspended or removed, or their account deleted (`Removed`).
    Member {
        tenant: TenantId,
        actor: ActorId,
        status: MemberStatus,
    },
    /// Offline, single-tenant PostgreSQL only. The sequence orders member
    /// receipts independently of clocks and of the two binding histories.
    RegionalMember {
        tenant: TenantId,
        actor: ActorId,
        tenure: Uuid,
        status: MemberStatus,
        sequence: u64,
    },
    /// The organization binding moved to `binding_ver` (ending every session of an older
    /// one), or was turned off (`enabled: false`).
    Binding {
        tenant: TenantId,
        binding_ver: u64,
        enabled: bool,
    },
    /// Private PostgreSQL removal and replay only. Never an application revocation.
    RegionalBinding(RegionalBindingRemoval),
    /// One native sign-in (grant family) ended: native sign-out, a reused refresh secret,
    /// or a failed live recheck.
    Family { tenant: TenantId, family: Uuid },
    /// Upstream back-channel logout: every native sign-in of that upstream session.
    FamiliesForSid { sid_mac: Mac32 },
    /// A device was removed: its key, every sign-in on it and its pending transactions.
    Device { tenant: TenantId, device: DeviceId },
}

/// Which store makes an entry again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityTables {
    /// `web_sessions`, `org_members`, `org_identity_bindings` ([`super::store::AuthStore`]).
    Sessions,
    /// `devices`, `grant_families`, `refreshes`, `native_tx`
    /// ([`super::native::store::NativeStore`]).
    Native,
    /// Only PostgreSQL can replay regional enrollment and tenure receipts.
    RegionalBindings,
}

/// Whether a failed ledger write refuses the change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Durability {
    /// A sign-out: it goes ahead, because the restore reconcile signs out every session it
    /// brings back anyway, and refusing it would leave a stolen session working now.
    SignOut,
    /// Outlives the reconcile's sign-out (a device, a membership, a binding): the change
    /// is refused, retryably, until the ledger takes it.
    Required,
}

impl IdentityRevocation {
    pub const fn tables(&self) -> IdentityTables {
        match self {
            Self::Session { .. }
            | Self::SessionsForSid { .. }
            | Self::Member { .. }
            | Self::Binding { .. } => IdentityTables::Sessions,
            Self::RegionalBinding(_) | Self::RegionalMember { .. } => {
                IdentityTables::RegionalBindings
            }
            Self::Family { .. } | Self::FamiliesForSid { .. } | Self::Device { .. } => {
                IdentityTables::Native
            }
        }
    }

    pub const fn durability(&self) -> Durability {
        match self {
            Self::Session { .. }
            | Self::SessionsForSid { .. }
            | Self::Family { .. }
            | Self::FamiliesForSid { .. } => Durability::SignOut,
            Self::Member { .. }
            | Self::Binding { .. }
            | Self::RegionalBinding(_)
            | Self::RegionalMember { .. }
            | Self::Device { .. } => Durability::Required,
        }
    }

    /// A stable name of the kind, for logs and tests.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Session { .. } => "session",
            Self::SessionsForSid { .. } => "sessions_for_sid",
            Self::Member { .. } => "member",
            Self::Binding { .. } => "binding",
            Self::RegionalBinding(_) => "regional_binding",
            Self::RegionalMember { .. } => "regional_member",
            Self::Family { .. } => "family",
            Self::FamiliesForSid { .. } => "families_for_sid",
            Self::Device { .. } => "device",
        }
    }
}

/// Every kind of [`IdentityRevocation`], by [`IdentityRevocation::kind`].
pub const IDENTITY_KINDS: [&str; 9] = [
    "session",
    "sessions_for_sid",
    "member",
    "binding",
    "regional_binding",
    "regional_member",
    "family",
    "families_for_sid",
    "device",
];

/// One append-only record in the region's object-locked identity ledger.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentityLedgerEntry {
    /// Recorded as applied in the transaction of the change, so a restored database names
    /// exactly the entries its backup has. A sign-out has a receipt of its own kind
    /// (`auth_signout_applied`), which never stands in for a lasting change
    /// (`auth_ledger_applied`).
    pub entry_id: Uuid,
    pub region: HomeRegion,
    pub revoked_at: UnixTime,
    pub revocation: IdentityRevocation,
}

/// Validate the whole composite before filtering, sorting or deduplicating.
/// A missing predecessor is a gap even when the restored database predates it.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn validate_regional_history(
    history: &[IdentityLedgerEntry],
    tenant: TenantId,
    client: RegisteredClient,
) -> Result<(), StoreError> {
    let mut ids = HashSet::new();
    let mut tenures = HashSet::new();
    let mut sequences = HashSet::new();
    let mut enrollments = std::collections::HashMap::new();
    for entry in history {
        if entry.region != client.region
            || entry.entry_id.is_nil()
            || !ids.insert(entry.entry_id)
            || entry.revoked_at.secs() > 253_402_300_799
        {
            return Err(StoreError::Unavailable);
        }
        match &entry.revocation {
            IdentityRevocation::Binding {
                tenant: org,
                binding_ver,
                ..
            } if *org == tenant && (1..=i64::MAX as u64).contains(binding_ver) => {}
            IdentityRevocation::RegionalBinding(b)
                if b.issuer.as_str() == client.issuer
                    && b.client_id.as_str() == client.client_id
                    && !b.actor.0.is_nil()
                    && !b.enrollment_id.is_nil() =>
            {
                if enrollments
                    .insert(b.enrollment_id, b)
                    .is_some_and(|old| old != b)
                {
                    return Err(StoreError::Unavailable);
                }
            }
            IdentityRevocation::RegionalMember {
                tenant: org,
                actor,
                tenure,
                status,
                sequence,
            } if *org == tenant
                && !actor.0.is_nil()
                && !tenure.is_nil()
                && *status != MemberStatus::Active
                && tenures.insert(*tenure)
                && *sequence > 0
                && sequences.insert(*sequence) => {}
            _ => return Err(StoreError::Unavailable),
        }
    }
    let count = sequences.len() as u64;
    if sequences.iter().any(|&n| n > count) {
        return Err(StoreError::Unavailable);
    }
    Ok(())
}

/// Which regional removals a ledger can account for, even when it is empty.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegionalBindingScope {
    Unsupported,
    /// One organization's binding history alongside regional removals for
    /// the configured web client. Verify the primary before replay.
    SingleTenant {
        tenant: TenantId,
        client: RegisteredClient,
    },
    RegionWide,
}

/// The region's object-locked identity ledger, kept outside PostgreSQL (an object-locked
/// bucket in the same region). A restore never rolls it back.
pub trait IdentityLedgerSink: Send + Sync {
    fn region(&self) -> HomeRegion;
    fn regional_binding_scope(&self) -> RegionalBindingScope {
        RegionalBindingScope::Unsupported
    }
    fn supports_regional_bindings(&self) -> bool {
        self.regional_binding_scope() != RegionalBindingScope::Unsupported
    }
    /// A composite with independently timed histories must replay both in full.
    /// PostgreSQL verifies the supplied snapshot and leaves the time cursor alone.
    fn requires_full_replay(&self) -> bool {
        matches!(
            self.regional_binding_scope(),
            RegionalBindingScope::SingleTenant { .. }
        )
    }
    fn append_locked(&self, entry: &IdentityLedgerEntry) -> Result<(), StoreError>;
    fn read_all(&self) -> Result<Vec<IdentityLedgerEntry>, StoreError>;
    /// Validate the exact files behind this read against independent evidence.
    /// A sink with only decoded entries cannot establish this correspondence.
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    fn read_verified(
        &self,
        _expected: &super::inventory::HistoryInventory,
    ) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        Err(StoreError::Unavailable)
    }
    /// The entries at or after `since` (all of them for `None`). A bucket keyed by time
    /// lists only those. Full replay sinks always return both histories.
    fn read_since(&self, since: Option<UnixTime>) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let mut entries = self.read_all()?;
        if let Some(since) = since.filter(|_| !self.requires_full_replay()) {
            entries.retain(|entry| entry.revoked_at >= since);
        }
        Ok(entries)
    }
}

/// How far behind the newest applied entry a checkpoint stays. An entry is appended before
/// its transaction commits, with the time of the server that wrote it; one that commits
/// late, or comes from a server whose clock is behind, is still read when it is newer
/// than the checkpoint.
pub const CHECKPOINT_MARGIN_SECS: u64 = 3600;

/// The checkpoint once every entry of `entries` is applied: `CHECKPOINT_MARGIN_SECS`
/// before the newest of them.
pub fn checkpoint_after(entries: &[IdentityLedgerEntry]) -> Option<UnixTime> {
    newest(entries).map(|newest| UnixTime(newest.secs().saturating_sub(CHECKPOINT_MARGIN_SECS)))
}

#[derive(Default)]
struct WormState {
    entries: Vec<IdentityLedgerEntry>,
    failing: bool,
}

/// Append-only object-locked identity ledger simulator (never rolled back by a restore).
pub struct ObjectLockedIdentityLedger {
    region: HomeRegion,
    state: Mutex<WormState>,
}

impl ObjectLockedIdentityLedger {
    pub fn new(region: HomeRegion) -> Self {
        Self {
            region,
            state: Mutex::new(WormState::default()),
        }
    }

    pub fn set_failing(&self, failing: bool) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .failing = failing;
    }
}

impl IdentityLedgerSink for ObjectLockedIdentityLedger {
    fn region(&self) -> HomeRegion {
        self.region
    }

    fn regional_binding_scope(&self) -> RegionalBindingScope {
        RegionalBindingScope::RegionWide
    }

    fn append_locked(&self, entry: &IdentityLedgerEntry) -> Result<(), StoreError> {
        if entry.region != self.region {
            return Err(StoreError::Unavailable);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.failing {
            return Err(StoreError::Unavailable);
        }
        state.entries.push(entry.clone());
        Ok(())
    }

    fn read_all(&self) -> Result<Vec<IdentityLedgerEntry>, StoreError> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.failing {
            return Err(StoreError::Unavailable);
        }
        Ok(state.entries.clone())
    }
}

/// Writes ledger entries for a store. Without a ledger nothing is written (a store used
/// on its own, in tests); every regional deployment attaches its region's ledger.
#[derive(Clone)]
pub struct IdentityRecorder {
    ledger: Arc<dyn IdentityLedgerSink>,
    rng: Arc<dyn SecureRandom>,
}

impl IdentityRecorder {
    pub fn new(ledger: Arc<dyn IdentityLedgerSink>, rng: Arc<dyn SecureRandom>) -> Self {
        Self { ledger, rng }
    }

    pub fn ledger(&self) -> &Arc<dyn IdentityLedgerSink> {
        &self.ledger
    }

    /// A fresh entry id.
    pub fn entry_id(&self) -> Result<Uuid, StoreError> {
        let bytes: [u8; 16] =
            random_array(self.rng.as_ref()).map_err(|_| StoreError::Unavailable)?;
        Ok(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }

    /// Record `revocation` inside the caller's transaction: the entry is appended, and
    /// `applied` gets its id. Returns the id the change records as applied (the restricted
    /// functions of the database refuse a change without one), or an error when the
    /// change may not go ahead. A sign-out always goes ahead: when the ledger cannot take
    /// it, it still gets an id, which no ledger entry names.
    pub fn record(
        &self,
        applied: &mut HashSet<Uuid>,
        revocation: IdentityRevocation,
        now: UnixTime,
    ) -> Result<Uuid, StoreError> {
        let entry_id = self.entry_id()?;
        self.append(entry_id, revocation, now)?;
        applied.insert(entry_id);
        Ok(entry_id)
    }

    /// Append the entry `entry_id` (from [`Self::entry_id`]), for a change that learns
    /// what it ends only in its own transaction (a reused refresh secret). The same rule
    /// as [`Self::record`]: a sign-out goes ahead without the ledger, anything else is
    /// refused.
    pub fn append(
        &self,
        entry_id: Uuid,
        revocation: IdentityRevocation,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        let durability = revocation.durability();
        let kind = revocation.kind();
        if matches!(revocation, IdentityRevocation::RegionalMember { .. })
            && !self.ledger.requires_full_replay()
        {
            return Err(StoreError::Unavailable);
        }
        if matches!(revocation, IdentityRevocation::RegionalBinding(_))
            && !self.ledger.supports_regional_bindings()
        {
            return Err(StoreError::Unavailable);
        }
        let written = self.ledger.append_locked(&IdentityLedgerEntry {
            entry_id,
            region: self.ledger.region(),
            revoked_at: now,
            revocation,
        });
        match (written, durability) {
            (Ok(()), _) => Ok(()),
            (Err(_), Durability::SignOut) => {
                tracing::warn!(
                    name: "auth.ledger_unavailable",
                    kind,
                    outcome = "signed_out",
                    "identity ledger unavailable; signed out anyway (a restore signs every \
                     restored session out)"
                );
                Ok(())
            }
            (Err(err), Durability::Required) => {
                tracing::warn!(
                    name: "auth.ledger_unavailable",
                    kind,
                    outcome = "refused",
                    "identity ledger unavailable; change refused until it can be recorded"
                );
                Err(err)
            }
        }
    }
}

/// What a restore reconcile did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IdentityReconcile {
    /// Ledger entries the restored database lacked, made again.
    pub redone: usize,
    /// Sessions and native sign-ins signed out because they were issued before the
    /// restore point (the safe default for what cannot be recorded).
    pub signed_out: usize,
    /// Whether the store was fenced and is now open again.
    pub lifted: bool,
}

/// The restore side of an identity store.
pub trait IdentityRestore: Send + Sync {
    /// The restore path: fence the store right after restoring the database, before
    /// anything serves from it.
    fn mark_restored(&self) -> Result<(), StoreError>;
    /// Whether the store is fenced: restored, or waiting for its reconcile.
    fn fenced(&self) -> Result<bool, StoreError>;
    /// Every ledger entry older than this is applied (`None`: read the whole ledger).
    fn checkpoint(&self) -> Result<Option<UnixTime>, StoreError>;
    /// Startup, when the store is not fenced: make again only the entries of `ledger` the
    /// store lacks (a change whose commit failed after its append), each recorded as
    /// applied, and move the checkpoint. Nothing else is fenced or signed out. Returns
    /// `Ok(None)` if the store is (or concurrently became) fenced; otherwise
    /// `Ok(Some(redone))`.
    fn apply_missing(
        &self,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> Result<Option<usize>, StoreError>;
    /// Make every entry of `ledger` the store lacks again, sign out what was issued before
    /// the restore point, move the checkpoint, and lift the fence. Safe to run again after
    /// a failure.
    fn reconcile_identity(
        &self,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> Result<IdentityReconcile, StoreError>;
}

/// The memory stores cannot replay regional removals. Never move their
/// checkpoints or lift their fences past an unsupported entry.
pub(super) fn check_memory_ledger(ledger: &[IdentityLedgerEntry]) -> Result<(), StoreError> {
    if ledger
        .iter()
        .any(|entry| entry.revocation.tables() == IdentityTables::RegionalBindings)
    {
        return Err(StoreError::Unavailable);
    }
    Ok(())
}

/// The entries of `ledger` for `region` and `tables`, oldest first, each id once.
pub fn entries_for(
    ledger: &[IdentityLedgerEntry],
    region: Option<HomeRegion>,
    tables: IdentityTables,
) -> Vec<&IdentityLedgerEntry> {
    let mut seen = HashSet::new();
    let mut entries: Vec<&IdentityLedgerEntry> = ledger
        .iter()
        .filter(|entry| region.is_none_or(|region| entry.region == region))
        .filter(|entry| entry.revocation.tables() == tables)
        .filter(|entry| seen.insert(entry.entry_id))
        .collect();
    entries.sort_by_key(|entry| entry.revoked_at);
    entries
}

/// The newest time in the ledger, if it has an entry.
pub fn newest(ledger: &[IdentityLedgerEntry]) -> Option<UnixTime> {
    ledger.iter().map(|entry| entry.revoked_at).max()
}

/// Run the reconcile on every store of a region, the session tables first. Each store is
/// fenced until its own reconcile succeeds.
pub fn reconcile_region(
    stores: &[&dyn IdentityRestore],
    ledger: &dyn IdentityLedgerSink,
    now: UnixTime,
) -> Result<IdentityReconcile, StoreError> {
    let mut total = IdentityReconcile::default();
    for store in stores {
        let entries = ledger.read_since(store.checkpoint()?)?;
        let done = store.reconcile_identity(&entries, now)?;
        total.redone += done.redone;
        total.signed_out += done.signed_out;
        total.lifted |= done.lifted;
    }
    tracing::info!(
        name: "auth.restore_reconcile",
        region = ledger.region().as_str(),
        redone = total.redone,
        signed_out = total.signed_out,
        outcome = "reconciled",
        "identity ledger applied after a restore"
    );
    Ok(total)
}

/// What [`startup`] found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Startup {
    /// Restored, or waiting for its reconcile: nothing is served until
    /// [`reconcile_region`] has run.
    Fenced,
    /// Serving. `redone` entries the store lacked were made again.
    Ready { redone: usize },
}

/// Bring an identity store up against the region's ledger, before it serves. A fenced
/// store stays fenced. Otherwise the entries it lacks are made again, and only those: a
/// change that failed to commit after its append ends what it names and nothing else. A
/// ledger that cannot be read fails startup.
pub fn startup(
    store: &dyn IdentityRestore,
    ledger: &dyn IdentityLedgerSink,
    now: UnixTime,
) -> Result<Startup, StoreError> {
    if store.fenced()? {
        tracing::warn!(
            name: "auth.restore_fence_set",
            region = ledger.region().as_str(),
            "identity store fenced until the restore reconcile applies the ledger"
        );
        return Ok(Startup::Fenced);
    }
    let entries = ledger.read_since(store.checkpoint()?)?;
    let Some(redone) = store.apply_missing(&entries, now)? else {
        tracing::warn!(
            name: "auth.restore_fence_set",
            region = ledger.region().as_str(),
            "identity store fenced until the restore reconcile applies the ledger"
        );
        return Ok(Startup::Fenced);
    };
    if redone > 0 {
        tracing::warn!(
            name: "auth.ledger_entries_applied",
            region = ledger.region().as_str(),
            redone,
            "identity ledger entries whose change did not commit were made at startup"
        );
    }
    Ok(Startup::Ready { redone })
}

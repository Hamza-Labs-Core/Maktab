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
//! the same transaction (`auth_ledger_applied`, or the in-memory store's state). After a
//! restore:
//!
//! 1. The restore path fences the identity store before anything serves from it
//!    ([`IdentityRestore::mark_restored`], `auth_restore_fence()`), and startup fences it
//!    whenever the ledger names an entry the database has not applied
//!    ([`IdentityRestore::fence_unreconciled`]). While fenced, no one can sign in, and no
//!    session, refresh or sign-in transaction is honored.
//! 2. The reconcile ([`IdentityRestore::reconcile_identity`]) makes every entry the
//!    database lacks again, then, as the safe default for what cannot be recorded (a
//!    refresh secret spent after the backup, a session touched or rotated after it, a
//!    record that failed), signs out every session and native sign-in issued before the
//!    later of the restore point and the newest ledger entry. Everyone signs in again;
//!    devices, memberships and bindings keep what the ledger says.
//! 3. Only then is the fence lifted.
//!
//! Sign-outs (a session, a native sign-in, an upstream logout) never fail because the
//! ledger cannot be written: step 2 already ends every session a restore brings back, and
//! refusing a sign-out would leave a stolen session working now. A device removal, a
//! membership ending and a binding change outlive step 2, so they fail closed, as Drive's
//! revocations do, and the caller retries.

use super::store::StoreError;
use super::MemberStatus;
use maktab_crypto::{random_array, Mac32, SecureRandom};
use maktab_protocol::auth::{Issuer, UnixTime};
use maktab_protocol::{ActorId, DeviceId, HomeRegion, TenantId};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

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
    /// The organization binding moved to `binding_ver` (ending every session of an older
    /// one), or was turned off (`enabled: false`).
    Binding {
        tenant: TenantId,
        binding_ver: u64,
        enabled: bool,
    },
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
            Self::Member { .. } | Self::Binding { .. } | Self::Device { .. } => {
                Durability::Required
            }
        }
    }

    /// A stable name of the kind, for logs and tests.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Session { .. } => "session",
            Self::SessionsForSid { .. } => "sessions_for_sid",
            Self::Member { .. } => "member",
            Self::Binding { .. } => "binding",
            Self::Family { .. } => "family",
            Self::FamiliesForSid { .. } => "families_for_sid",
            Self::Device { .. } => "device",
        }
    }
}

/// Every kind of [`IdentityRevocation`], by [`IdentityRevocation::kind`].
pub const IDENTITY_KINDS: [&str; 7] = [
    "session",
    "sessions_for_sid",
    "member",
    "binding",
    "family",
    "families_for_sid",
    "device",
];

/// One append-only record in the region's object-locked identity ledger.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentityLedgerEntry {
    /// Recorded as applied (`auth_ledger_applied`) in the transaction of the change, so a
    /// restored database names exactly the entries its backup has.
    pub entry_id: Uuid,
    pub region: HomeRegion,
    pub revoked_at: UnixTime,
    pub revocation: IdentityRevocation,
}

/// The region's object-locked identity ledger, kept outside PostgreSQL (an object-locked
/// bucket in the same region). A restore never rolls it back.
pub trait IdentityLedgerSink: Send + Sync {
    fn region(&self) -> HomeRegion;
    fn append_locked(&self, entry: &IdentityLedgerEntry) -> Result<(), StoreError>;
    fn read_all(&self) -> Result<Vec<IdentityLedgerEntry>, StoreError>;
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

    /// Record `revocation` inside the caller's transaction: `applied` gets the entry id
    /// first, then the entry is appended. Returns whether the change may go ahead: always
    /// for a sign-out, and for anything else only once the ledger has the entry.
    pub fn record(
        &self,
        applied: &mut HashSet<Uuid>,
        revocation: IdentityRevocation,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        let durability = revocation.durability();
        let kind = revocation.kind();
        let written = self.entry_id().and_then(|entry_id| {
            self.ledger.append_locked(&IdentityLedgerEntry {
                entry_id,
                region: self.ledger.region(),
                revoked_at: now,
                revocation,
            })?;
            Ok(entry_id)
        });
        match (written, durability) {
            (Ok(entry_id), _) => {
                applied.insert(entry_id);
                Ok(())
            }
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
    /// Startup: fence the store if `ledger` names an entry of its tables it has not
    /// applied. Returns whether it is fenced now.
    fn fence_unreconciled(&self, ledger: &[IdentityLedgerEntry]) -> Result<bool, StoreError>;
    /// Make every entry of `ledger` the store lacks again, sign out what was issued before
    /// the restore point, and lift the fence. Safe to run again after a failure.
    fn reconcile_identity(
        &self,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> Result<IdentityReconcile, StoreError>;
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
    let entries = ledger.read_all()?;
    let mut total = IdentityReconcile::default();
    for store in stores {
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

//! Regional native-grant storage contract and an atomic in-memory implementation.
//!
//! Each method maps onto one statement or restricted function in
//! `migrations/0402_devices.sql`. `consume_native_tx`, `rotate_refresh`, `revoke_device`
//! and `reserve_jti` must each be one atomic statement or locked transaction, so racing
//! requests (on any replica) succeed at most once. Every in-memory method runs under one
//! lock, which gives the same atomicity.

use crate::auth::ledger::{
    check_memory_ledger, checkpoint_after, entries_for, newest, startup, IdentityLedgerEntry,
    IdentityReconcile, IdentityRecorder, IdentityRestore, IdentityRevocation, IdentityTables,
};
use crate::auth::store::StoreError;
use maktab_crypto::dpop::Thumbprint;
use maktab_crypto::{Mac32, SealedBox};
use maktab_protocol::auth::{Assurance, ClientId, Issuer, UnixTime};
use maktab_protocol::native::{NativeClientKind, NativeRedirect};
use maktab_protocol::{ActorId, DeviceId, HomeRegion, TenantId};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceStatus {
    Active,
    Revoked,
}

/// `devices` row: one installation proof key enrolled for one member.
#[derive(Clone, Debug)]
pub struct DeviceRecord {
    pub tenant_id: TenantId,
    pub actor_id: ActorId,
    pub device_id: DeviceId,
    pub jkt: Thumbprint,
    pub client: NativeClientKind,
    pub status: DeviceStatus,
    pub created_at: UnixTime,
    pub revoked_at: Option<UnixTime>,
}

impl DeviceRecord {
    pub fn is_active(&self) -> bool {
        self.status == DeviceStatus::Active && self.revoked_at.is_none()
    }
}

/// How a native transaction completes.
#[derive(Clone, Debug)]
pub enum NativeFlow {
    /// RFC 8252 authorization code: challenge, nonce digest, state MAC and exact redirect.
    AuthorizationCode {
        redirect: NativeRedirect,
        challenge: String,
        nonce_hash: Mac32,
        state_mac: Mac32,
    },
    /// RFC 8628 brokered device code, sealed regionally, with the broker's pacing.
    DeviceCode {
        device_code_box: SealedBox,
        interval_secs: u64,
        next_poll: UnixTime,
    },
}

/// `native_tx` row. No raw state, nonce, verifier or device code.
#[derive(Clone, Debug)]
pub struct NativeTxRecord {
    pub id: Uuid,
    pub tenant_id: TenantId,
    pub region: HomeRegion,
    pub client: NativeClientKind,
    pub client_id: ClientId,
    pub issuer: Issuer,
    pub jkt: Thumbprint,
    pub binding_ver: u64,
    pub flow: NativeFlow,
    pub expires_at: UnixTime,
    pub used_at: Option<UnixTime>,
}

/// `grant_families` row: one login on one device.
#[derive(Clone, Debug)]
pub struct GrantFamilyRecord {
    pub id: Uuid,
    pub tenant_id: TenantId,
    pub device_id: DeviceId,
    pub sid_mac: Mac32,
    pub jkt: Thumbprint,
    pub policy_ver: u64,
    pub assurance: Assurance,
    pub auth_time: UnixTime,
    pub absolute_until: UnixTime,
    pub revoked_at: Option<UnixTime>,
    /// Sealed upstream grant kept only for best-effort upstream revocation.
    pub upstream_box: Option<SealedBox>,
}

impl GrantFamilyRecord {
    pub fn is_active(&self, now: UnixTime) -> bool {
        self.revoked_at.is_none() && now < self.absolute_until
    }
}

/// `refreshes` row. Only the keyed digest of the opaque secret is stored; spent rows are
/// kept until the family expires so reuse can be detected.
#[derive(Clone, Debug)]
pub struct RefreshRecord {
    pub handle_mac: Mac32,
    pub family_id: Uuid,
    pub generation: u64,
    pub spent_at: Option<UnixTime>,
    pub idle_until: UnixTime,
}

/// Result of a single-use refresh transition.
#[derive(Clone, Debug)]
pub enum RotationOutcome {
    Rotated {
        family: GrantFamilyRecord,
        successor: RefreshRecord,
    },
    /// A spent secret came back with a valid bound proof: the family is now revoked.
    ReusedFamilyRevoked {
        family: GrantFamilyRecord,
    },
    Invalid,
}

/// Everything a device removal revoked in one transaction.
#[derive(Clone, Debug)]
pub struct RevokedDevice {
    pub device: DeviceRecord,
    pub families: Vec<GrantFamilyRecord>,
    pub pending_transactions: usize,
}

pub trait NativeStore: Send + Sync {
    fn insert_native_tx(&self, record: NativeTxRecord) -> Result<(), StoreError>;
    fn find_native_tx(&self, id: Uuid) -> Result<Option<NativeTxRecord>, StoreError>;
    /// `UPDATE native_tx SET used_at = now WHERE id = $1 AND jkt = $2 AND used_at IS NULL
    /// AND expires_at > now RETURNING *`.
    fn consume_native_tx(
        &self,
        id: Uuid,
        jkt: &Thumbprint,
        now: UnixTime,
    ) -> Result<Option<NativeTxRecord>, StoreError>;
    /// Persist the broker's pacing for a live device-code transaction.
    fn set_device_poll(
        &self,
        id: Uuid,
        interval_secs: u64,
        next_poll: UnixTime,
    ) -> Result<(), StoreError>;
    /// `auth_claim_device_poll`: atomically take the next poll slot (live device-code
    /// transaction of this key whose `next_poll <= now`), holding it for one interval.
    /// `false` means another poll owns the slot or it is not due yet.
    fn claim_device_poll(
        &self,
        id: Uuid,
        jkt: &Thumbprint,
        now: UnixTime,
    ) -> Result<bool, StoreError>;

    fn insert_device(&self, record: DeviceRecord) -> Result<(), StoreError>;
    fn find_device(
        &self,
        tenant: TenantId,
        device: DeviceId,
    ) -> Result<Option<DeviceRecord>, StoreError>;
    fn find_device_by_jkt(
        &self,
        tenant: TenantId,
        jkt: &Thumbprint,
    ) -> Result<Option<DeviceRecord>, StoreError>;
    fn devices_for_actor(
        &self,
        tenant: TenantId,
        actor: ActorId,
    ) -> Result<Vec<DeviceRecord>, StoreError>;

    /// `auth_insert_family`: insert a family and its first refresh digest atomically while
    /// holding the device row, so it serializes with [`NativeStore::revoke_device`]. Fails
    /// with [`StoreError::Conflict`] unless the device is active for the family's key.
    ///
    /// Lock order is device, then transaction, then family (as in `auth_revoke_device`):
    /// never call this in the same database transaction as `consume_native_tx`, which
    /// locks the transaction row first, unless the device row was locked before it.
    fn insert_family(
        &self,
        family: GrantFamilyRecord,
        first: RefreshRecord,
    ) -> Result<(), StoreError>;
    fn find_family(&self, id: Uuid) -> Result<Option<GrantFamilyRecord>, StoreError>;
    /// Read-only lookup of a refresh digest and its family.
    fn find_refresh(
        &self,
        handle_mac: &Mac32,
    ) -> Result<Option<(RefreshRecord, GrantFamilyRecord)>, StoreError>;
    /// One locked transaction: validate device and family for `jkt`, then either spend the
    /// presented secret and insert `successor_mac` as the next generation, or (if it was
    /// already spent) revoke the whole family.
    fn rotate_refresh(
        &self,
        presented: &Mac32,
        jkt: &Thumbprint,
        successor_mac: Mac32,
        idle_secs: u64,
        now: UnixTime,
    ) -> Result<RotationOutcome, StoreError>;
    /// Revoke one family (for example after a failed live recheck).
    fn revoke_family(&self, id: Uuid, now: UnixTime) -> Result<(), StoreError>;
    /// Revoke a device, all of its families and pending transactions for its key.
    fn revoke_device(
        &self,
        tenant: TenantId,
        device: DeviceId,
        now: UnixTime,
    ) -> Result<Option<RevokedDevice>, StoreError>;
    /// `auth_revoke_families_for_sid`: upstream back-channel logout for one upstream
    /// session. Returns the newly revoked family ids.
    fn revoke_families_for_sid(
        &self,
        sid_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Vec<Uuid>, StoreError>;
}

/// Region-wide atomic `(jkt, jti)` reservation. Must fail closed: an unreachable or
/// non-durable store is `Err(Unavailable)`, never `Ok(true)`.
pub trait ReplayStore: Send + Sync {
    /// `INSERT .. ON CONFLICT DO NOTHING`: `true` only for the first reservation.
    fn reserve_jti(
        &self,
        jkt: &Thumbprint,
        jti_digest: &Mac32,
        expires_at: UnixTime,
        now: UnixTime,
    ) -> Result<bool, StoreError>;
}

#[derive(Clone, Default)]
struct MemoryState {
    native_tx: HashMap<Uuid, NativeTxRecord>,
    devices: HashMap<(TenantId, DeviceId), DeviceRecord>,
    families: HashMap<Uuid, GrantFamilyRecord>,
    refreshes: HashMap<Mac32, RefreshRecord>,
    replay: HashMap<(Thumbprint, Mac32), UnixTime>,
    /// `auth_ledger_applied`: the identity ledger entries this state has.
    applied: HashSet<Uuid>,
    /// `auth_restore_state.reconcile_pending`.
    restore_pending: bool,
    /// `auth_restore_state.ledger_checkpoint`: every ledger entry older than it is applied.
    checkpoint: Option<UnixTime>,
    unavailable: bool,
    replay_unavailable: bool,
}

/// A copy of the whole store: a backup ([`InMemoryNativeStore::snapshot`]).
#[derive(Clone)]
pub struct NativeSnapshot(MemoryState);

/// Lock-protected in-memory native store shared by every replica in a test region.
#[derive(Default)]
pub struct InMemoryNativeStore {
    state: Mutex<MemoryState>,
    recorder: Option<IdentityRecorder>,
}

impl InMemoryNativeStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<MutexGuard<'_, MemoryState>, StoreError> {
        let state = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        if state.unavailable {
            return Err(StoreError::Unavailable);
        }
        Ok(state)
    }

    fn admin(&self) -> MutexGuard<'_, MemoryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Write every revocation to `recorder`'s identity ledger (see
    /// [`crate::auth::ledger`]).
    pub fn with_identity_ledger(mut self, recorder: IdentityRecorder, now: UnixTime) -> Self {
        let ledger = recorder.ledger().clone();
        self.recorder = Some(recorder);
        // Startup: make the entries the store lacks. A ledger that cannot be read leaves
        // the store fenced until the reconcile has run.
        if startup(&self, ledger.as_ref(), now).is_err() {
            self.admin().restore_pending = true;
        }
        self
    }

    /// [`Self::lock`] for signing in and for using a sign-in: refused while a restore waits
    /// for its reconcile. Revocations take [`Self::lock`].
    fn serving(&self) -> Result<MutexGuard<'_, MemoryState>, StoreError> {
        let state = self.lock()?;
        if state.restore_pending {
            return Err(StoreError::Unavailable);
        }
        Ok(state)
    }

    fn record(
        &self,
        state: &mut MemoryState,
        revocation: IdentityRevocation,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        match &self.recorder {
            Some(recorder) => recorder
                .record(&mut state.applied, revocation, now)
                .map(|_| ()),
            None => Ok(()),
        }
    }

    /// A backup of the whole store.
    pub fn snapshot(&self) -> NativeSnapshot {
        NativeSnapshot(self.admin().clone())
    }

    /// Go back to `snapshot`, as a database restore does, and fence the store until the
    /// reconcile.
    pub fn restore(&self, snapshot: &NativeSnapshot) {
        let mut state = self.admin();
        let (unavailable, replay_unavailable) = (state.unavailable, state.replay_unavailable);
        *state = snapshot.0.clone();
        state.unavailable = unavailable;
        state.replay_unavailable = replay_unavailable;
        state.restore_pending = true;
    }

    pub fn restore_pending(&self) -> bool {
        self.admin().restore_pending
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    pub fn set_replay_unavailable(&self, unavailable: bool) {
        self.admin().replay_unavailable = unavailable;
    }

    pub fn devices(&self) -> Vec<DeviceRecord> {
        self.admin().devices.values().cloned().collect()
    }

    pub fn families(&self) -> Vec<GrantFamilyRecord> {
        self.admin().families.values().cloned().collect()
    }

    pub fn refreshes(&self) -> Vec<RefreshRecord> {
        self.admin().refreshes.values().cloned().collect()
    }

    pub fn transactions(&self) -> Vec<NativeTxRecord> {
        self.admin().native_tx.values().cloned().collect()
    }

    pub fn replay_reservations(&self) -> usize {
        self.admin().replay.len()
    }

    /// Simulate direct storage tampering in tests.
    pub fn modify_transactions(&self, mut edit: impl FnMut(&mut NativeTxRecord)) {
        for record in self.admin().native_tx.values_mut() {
            edit(record);
        }
    }
}

fn revoke_family_locked(
    state: &mut MemoryState,
    id: Uuid,
    now: UnixTime,
) -> Option<GrantFamilyRecord> {
    let family = state.families.get_mut(&id)?;
    if family.revoked_at.is_none() {
        family.revoked_at = Some(now);
    }
    Some(family.clone())
}

impl NativeStore for InMemoryNativeStore {
    fn insert_native_tx(&self, record: NativeTxRecord) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        if state.native_tx.contains_key(&record.id) {
            return Err(StoreError::Conflict);
        }
        state.native_tx.insert(record.id, record);
        Ok(())
    }

    fn find_native_tx(&self, id: Uuid) -> Result<Option<NativeTxRecord>, StoreError> {
        Ok(self.serving()?.native_tx.get(&id).cloned())
    }

    fn consume_native_tx(
        &self,
        id: Uuid,
        jkt: &Thumbprint,
        now: UnixTime,
    ) -> Result<Option<NativeTxRecord>, StoreError> {
        let mut state = self.serving()?;
        let Some(record) = state.native_tx.get_mut(&id) else {
            return Ok(None);
        };
        if record.jkt != *jkt || record.used_at.is_some() || now >= record.expires_at {
            return Ok(None);
        }
        record.used_at = Some(now);
        Ok(Some(record.clone()))
    }

    fn set_device_poll(
        &self,
        id: Uuid,
        interval_secs: u64,
        next_poll: UnixTime,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        if let Some(record) = state.native_tx.get_mut(&id) {
            if let NativeFlow::DeviceCode {
                interval_secs: interval,
                next_poll: next,
                ..
            } = &mut record.flow
            {
                *interval = interval_secs;
                *next = next_poll;
            }
        }
        Ok(())
    }

    fn claim_device_poll(
        &self,
        id: Uuid,
        jkt: &Thumbprint,
        now: UnixTime,
    ) -> Result<bool, StoreError> {
        let mut state = self.lock()?;
        let Some(record) = state.native_tx.get_mut(&id) else {
            return Ok(false);
        };
        if record.jkt != *jkt || record.used_at.is_some() || now >= record.expires_at {
            return Ok(false);
        }
        match &mut record.flow {
            NativeFlow::DeviceCode {
                interval_secs,
                next_poll,
                ..
            } if *next_poll <= now => {
                *next_poll = now.plus(*interval_secs);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn insert_device(&self, record: DeviceRecord) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        let key = (record.tenant_id, record.device_id);
        let duplicate_key = state
            .devices
            .values()
            .any(|device| device.tenant_id == record.tenant_id && device.jkt == record.jkt);
        if state.devices.contains_key(&key) || duplicate_key {
            return Err(StoreError::Conflict);
        }
        state.devices.insert(key, record);
        Ok(())
    }

    fn find_device(
        &self,
        tenant: TenantId,
        device: DeviceId,
    ) -> Result<Option<DeviceRecord>, StoreError> {
        Ok(self.lock()?.devices.get(&(tenant, device)).cloned())
    }

    fn find_device_by_jkt(
        &self,
        tenant: TenantId,
        jkt: &Thumbprint,
    ) -> Result<Option<DeviceRecord>, StoreError> {
        Ok(self
            .lock()?
            .devices
            .values()
            .find(|device| device.tenant_id == tenant && device.jkt == *jkt)
            .cloned())
    }

    fn devices_for_actor(
        &self,
        tenant: TenantId,
        actor: ActorId,
    ) -> Result<Vec<DeviceRecord>, StoreError> {
        let mut devices: Vec<DeviceRecord> = self
            .lock()?
            .devices
            .values()
            .filter(|device| device.tenant_id == tenant && device.actor_id == actor)
            .cloned()
            .collect();
        devices.sort_by_key(|device| (device.created_at, device.device_id.0));
        Ok(devices)
    }

    fn insert_family(
        &self,
        family: GrantFamilyRecord,
        first: RefreshRecord,
    ) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        let device_active = state
            .devices
            .get(&(family.tenant_id, family.device_id))
            .is_some_and(|device| device.is_active() && device.jkt == family.jkt);
        if !device_active
            || state.families.contains_key(&family.id)
            || state.refreshes.contains_key(&first.handle_mac)
            || first.family_id != family.id
        {
            return Err(StoreError::Conflict);
        }
        state.refreshes.insert(first.handle_mac, first);
        state.families.insert(family.id, family);
        Ok(())
    }

    fn find_family(&self, id: Uuid) -> Result<Option<GrantFamilyRecord>, StoreError> {
        Ok(self.serving()?.families.get(&id).cloned())
    }

    fn find_refresh(
        &self,
        handle_mac: &Mac32,
    ) -> Result<Option<(RefreshRecord, GrantFamilyRecord)>, StoreError> {
        let state = self.serving()?;
        Ok(state.refreshes.get(handle_mac).and_then(|refresh| {
            state
                .families
                .get(&refresh.family_id)
                .map(|family| (refresh.clone(), family.clone()))
        }))
    }

    fn rotate_refresh(
        &self,
        presented: &Mac32,
        jkt: &Thumbprint,
        successor_mac: Mac32,
        idle_secs: u64,
        now: UnixTime,
    ) -> Result<RotationOutcome, StoreError> {
        let mut state = self.serving()?;
        let Some(refresh) = state.refreshes.get(presented).cloned() else {
            return Ok(RotationOutcome::Invalid);
        };
        let Some(family) = state.families.get(&refresh.family_id).cloned() else {
            return Ok(RotationOutcome::Invalid);
        };
        // An invalid or foreign proof can never act on (or revoke) this family.
        if family.jkt != *jkt {
            return Ok(RotationOutcome::Invalid);
        }
        let device_active = state
            .devices
            .get(&(family.tenant_id, family.device_id))
            .is_some_and(|device| device.is_active() && device.jkt == *jkt);
        if !device_active || !family.is_active(now) {
            return Ok(RotationOutcome::Invalid);
        }
        if refresh.spent_at.is_some() {
            let revocation = IdentityRevocation::Family {
                tenant: family.tenant_id,
                family: family.id,
            };
            self.record(&mut state, revocation, now)?;
            let revoked =
                revoke_family_locked(&mut state, family.id, now).ok_or(StoreError::Unavailable)?;
            return Ok(RotationOutcome::ReusedFamilyRevoked { family: revoked });
        }
        if now >= refresh.idle_until {
            return Ok(RotationOutcome::Invalid);
        }
        if state.refreshes.contains_key(&successor_mac) {
            return Err(StoreError::Conflict);
        }
        if let Some(spent) = state.refreshes.get_mut(presented) {
            spent.spent_at = Some(now);
        }
        let successor = RefreshRecord {
            handle_mac: successor_mac,
            family_id: family.id,
            generation: refresh.generation + 1,
            spent_at: None,
            idle_until: now.plus(idle_secs).min(family.absolute_until),
        };
        state.refreshes.insert(successor_mac, successor.clone());
        Ok(RotationOutcome::Rotated { family, successor })
    }

    fn revoke_family(&self, id: Uuid, now: UnixTime) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        let Some(tenant) = state
            .families
            .get(&id)
            .filter(|family| family.revoked_at.is_none())
            .map(|family| family.tenant_id)
        else {
            return Ok(());
        };
        let revocation = IdentityRevocation::Family { tenant, family: id };
        self.record(&mut state, revocation, now)?;
        revoke_family_locked(&mut state, id, now);
        Ok(())
    }

    fn revoke_device(
        &self,
        tenant: TenantId,
        device: DeviceId,
        now: UnixTime,
    ) -> Result<Option<RevokedDevice>, StoreError> {
        let mut state = self.lock()?;
        if !state.devices.contains_key(&(tenant, device)) {
            return Ok(None);
        }
        self.record(
            &mut state,
            IdentityRevocation::Device { tenant, device },
            now,
        )?;
        Ok(revoke_device_locked(&mut state, tenant, device, now))
    }

    fn revoke_families_for_sid(
        &self,
        sid_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Vec<Uuid>, StoreError> {
        let mut state = self.lock()?;
        let revocation = IdentityRevocation::FamiliesForSid { sid_mac: *sid_mac };
        self.record(&mut state, revocation, now)?;
        Ok(revoke_sid_locked(&mut state, sid_mac, now))
    }
}

fn revoke_device_locked(
    state: &mut MemoryState,
    tenant: TenantId,
    device: DeviceId,
    now: UnixTime,
) -> Option<RevokedDevice> {
    {
        let record = state.devices.get_mut(&(tenant, device))?;
        if record.status == DeviceStatus::Active {
            record.status = DeviceStatus::Revoked;
            record.revoked_at = Some(now);
        }
    }
    let record = state.devices.get(&(tenant, device))?.clone();
    let mut families = Vec::new();
    for family in state.families.values_mut() {
        if family.tenant_id == tenant && family.device_id == device {
            if family.revoked_at.is_none() {
                family.revoked_at = Some(now);
            }
            families.push(family.clone());
        }
    }
    let mut pending_transactions = 0;
    for transaction in state.native_tx.values_mut() {
        if transaction.tenant_id == tenant
            && transaction.jkt == record.jkt
            && transaction.used_at.is_none()
            && now < transaction.expires_at
        {
            transaction.used_at = Some(now);
            pending_transactions += 1;
        }
    }
    Some(RevokedDevice {
        device: record,
        families,
        pending_transactions,
    })
}

fn revoke_sid_locked(state: &mut MemoryState, sid_mac: &Mac32, now: UnixTime) -> Vec<Uuid> {
    let mut revoked = Vec::new();
    for family in state.families.values_mut() {
        if family.sid_mac == *sid_mac && family.revoked_at.is_none() {
            family.revoked_at = Some(now);
            revoked.push(family.id);
        }
    }
    revoked
}

/// Make one ledger entry of the native tables again. Whether it was one of them.
fn redo_locked(state: &mut MemoryState, revocation: &IdentityRevocation, now: UnixTime) -> bool {
    match revocation {
        IdentityRevocation::Family { family, .. } => {
            revoke_family_locked(state, *family, now);
        }
        IdentityRevocation::FamiliesForSid { sid_mac } => {
            revoke_sid_locked(state, sid_mac, now);
        }
        IdentityRevocation::Device { tenant, device } => {
            revoke_device_locked(state, *tenant, *device, now);
        }
        _ => return false,
    }
    true
}

impl InMemoryNativeStore {
    /// Make every entry of `ledger` the state lacks again. How many.
    fn redo_missing(
        &self,
        state: &mut MemoryState,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> usize {
        let region = self.recorder.as_ref().map(|r| r.ledger().region());
        let mut redone = 0;
        for entry in entries_for(ledger, region, IdentityTables::Native) {
            if !state.applied.contains(&entry.entry_id)
                && redo_locked(state, &entry.revocation, now)
            {
                state.applied.insert(entry.entry_id);
                redone += 1;
            }
        }
        if let Some(checkpoint) = checkpoint_after(ledger) {
            state.checkpoint = state.checkpoint.max(Some(checkpoint));
        }
        redone
    }
}

impl IdentityRestore for InMemoryNativeStore {
    fn mark_restored(&self) -> Result<(), StoreError> {
        self.lock()?.restore_pending = true;
        Ok(())
    }

    fn fenced(&self) -> Result<bool, StoreError> {
        Ok(self.lock()?.restore_pending)
    }

    fn checkpoint(&self) -> Result<Option<UnixTime>, StoreError> {
        Ok(self.lock()?.checkpoint)
    }

    fn apply_missing(
        &self,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> Result<Option<usize>, StoreError> {
        check_memory_ledger(ledger)?;
        let mut state = self.lock()?;
        if state.restore_pending {
            return Ok(None);
        }
        Ok(Some(self.redo_missing(&mut state, ledger, now)))
    }

    fn reconcile_identity(
        &self,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> Result<IdentityReconcile, StoreError> {
        check_memory_ledger(ledger)?;
        let mut state = self.lock()?;
        let redone = self.redo_missing(&mut state, ledger, now);
        let mut done = IdentityReconcile {
            redone,
            ..IdentityReconcile::default()
        };
        if !state.restore_pending {
            return Ok(done);
        }
        // The safe default: a refresh secret spent after the backup is unspent again here,
        // so every native sign-in issued before the restore point (and the newest ledger
        // entry) signs in again. Devices stay enrolled.
        let cutoff = newest(ledger).map_or(now, |newest| newest.max(now));
        for family in state.families.values_mut() {
            if family.revoked_at.is_none() && family.auth_time <= cutoff {
                family.revoked_at = Some(now);
                done.signed_out += 1;
            }
        }
        for transaction in state.native_tx.values_mut() {
            if transaction.used_at.is_none() && now < transaction.expires_at {
                transaction.used_at = Some(now);
            }
        }
        done.lifted = true;
        state.restore_pending = false;
        Ok(done)
    }
}

impl ReplayStore for InMemoryNativeStore {
    fn reserve_jti(
        &self,
        jkt: &Thumbprint,
        jti_digest: &Mac32,
        expires_at: UnixTime,
        now: UnixTime,
    ) -> Result<bool, StoreError> {
        let mut state = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        if state.replay_unavailable || state.unavailable {
            return Err(StoreError::Unavailable);
        }
        state.replay.retain(|_, until| now < *until);
        let key = (*jkt, *jti_digest);
        if state.replay.contains_key(&key) {
            return Ok(false);
        }
        state.replay.insert(key, expires_at);
        Ok(true)
    }
}

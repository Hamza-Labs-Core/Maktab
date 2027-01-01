//! Regional auth storage contract and an atomic in-memory implementation.
//!
//! Each method maps onto one statement or restricted function in
//! `migrations/0401_identity.sql`. Conditional updates (`consume_login_tx`,
//! `rotate_session`, `consume_socket_ticket`) must be single atomic statements so that racing
//! requests succeed at most once.

use super::ledger::{
    check_memory_ledger, checkpoint_after, entries_for, newest, startup, IdentityLedgerEntry,
    IdentityReconcile, IdentityRecorder, IdentityRestore, IdentityRevocation, IdentityTables,
};
use super::{MemberStatus, Membership, OrgBinding, OrgHandle};
use maktab_crypto::{Mac32, SealedBox};
use maktab_protocol::auth::{Assurance, ClientId, Issuer, ReturnRoute, Subject, UnixTime};
use maktab_protocol::{ActorId, HomeRegion, TenantId};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    Unavailable,
    Conflict,
}

/// `login_tx` row. Only digests and sealed values; no raw state, nonce or verifier.
#[derive(Clone, Debug)]
pub struct LoginTransactionRecord {
    pub state_mac: Mac32,
    pub browser_mac: Mac32,
    pub nonce_hash: Mac32,
    pub verifier_box: SealedBox,
    pub tenant_id: TenantId,
    pub region: HomeRegion,
    pub issuer: Issuer,
    pub client_id: ClientId,
    pub redirect_id: u16,
    pub binding_ver: u64,
    pub return_route: ReturnRoute,
    pub expires_at: UnixTime,
    pub used_at: Option<UnixTime>,
}

/// `web_sessions` row. The browser holds the handle; the server keeps only its MAC.
#[derive(Clone, Debug)]
pub struct WebSessionRecord {
    pub handle_mac: Mac32,
    pub session_id: Uuid,
    pub tenant_id: TenantId,
    pub actor_id: ActorId,
    pub issuer: Issuer,
    pub sid_mac: Mac32,
    pub csrf_mac: Mac32,
    pub assurance: Assurance,
    pub auth_time: UnixTime,
    pub binding_ver: u64,
    pub idle_until: UnixTime,
    pub absolute_until: UnixTime,
    pub revoked_at: Option<UnixTime>,
    pub upstream_box: Option<SealedBox>,
}

impl WebSessionRecord {
    pub fn is_active(&self, now: UnixTime) -> bool {
        self.revoked_at.is_none() && now < self.idle_until && now < self.absolute_until
    }
}

pub trait AuthStore: Send + Sync {
    /// Restricted pre-auth lookup: organization binding by opaque handle.
    fn org_binding(&self, handle: &OrgHandle) -> Result<Option<OrgBinding>, StoreError>;
    /// Current binding for a tenant (policy version recheck).
    fn binding_for_tenant(&self, tenant: TenantId) -> Result<Option<OrgBinding>, StoreError>;
    /// Exact, case-sensitive `(iss, sub)` lookup. Never by email.
    fn find_identity(
        &self,
        issuer: &Issuer,
        subject: &Subject,
    ) -> Result<Option<ActorId>, StoreError>;
    fn membership(
        &self,
        tenant: TenantId,
        actor: ActorId,
    ) -> Result<Option<Membership>, StoreError>;

    fn insert_login_tx(&self, record: LoginTransactionRecord) -> Result<(), StoreError>;
    /// Restricted pre-auth lookup by state digest.
    fn find_login_tx(
        &self,
        state_mac: &Mac32,
    ) -> Result<Option<LoginTransactionRecord>, StoreError>;
    /// `UPDATE login_tx SET used_at = now WHERE state_mac = $1 AND browser_mac = $2
    /// AND used_at IS NULL AND expires_at > now RETURNING *`.
    fn consume_login_tx(
        &self,
        state_mac: &Mac32,
        browser_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<LoginTransactionRecord>, StoreError>;

    fn insert_session(&self, record: WebSessionRecord) -> Result<(), StoreError>;
    fn find_session(&self, handle_mac: &Mac32) -> Result<Option<WebSessionRecord>, StoreError>;
    fn touch_session(&self, handle_mac: &Mac32, idle_until: UnixTime) -> Result<(), StoreError>;
    /// Atomically revoke `old` (only if not yet revoked) and insert `new`.
    /// Returns `false` and inserts nothing when `old` was already revoked or missing.
    fn rotate_session(
        &self,
        old: &Mac32,
        new: WebSessionRecord,
        now: UnixTime,
    ) -> Result<bool, StoreError>;
    /// Revoke and return the session if it was not yet revoked.
    fn revoke_session(
        &self,
        handle_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<WebSessionRecord>, StoreError>;
    /// Targeted upstream logout: revoke every live session for `(issuer, sid)`.
    fn revoke_sessions_for_sid(
        &self,
        issuer: &Issuer,
        sid_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Vec<WebSessionRecord>, StoreError>;

    fn insert_socket_ticket(
        &self,
        ticket_mac: Mac32,
        handle_mac: Mac32,
        expires_at: UnixTime,
    ) -> Result<(), StoreError>;
    /// Delete-and-return; a ticket can be consumed at most once and only before expiry.
    fn consume_socket_ticket(
        &self,
        ticket_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<Mac32>, StoreError>;
}

#[derive(Clone, Default)]
struct MemoryState {
    orgs: HashMap<OrgHandle, OrgBinding>,
    identities: HashMap<(Issuer, Subject), ActorId>,
    memberships: HashMap<(TenantId, ActorId), Membership>,
    login_tx: HashMap<Mac32, LoginTransactionRecord>,
    sessions: HashMap<Mac32, WebSessionRecord>,
    socket_tickets: HashMap<Mac32, (Mac32, UnixTime)>,
    /// `auth_ledger_applied`: the identity ledger entries this state has.
    applied: HashSet<Uuid>,
    /// `auth_restore_state.reconcile_pending`: restored and not reconciled yet.
    restore_pending: bool,
    /// `auth_restore_state.ledger_checkpoint`: every ledger entry older than it is applied.
    checkpoint: Option<UnixTime>,
    unavailable: bool,
}

/// A copy of the whole store: a backup ([`InMemoryAuthStore::snapshot`]).
#[derive(Clone)]
pub struct AuthSnapshot(MemoryState);

/// Lock-protected in-memory store. Every trait method runs under one lock, which gives
/// the same atomicity as the conditional SQL statements.
#[derive(Default)]
pub struct InMemoryAuthStore {
    state: Mutex<MemoryState>,
    recorder: Option<IdentityRecorder>,
}

impl InMemoryAuthStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Write every revocation to `recorder`'s identity ledger (see [`super::ledger`]).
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

    fn lock(&self) -> Result<MutexGuard<'_, MemoryState>, StoreError> {
        let state = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        if state.unavailable {
            return Err(StoreError::Unavailable);
        }
        Ok(state)
    }

    /// [`Self::lock`] for signing in and for using a session: refused while a restore
    /// waits for its reconcile. Revocations take [`Self::lock`], so a sign-out still works.
    fn serving(&self) -> Result<MutexGuard<'_, MemoryState>, StoreError> {
        let state = self.lock()?;
        if state.restore_pending {
            return Err(StoreError::Unavailable);
        }
        Ok(state)
    }

    /// Record `revocation` in the ledger under the store lock, before the change.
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
    pub fn snapshot(&self) -> AuthSnapshot {
        AuthSnapshot(self.admin().clone())
    }

    /// Go back to `snapshot`, as a database restore does, and fence the store until the
    /// reconcile ([`IdentityRestore::mark_restored`]).
    pub fn restore(&self, snapshot: &AuthSnapshot) {
        let mut state = self.admin();
        let unavailable = state.unavailable;
        *state = snapshot.0.clone();
        state.unavailable = unavailable;
        state.restore_pending = true;
    }

    /// Whether the store waits for a restore reconcile.
    pub fn restore_pending(&self) -> bool {
        self.admin().restore_pending
    }

    /// Suspend or remove a member (or, `Removed`, delete their account): recorded in the
    /// ledger first, so a restore cannot bring the membership back. Every session of the
    /// member ends at its next request.
    pub fn end_membership(
        &self,
        tenant: TenantId,
        actor: ActorId,
        status: MemberStatus,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        if status == MemberStatus::Active {
            return Err(StoreError::Conflict);
        }
        let mut state = self.lock()?;
        self.record(
            &mut state,
            IdentityRevocation::Member {
                tenant,
                actor,
                status,
            },
            now,
        )?;
        end_member_locked(&mut state, tenant, actor, status);
        Ok(())
    }

    /// Move an organization binding to `binding_ver`, or turn it off: recorded first, so
    /// a restore cannot bring the older binding back.
    pub fn change_binding(
        &self,
        tenant: TenantId,
        binding_ver: u64,
        enabled: bool,
        now: UnixTime,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
        self.record(
            &mut state,
            IdentityRevocation::Binding {
                tenant,
                binding_ver,
                enabled,
            },
            now,
        )?;
        lower_binding_locked(&mut state, tenant, binding_ver, enabled);
        Ok(())
    }

    fn admin(&self) -> MutexGuard<'_, MemoryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn put_org(&self, handle: OrgHandle, binding: OrgBinding) {
        self.admin().orgs.insert(handle, binding);
    }

    /// Bump or set the binding version for every handle of `tenant`.
    pub fn set_binding_ver(&self, tenant: TenantId, binding_ver: u64) {
        for binding in self.admin().orgs.values_mut() {
            if binding.tenant == tenant {
                binding.binding_ver = binding_ver;
            }
        }
    }

    pub fn put_identity(&self, issuer: Issuer, subject: Subject, actor: ActorId) {
        self.admin().identities.insert((issuer, subject), actor);
    }

    pub fn put_membership(&self, membership: Membership) {
        self.admin()
            .memberships
            .insert((membership.tenant, membership.actor), membership);
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        self.admin().unavailable = unavailable;
    }

    pub fn sessions(&self) -> Vec<WebSessionRecord> {
        self.admin().sessions.values().cloned().collect()
    }

    pub fn login_transactions(&self) -> Vec<LoginTransactionRecord> {
        self.admin().login_tx.values().cloned().collect()
    }

    /// Simulate direct storage tampering in tests.
    pub fn modify_login_transactions(&self, mut edit: impl FnMut(&mut LoginTransactionRecord)) {
        for record in self.admin().login_tx.values_mut() {
            edit(record);
        }
    }
}

impl AuthStore for InMemoryAuthStore {
    fn org_binding(&self, handle: &OrgHandle) -> Result<Option<OrgBinding>, StoreError> {
        Ok(self.lock()?.orgs.get(handle).cloned())
    }

    fn binding_for_tenant(&self, tenant: TenantId) -> Result<Option<OrgBinding>, StoreError> {
        Ok(self
            .lock()?
            .orgs
            .values()
            .find(|binding| binding.tenant == tenant)
            .cloned())
    }

    fn find_identity(
        &self,
        issuer: &Issuer,
        subject: &Subject,
    ) -> Result<Option<ActorId>, StoreError> {
        Ok(self
            .lock()?
            .identities
            .get(&(issuer.clone(), subject.clone()))
            .copied())
    }

    fn membership(
        &self,
        tenant: TenantId,
        actor: ActorId,
    ) -> Result<Option<Membership>, StoreError> {
        Ok(self.lock()?.memberships.get(&(tenant, actor)).copied())
    }

    fn insert_login_tx(&self, record: LoginTransactionRecord) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        if state.login_tx.contains_key(&record.state_mac) {
            return Err(StoreError::Conflict);
        }
        state.login_tx.insert(record.state_mac, record);
        Ok(())
    }

    fn find_login_tx(
        &self,
        state_mac: &Mac32,
    ) -> Result<Option<LoginTransactionRecord>, StoreError> {
        Ok(self.serving()?.login_tx.get(state_mac).cloned())
    }

    fn consume_login_tx(
        &self,
        state_mac: &Mac32,
        browser_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<LoginTransactionRecord>, StoreError> {
        let mut state = self.serving()?;
        let Some(record) = state.login_tx.get_mut(state_mac) else {
            return Ok(None);
        };
        if record.browser_mac != *browser_mac
            || record.used_at.is_some()
            || now >= record.expires_at
        {
            return Ok(None);
        }
        record.used_at = Some(now);
        Ok(Some(record.clone()))
    }

    fn insert_session(&self, record: WebSessionRecord) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        if state.sessions.contains_key(&record.handle_mac)
            || state
                .sessions
                .values()
                .any(|existing| existing.session_id == record.session_id)
        {
            return Err(StoreError::Conflict);
        }
        state.sessions.insert(record.handle_mac, record);
        Ok(())
    }

    fn find_session(&self, handle_mac: &Mac32) -> Result<Option<WebSessionRecord>, StoreError> {
        Ok(self.serving()?.sessions.get(handle_mac).cloned())
    }

    fn touch_session(&self, handle_mac: &Mac32, idle_until: UnixTime) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        if let Some(record) = state.sessions.get_mut(handle_mac) {
            if record.revoked_at.is_none() {
                record.idle_until = idle_until.min(record.absolute_until);
            }
        }
        Ok(())
    }

    fn rotate_session(
        &self,
        old: &Mac32,
        new: WebSessionRecord,
        now: UnixTime,
    ) -> Result<bool, StoreError> {
        let mut state = self.serving()?;
        if state.sessions.contains_key(&new.handle_mac) {
            return Err(StoreError::Conflict);
        }
        let tenant = match state.sessions.get(old) {
            Some(record) if record.revoked_at.is_none() => record.tenant_id,
            _ => return Ok(false),
        };
        let revocation = IdentityRevocation::Session {
            tenant,
            handle_mac: *old,
        };
        self.record(&mut state, revocation, now)?;
        if let Some(record) = state.sessions.get_mut(old) {
            record.revoked_at = Some(now);
        }
        state.sessions.insert(new.handle_mac, new);
        Ok(true)
    }

    fn revoke_session(
        &self,
        handle_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<WebSessionRecord>, StoreError> {
        let mut state = self.lock()?;
        let tenant = match state.sessions.get(handle_mac) {
            Some(record) if record.revoked_at.is_none() => record.tenant_id,
            _ => return Ok(None),
        };
        let revocation = IdentityRevocation::Session {
            tenant,
            handle_mac: *handle_mac,
        };
        self.record(&mut state, revocation, now)?;
        Ok(revoke_session_locked(&mut state, handle_mac, now))
    }

    fn revoke_sessions_for_sid(
        &self,
        issuer: &Issuer,
        sid_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Vec<WebSessionRecord>, StoreError> {
        let mut state = self.lock()?;
        let revocation = IdentityRevocation::SessionsForSid {
            issuer: issuer.clone(),
            sid_mac: *sid_mac,
        };
        self.record(&mut state, revocation, now)?;
        Ok(revoke_sid_locked(&mut state, issuer, sid_mac, now))
    }

    fn insert_socket_ticket(
        &self,
        ticket_mac: Mac32,
        handle_mac: Mac32,
        expires_at: UnixTime,
    ) -> Result<(), StoreError> {
        let mut state = self.serving()?;
        if state.socket_tickets.contains_key(&ticket_mac) {
            return Err(StoreError::Conflict);
        }
        state
            .socket_tickets
            .insert(ticket_mac, (handle_mac, expires_at));
        Ok(())
    }

    fn consume_socket_ticket(
        &self,
        ticket_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<Mac32>, StoreError> {
        let mut state = self.serving()?;
        Ok(state
            .socket_tickets
            .remove(ticket_mac)
            .filter(|(_, expires_at)| now < *expires_at)
            .map(|(handle_mac, _)| handle_mac))
    }
}

fn revoke_session_locked(
    state: &mut MemoryState,
    handle_mac: &Mac32,
    now: UnixTime,
) -> Option<WebSessionRecord> {
    match state.sessions.get_mut(handle_mac) {
        Some(record) if record.revoked_at.is_none() => {
            record.revoked_at = Some(now);
            Some(record.clone())
        }
        _ => None,
    }
}

fn revoke_sid_locked(
    state: &mut MemoryState,
    issuer: &Issuer,
    sid_mac: &Mac32,
    now: UnixTime,
) -> Vec<WebSessionRecord> {
    let mut revoked = Vec::new();
    for record in state.sessions.values_mut() {
        if record.revoked_at.is_none() && record.issuer == *issuer && record.sid_mac == *sid_mac {
            record.revoked_at = Some(now);
            revoked.push(record.clone());
        }
    }
    revoked
}

/// The further of two statuses: removed, then suspended, then active.
fn severity(status: MemberStatus) -> u8 {
    match status {
        MemberStatus::Active => 0,
        MemberStatus::Suspended => 1,
        MemberStatus::Removed => 2,
    }
}

/// `auth_end_membership`: never moves a member back towards active. Whether it changed.
fn end_member_locked(
    state: &mut MemoryState,
    tenant: TenantId,
    actor: ActorId,
    status: MemberStatus,
) -> bool {
    match state.memberships.get_mut(&(tenant, actor)) {
        Some(member) if severity(member.status) < severity(status) => {
            member.status = status;
            true
        }
        _ => false,
    }
}

/// `auth_lower_binding`: the binding version only goes up, and a binding turned off stays
/// off. Whether it changed.
fn lower_binding_locked(
    state: &mut MemoryState,
    tenant: TenantId,
    binding_ver: u64,
    enabled: bool,
) -> bool {
    let mut changed = false;
    for binding in state.orgs.values_mut() {
        if binding.tenant != tenant {
            continue;
        }
        if binding.binding_ver < binding_ver {
            binding.binding_ver = binding_ver;
            changed = true;
        }
        if binding.enabled && !enabled {
            binding.enabled = false;
            changed = true;
        }
    }
    changed
}

/// Make one ledger entry of the session tables again. Whether it was one of them.
fn redo_locked(state: &mut MemoryState, revocation: &IdentityRevocation, now: UnixTime) -> bool {
    match revocation {
        IdentityRevocation::Session { handle_mac, .. } => {
            revoke_session_locked(state, handle_mac, now);
        }
        IdentityRevocation::SessionsForSid { issuer, sid_mac } => {
            revoke_sid_locked(state, issuer, sid_mac, now);
        }
        IdentityRevocation::Member {
            tenant,
            actor,
            status,
        } => {
            end_member_locked(state, *tenant, *actor, *status);
        }
        IdentityRevocation::Binding {
            tenant,
            binding_ver,
            enabled,
        } => {
            lower_binding_locked(state, *tenant, *binding_ver, *enabled);
        }
        _ => return false,
    }
    true
}

impl InMemoryAuthStore {
    fn region(&self) -> Option<HomeRegion> {
        self.recorder.as_ref().map(|r| r.ledger().region())
    }

    /// Make every entry of `ledger` the state lacks again. How many.
    fn redo_missing(
        &self,
        state: &mut MemoryState,
        ledger: &[IdentityLedgerEntry],
        now: UnixTime,
    ) -> usize {
        let mut redone = 0;
        for entry in entries_for(ledger, self.region(), IdentityTables::Sessions) {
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

impl IdentityRestore for InMemoryAuthStore {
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
        if !state.restore_pending {
            // Not restored: only what is missing, as at startup.
            let redone = self.redo_missing(&mut state, ledger, now);
            return Ok(IdentityReconcile {
                redone,
                ..IdentityReconcile::default()
            });
        }
        let mut done = IdentityReconcile {
            redone: self.redo_missing(&mut state, ledger, now),
            ..IdentityReconcile::default()
        };
        // The safe default: every session issued before the restore point, and before the
        // newest ledger entry, signs in again. Nothing could sign in while the store was
        // fenced, so that is every live session it holds.
        let cutoff = newest(ledger).map_or(now, |newest| newest.max(now));
        for record in state.sessions.values_mut() {
            if record.revoked_at.is_none() && record.auth_time <= cutoff {
                record.revoked_at = Some(now);
                done.signed_out += 1;
            }
        }
        state.login_tx.clear();
        state.socket_tickets.clear();
        done.lifted = true;
        state.restore_pending = false;
        Ok(done)
    }
}

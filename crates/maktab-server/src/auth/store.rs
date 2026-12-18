//! Regional auth storage contract and an atomic in-memory implementation.
//!
//! Each method maps onto one statement or restricted function in
//! `migrations/0401_identity.sql`. Conditional updates (`consume_login_tx`,
//! `rotate_session`, `consume_socket_ticket`) must be single atomic statements so that racing
//! requests succeed at most once.

use super::{Membership, OrgBinding, OrgHandle};
use maktab_crypto::{Mac32, SealedBox};
use maktab_protocol::auth::{Assurance, ClientId, Issuer, ReturnRoute, Subject, UnixTime};
use maktab_protocol::{ActorId, HomeRegion, TenantId};
use std::collections::HashMap;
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

#[derive(Default)]
struct MemoryState {
    orgs: HashMap<OrgHandle, OrgBinding>,
    identities: HashMap<(Issuer, Subject), ActorId>,
    memberships: HashMap<(TenantId, ActorId), Membership>,
    login_tx: HashMap<Mac32, LoginTransactionRecord>,
    sessions: HashMap<Mac32, WebSessionRecord>,
    socket_tickets: HashMap<Mac32, (Mac32, UnixTime)>,
    unavailable: bool,
}

/// Lock-protected in-memory store. Every trait method runs under one lock, which gives
/// the same atomicity as the conditional SQL statements.
#[derive(Default)]
pub struct InMemoryAuthStore {
    state: Mutex<MemoryState>,
}

impl InMemoryAuthStore {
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
        let mut state = self.lock()?;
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
        Ok(self.lock()?.login_tx.get(state_mac).cloned())
    }

    fn consume_login_tx(
        &self,
        state_mac: &Mac32,
        browser_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Option<LoginTransactionRecord>, StoreError> {
        let mut state = self.lock()?;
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
        let mut state = self.lock()?;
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
        Ok(self.lock()?.sessions.get(handle_mac).cloned())
    }

    fn touch_session(&self, handle_mac: &Mac32, idle_until: UnixTime) -> Result<(), StoreError> {
        let mut state = self.lock()?;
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
        let mut state = self.lock()?;
        if state.sessions.contains_key(&new.handle_mac) {
            return Err(StoreError::Conflict);
        }
        match state.sessions.get_mut(old) {
            Some(record) if record.revoked_at.is_none() => record.revoked_at = Some(now),
            _ => return Ok(false),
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
        match state.sessions.get_mut(handle_mac) {
            Some(record) if record.revoked_at.is_none() => {
                record.revoked_at = Some(now);
                Ok(Some(record.clone()))
            }
            _ => Ok(None),
        }
    }

    fn revoke_sessions_for_sid(
        &self,
        issuer: &Issuer,
        sid_mac: &Mac32,
        now: UnixTime,
    ) -> Result<Vec<WebSessionRecord>, StoreError> {
        let mut state = self.lock()?;
        let mut revoked = Vec::new();
        for record in state.sessions.values_mut() {
            if record.revoked_at.is_none() && record.issuer == *issuer && record.sid_mac == *sid_mac
            {
                record.revoked_at = Some(now);
                revoked.push(record.clone());
            }
        }
        Ok(revoked)
    }

    fn insert_socket_ticket(
        &self,
        ticket_mac: Mac32,
        handle_mac: Mac32,
        expires_at: UnixTime,
    ) -> Result<(), StoreError> {
        let mut state = self.lock()?;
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
        let mut state = self.lock()?;
        Ok(state
            .socket_tickets
            .remove(ticket_mac)
            .filter(|(_, expires_at)| now < *expires_at)
            .map(|(handle_mac, _)| handle_mac))
    }
}

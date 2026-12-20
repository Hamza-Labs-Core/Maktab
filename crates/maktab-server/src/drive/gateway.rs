//! The regional `/s/:token` share gateway (S06-02).
//!
//! * `GET /s/:token` serves the inert shell ([`inert_shell_response`]) and consumes
//!   nothing. The page strips the address and POSTs the secret from memory.
//! * A dedicated locator connection ([`ShareLocator`]) binds only the secret's keyed
//!   digest and returns routing IDs. Every real check then runs in a new scoped
//!   transaction on this region's primary.
//! * [`ShareGateway::challenge`] and [`ShareGateway::redeem`] verify the optional Argon2id
//!   passcode under bounded concurrency, the audience, and the optional one-time code.
//!   They return [`Gate::Refused`] inside `Ok` so the caller commits failed attempts.
//!   Invalid, expired and revoked secrets are one uniform refusal.
//! * [`ShareGateway::check`] authorizes one release: it loads the session and the current
//!   link from the primary and requires an equal generation, a live session and link, the
//!   current audience, the item inside the link's scope and an allowed action.
//!   [`GatedRelease`] runs that check before every frame and chunk and stays closed after
//!   the first denial.

use crate::drive::acl::{
    decide, AclAuthority, Authority, Authorizer, ChallengeRow, Denied, LinkCap, LinkRow, PathNode,
    Permit, RowLock, SessionRow, ShareOutbox, Standing,
};
use crate::drive::invites::{InviteLocation, MailboxCanonicalizer, ShareMailer, VerifiedIdentity};
use crate::drive::{DriveDbRole, DriveError, ScopedTx};
use crate::http::origin::host_cookie;
use maktab_crypto::share::{generate_otp, is_valid_otp, verify_passcode, OtpBinding, ShareToken};
use maktab_crypto::{Mac32, SecretString};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, DriveErrorCode, DriveScope, ItemId, ItemKind, Revision, MAX_LIST_PAGE_SIZE,
};
use maktab_protocol::sharing::{
    ChallengeId, GateApiError, GateErrorCode, InviteId, LinkAudience, LinkId, ShareAction,
    ShareChallengeResponse, ShareChannel, ShareDecision, ShareRole, ShareViewResponse,
    LINK_SESSION_TTL_SECS, MAX_PASSCODE_BYTES, OTP_MAX_ATTEMPTS, OTP_TTL_SECS,
};
use maktab_protocol::{ActorId, TenantId, WorkspaceId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub use crate::drive::invites::inert_shell_response;

/// Name of the host-only gateway session cookie.
pub const SHARE_SESSION_COOKIE: &str = "__Host-maktab_share";

/// Largest chunk released under one authorization.
pub const MAX_RELEASE_CHUNK: usize = 64 * 1024;

/// Routing lookups by keyed digest. Implementations run on a dedicated connection whose
/// transactions bind only the digest, never a tenant or workspace scope.
pub trait ShareLocator {
    fn find_link(
        &mut self,
        token_mac: &Mac32,
    ) -> Result<Option<(TenantId, WorkspaceId, LinkId)>, DriveError>;
    fn find_invite(
        &mut self,
        token_mac: &Mac32,
    ) -> Result<Option<(TenantId, WorkspaceId, InviteId)>, DriveError>;
    fn find_session(
        &mut self,
        session_mac: &Mac32,
    ) -> Result<Option<(TenantId, WorkspaceId, LinkId)>, DriveError>;
}

/// Where the locator found a link or session. Carries routing only, never authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkLocation {
    pub scope: DriveScope,
    pub link_id: LinkId,
}

/// Rate-limit dimension.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RateBucket {
    Network,
    Link,
    Recipient,
}

/// Rate limiter for gateway attempts.
pub trait RateLimiter: Send + Sync {
    /// Count one attempt. `Err` carries the seconds to wait.
    fn attempt(&self, bucket: RateBucket, key: &[u8; 32], now: UnixTime) -> Result<(), u64>;
}

/// Fixed-window in-process limiter.
pub struct FixedWindowLimiter {
    window_secs: u64,
    network_max: u32,
    link_max: u32,
    recipient_max: u32,
    windows: Mutex<HashMap<(RateBucket, [u8; 32]), (u64, u32)>>,
}

impl FixedWindowLimiter {
    pub fn new(window_secs: u64, network_max: u32, link_max: u32, recipient_max: u32) -> Self {
        Self {
            window_secs: window_secs.max(1),
            network_max,
            link_max,
            recipient_max,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// Generous defaults: per minute, 30 per network, 120 per link, 5 per recipient.
    pub fn standard() -> Self {
        Self::new(60, 30, 120, 5)
    }
}

impl RateLimiter for FixedWindowLimiter {
    fn attempt(&self, bucket: RateBucket, key: &[u8; 32], now: UnixTime) -> Result<(), u64> {
        let max = match bucket {
            RateBucket::Network => self.network_max,
            RateBucket::Link => self.link_max,
            RateBucket::Recipient => self.recipient_max,
        };
        let window = now.secs() / self.window_secs;
        let mut windows = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        windows.retain(|_, (seen, _)| *seen >= window);
        let entry = windows.entry((bucket, *key)).or_insert((window, 0));
        if entry.1 >= max {
            return Err(((window + 1) * self.window_secs)
                .saturating_sub(now.secs())
                .max(1));
        }
        entry.1 += 1;
        Ok(())
    }
}

/// Bounded concurrency for Argon2id verification.
pub struct PasscodeLanes {
    max: usize,
    busy: AtomicUsize,
}

/// One held verification lane.
pub struct LaneGuard<'a>(&'a PasscodeLanes);

impl PasscodeLanes {
    pub fn new(max: usize) -> Self {
        Self {
            max: max.max(1),
            busy: AtomicUsize::new(0),
        }
    }

    /// Take a lane, or `None` when every lane is busy.
    pub fn try_acquire(&self) -> Option<LaneGuard<'_>> {
        self.busy
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |busy| {
                (busy < self.max).then_some(busy + 1)
            })
            .ok()
            .map(|_| LaneGuard(self))
    }
}

impl Drop for LaneGuard<'_> {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A refused gateway step. Safe to return to the visitor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateRefusal {
    pub code: GateErrorCode,
    pub retry_after_secs: Option<u64>,
}

impl GateRefusal {
    pub const fn new(code: GateErrorCode) -> Self {
        Self {
            code,
            retry_after_secs: None,
        }
    }

    pub const fn rate_limited(retry_after_secs: u64) -> Self {
        Self {
            code: GateErrorCode::RateLimited,
            retry_after_secs: Some(retry_after_secs),
        }
    }

    pub fn to_api_error(self) -> GateApiError {
        self.code.to_api_error(self.retry_after_secs)
    }
}

/// Outcome of a gateway step. Commit the transaction in both cases: a refusal may carry
/// a counted failed attempt that must persist.
#[derive(Debug)]
pub enum Gate<T> {
    Granted(T),
    Refused(GateRefusal),
}

impl<T> Gate<T> {
    pub fn granted(self) -> Option<T> {
        match self {
            Self::Granted(value) => Some(value),
            Self::Refused(_) => None,
        }
    }

    pub fn refusal(&self) -> Option<GateRefusal> {
        match self {
            Self::Granted(_) => None,
            Self::Refused(refusal) => Some(*refusal),
        }
    }
}

/// Opaque digest of the client network, computed at ingress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkKey(pub [u8; 32]);

/// What every gateway step presents.
#[derive(Clone, Copy)]
pub struct GateRequest<'a> {
    pub token: &'a ShareToken,
    pub browser_nonce: &'a [u8],
    pub network: NetworkKey,
    pub passcode: Option<&'a SecretString>,
    pub visitor: Option<&'a VerifiedIdentity>,
}

/// `POST /v1/share/challenge`.
#[derive(Clone, Copy)]
pub struct ChallengeInput<'a> {
    pub gate: GateRequest<'a>,
    pub challenge_id: ChallengeId,
    /// Mailbox the visitor asks the code to be sent to (`anyone` links only).
    pub mailbox: Option<&'a SecretString>,
}

/// `POST /v1/share/redeem`.
#[derive(Clone, Copy)]
pub struct Redemption<'a> {
    pub gate: GateRequest<'a>,
    pub otp: Option<(ChallengeId, &'a SecretString)>,
}

/// A freshly issued gateway session. The cookie value exists only here and in the
/// visitor's browser; the server keeps its keyed digest.
pub struct OpaqueSession {
    cookie: ShareToken,
    pub link_id: LinkId,
    pub expires_at: UnixTime,
}

impl OpaqueSession {
    pub fn cookie(&self) -> &ShareToken {
        &self.cookie
    }

    /// Host-only `Secure; HttpOnly; SameSite` cookie header value.
    pub fn set_cookie_header(&self) -> Result<String, DriveError> {
        host_cookie(SHARE_SESSION_COOKIE, self.cookie.to_base64url().expose())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))
    }
}

impl core::fmt::Debug for OpaqueSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OpaqueSession")
            .field("link_id", &self.link_id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// One child shown in a folder link listing. It carries no owner, boundary or hold state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedChild {
    pub item_id: ItemId,
    pub kind: ItemKind,
    pub name: String,
    pub revision: Revision,
}

/// Whether `linked` covers the item whose closure path is `path` (self first).
///
/// The linked root must be on the live path, with no restricted boundary between it and
/// the requested item, including the requested item itself. A file link covers only the
/// file. A sibling, a moved-out item or anything behind a restriction is not covered.
pub fn link_scope_allows(path: &[PathNode], linked: ItemId) -> bool {
    let Some(last) = path.last() else {
        return false;
    };
    if !last.is_root || path.iter().any(|node| node.trashed) {
        return false;
    }
    let Some(position) = path.iter().position(|node| node.item_id == linked) else {
        return false;
    };
    path[..position]
        .iter()
        .all(|node| node.boundary == AccessBoundary::Inherit)
}

struct Audience {
    role: ShareRole,
    actor_id: Option<ActorId>,
    mailbox: Option<String>,
}

fn link_key(link_id: LinkId) -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(link_id.0.as_bytes());
    key
}

fn epoch_u64(epoch: maktab_protocol::drive::AclEpoch) -> u64 {
    u64::try_from(epoch.0).unwrap_or(0)
}

fn emit_redeem(scope: DriveScope, decision: ShareDecision, generation: u64, channel: ShareChannel) {
    tracing::info!(
        name: "link.redeem",
        tenant_id = scope.tenant_id.0.as_u128(),
        workspace_id = scope.workspace_id.0.as_u128(),
        region = scope.region.as_str(),
        decision = decision.as_str(),
        generation = generation,
        channel = channel.as_str(),
    );
}

fn emit_check(
    scope: DriveScope,
    item_id: ItemId,
    decision: ShareDecision,
    epoch: u64,
    generation: u64,
    channel: ShareChannel,
) {
    tracing::info!(
        name: "gateway.check",
        tenant_id = scope.tenant_id.0.as_u128(),
        workspace_id = scope.workspace_id.0.as_u128(),
        doc_id = item_id.0.as_u128(),
        region = scope.region.as_str(),
        decision = decision.as_str(),
        epoch = epoch,
        generation = generation,
        channel = channel.as_str(),
    );
}

/// The regional share gateway.
pub struct ShareGateway {
    authority: Arc<AclAuthority>,
    outbox: ShareOutbox,
    mailer: Arc<dyn ShareMailer>,
    canon: Arc<dyn MailboxCanonicalizer>,
    limiter: Arc<dyn RateLimiter>,
    lanes: Arc<PasscodeLanes>,
}

impl ShareGateway {
    pub fn new(
        authority: Arc<AclAuthority>,
        outbox: ShareOutbox,
        mailer: Arc<dyn ShareMailer>,
        canon: Arc<dyn MailboxCanonicalizer>,
        limiter: Arc<dyn RateLimiter>,
        lanes: Arc<PasscodeLanes>,
    ) -> Self {
        Self {
            authority,
            outbox,
            mailer,
            canon,
            limiter,
            lanes,
        }
    }

    fn scope_of(&self, tenant_id: TenantId, workspace_id: WorkspaceId) -> DriveScope {
        DriveScope {
            tenant_id,
            workspace_id,
            region: self.outbox.keys().region(),
        }
    }

    /// Route a link secret through the locator. `None` is the uniform "no such link".
    pub fn locate_link(
        &self,
        locator: &mut dyn ShareLocator,
        token: &ShareToken,
    ) -> Result<Option<LinkLocation>, DriveError> {
        let mac = self.outbox.keys().link_token_mac(token);
        Ok(locator
            .find_link(&mac)?
            .map(|(tenant_id, workspace_id, link_id)| LinkLocation {
                scope: self.scope_of(tenant_id, workspace_id),
                link_id,
            }))
    }

    /// Route an invite secret through the locator.
    pub fn locate_invite(
        &self,
        locator: &mut dyn ShareLocator,
        token: &ShareToken,
    ) -> Result<Option<InviteLocation>, DriveError> {
        let mac = self.outbox.keys().invite_token_mac(token);
        Ok(locator
            .find_invite(&mac)?
            .map(|(tenant_id, workspace_id, invite_id)| InviteLocation {
                scope: self.scope_of(tenant_id, workspace_id),
                invite_id,
            }))
    }

    /// Route a session cookie through the locator.
    pub fn locate_session(
        &self,
        locator: &mut dyn ShareLocator,
        cookie: &ShareToken,
    ) -> Result<Option<LinkLocation>, DriveError> {
        let mac = self.outbox.keys().session_mac(cookie);
        Ok(locator
            .find_session(&mac)?
            .map(|(tenant_id, workspace_id, link_id)| LinkLocation {
                scope: self.scope_of(tenant_id, workspace_id),
                link_id,
            }))
    }

    fn throttle(&self, bucket: RateBucket, key: &[u8; 32]) -> Option<GateRefusal> {
        self.limiter
            .attempt(bucket, key, self.authority.now())
            .err()
            .map(GateRefusal::rate_limited)
    }

    /// Load the link and confirm, uniformly, that the secret is its current one, that it
    /// is neither revoked nor expired and that its item is on a live path.
    fn live_link(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        token: &ShareToken,
        lock: RowLock,
    ) -> Result<Option<LinkRow>, DriveError> {
        let scope = tx.scope();
        if tx.role() != DriveDbRole::App || location.scope != scope {
            return Ok(None);
        }
        let Some(link) = tx.backend().link_get(scope, location.link_id, lock)? else {
            return Ok(None);
        };
        if self.outbox.keys().link_token_mac(token) != link.token_mac
            || !link.is_live(self.authority.now())
        {
            return Ok(None);
        }
        let path = tx.backend().acl_path(scope, link.item_id)?;
        if !link_scope_allows(&path, link.item_id) {
            return Ok(None);
        }
        Ok(Some(link))
    }

    /// Verify the link passcode, if it has one, in a bounded lane.
    fn check_passcode(
        &self,
        link: &LinkRow,
        passcode: Option<&SecretString>,
    ) -> Result<Option<GateRefusal>, DriveError> {
        let Some(phc) = link.passcode_phc.as_deref() else {
            return Ok(None);
        };
        let Some(passcode) = passcode.filter(|p| !p.is_empty() && p.len() <= MAX_PASSCODE_BYTES)
        else {
            return Ok(Some(GateRefusal::new(GateErrorCode::PasscodeRequired)));
        };
        let Some(_lane) = self.lanes.try_acquire() else {
            return Ok(Some(GateRefusal::rate_limited(1)));
        };
        match verify_passcode(phc, passcode.expose().as_bytes()) {
            Ok(true) => Ok(None),
            Ok(false) => Ok(Some(GateRefusal::new(GateErrorCode::PasscodeRequired))),
            Err(_) => Err(DriveError::new(DriveErrorCode::Unavailable)),
        }
    }

    /// The link's audience, evaluated now. Restricted needs a signed-in account with
    /// existing access, bounded by `min(current role, link role)`. Workspace needs active
    /// membership. Anyone admits a guest Viewer.
    fn audience(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        visitor: Option<&VerifiedIdentity>,
    ) -> Result<Audience, GateErrorCode> {
        let scope = tx.scope();
        let verified_mailbox = |identity: &VerifiedIdentity| {
            self.canon
                .canonicalize(identity.mailbox.expose())
                .ok_or(GateErrorCode::NotFound)
        };
        let from_denied = |denied: Denied| match denied {
            Denied::Unavailable => GateErrorCode::Unavailable,
            Denied::Hidden | Denied::Forbidden => GateErrorCode::NotFound,
        };
        match link.audience {
            LinkAudience::Anyone => Ok(Audience {
                role: ShareRole::Viewer,
                actor_id: None,
                mailbox: None,
            }),
            LinkAudience::Restricted => {
                let identity = visitor.ok_or(GateErrorCode::SignInRequired)?;
                let effective = self
                    .authority
                    .resolve(tx, &identity.actor, link.item_id)
                    .map_err(from_denied)?;
                if effective.role < ShareRole::Viewer {
                    return Err(GateErrorCode::NotFound);
                }
                Ok(Audience {
                    role: effective.role.min(link.role),
                    actor_id: Some(identity.actor.actor_id),
                    mailbox: Some(verified_mailbox(identity)?),
                })
            }
            LinkAudience::Workspace => {
                let identity = visitor.ok_or(GateErrorCode::SignInRequired)?;
                if !identity.actor.tenant_bound {
                    return Err(GateErrorCode::NotFound);
                }
                let (principal, _) = self
                    .authority
                    .principal_in(tx.backend(), scope, identity.actor.actor_id)
                    .map_err(from_denied)?;
                if principal.standing != Standing::Member {
                    return Err(GateErrorCode::NotFound);
                }
                Ok(Audience {
                    role: link.role,
                    actor_id: Some(identity.actor.actor_id),
                    mailbox: Some(verified_mailbox(identity)?),
                })
            }
        }
    }

    /// `POST /v1/share/challenge`: after the passcode and audience checks, mail a random
    /// eight-digit code bound to this challenge, mailbox, link generation, browser nonce
    /// and link. It expires at `min(now + 10 minutes, link expiry)`, and any earlier
    /// challenge of the same browser is invalidated.
    pub fn challenge(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        input: &ChallengeInput<'_>,
    ) -> Result<Gate<ShareChallengeResponse>, DriveError> {
        let scope = tx.scope();
        let refuse = |code: GateErrorCode, decision: ShareDecision, generation: u64| {
            emit_redeem(scope, decision, generation, ShareChannel::Mail);
            Ok(Gate::Refused(GateRefusal::new(code)))
        };
        for (bucket, key) in [
            (RateBucket::Network, input.gate.network.0),
            (RateBucket::Link, link_key(location.link_id)),
        ] {
            if let Some(refusal) = self.throttle(bucket, &key) {
                emit_redeem(scope, ShareDecision::RateLimited, 0, ShareChannel::Mail);
                return Ok(Gate::Refused(refusal));
            }
        }
        let Some(link) = self.live_link(tx, location, input.gate.token, RowLock::Exclusive)? else {
            return refuse(GateErrorCode::NotFound, ShareDecision::Invalid, 0);
        };
        if !link.otp_required {
            return refuse(
                GateErrorCode::InvalidInput,
                ShareDecision::Invalid,
                link.generation,
            );
        }
        if let Some(refusal) = self.check_passcode(&link, input.gate.passcode)? {
            emit_redeem(
                scope,
                ShareDecision::PasscodeRejected,
                link.generation,
                ShareChannel::Mail,
            );
            return Ok(Gate::Refused(refusal));
        }
        let audience = match self.audience(tx, &link, input.gate.visitor) {
            Ok(audience) => audience,
            Err(GateErrorCode::Unavailable) => {
                return Err(DriveError::new(DriveErrorCode::Unavailable))
            }
            Err(code) => return refuse(code, ShareDecision::AudienceDenied, link.generation),
        };
        // Signed-in audiences use the verified mailbox; anyone links use the supplied one.
        let mailbox = match audience.mailbox {
            Some(mailbox) => mailbox,
            None => match input
                .mailbox
                .and_then(|raw| self.canon.canonicalize(raw.expose()))
            {
                Some(mailbox) => mailbox,
                None => {
                    return refuse(
                        GateErrorCode::InvalidInput,
                        ShareDecision::Invalid,
                        link.generation,
                    )
                }
            },
        };
        let keys = self.outbox.keys();
        let mailbox_mac = keys.mailbox_mac(scope.tenant_id.0, &mailbox);
        if let Some(refusal) = self.throttle(RateBucket::Recipient, mailbox_mac.as_bytes()) {
            emit_redeem(
                scope,
                ShareDecision::RateLimited,
                link.generation,
                ShareChannel::Mail,
            );
            return Ok(Gate::Refused(refusal));
        }

        let now = self.authority.now();
        let browser_mac = keys.browser_mac(link.link_id.0, input.gate.browser_nonce);
        tx.backend()
            .challenges_invalidate(scope, link.link_id, Some(&browser_mac), now)?;
        let code = generate_otp(self.outbox.rng())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        let expires_at = UnixTime(now.plus(OTP_TTL_SECS).secs().min(link.expires_at.secs()));
        let code_mac = keys.otp_mac(
            &OtpBinding {
                challenge_id: input.challenge_id.0,
                link_id: link.link_id.0,
                generation: link.generation,
                browser_mac: &browser_mac,
                mailbox_mac: &mailbox_mac,
            },
            code.expose(),
        );
        tx.backend().challenge_insert(
            scope,
            &ChallengeRow {
                challenge_id: input.challenge_id,
                link_id: link.link_id,
                generation: link.generation,
                browser_mac,
                email_mac: mailbox_mac,
                code_mac,
                attempts: 0,
                expires_at,
                consumed_at: None,
            },
        )?;
        self.mailer
            .send_code(scope.region, &SecretString::new(mailbox), &code)?;
        emit_redeem(
            scope,
            ShareDecision::Challenged,
            link.generation,
            ShareChannel::Mail,
        );
        Ok(Gate::Granted(ShareChallengeResponse {
            challenge_id: input.challenge_id,
            expires_at,
        }))
    }

    /// Verify a one-time code under the challenge row lock. A wrong code is counted and
    /// the count stops at five. Success consumes the challenge exactly once.
    fn verify_otp(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        audience: &Audience,
        input: &Redemption<'_>,
    ) -> Result<Result<Mac32, (GateErrorCode, ShareDecision)>, DriveError> {
        let scope = tx.scope();
        let now = self.authority.now();
        let keys = self.outbox.keys();
        let rejected = |decision| Ok(Err((GateErrorCode::OtpRejected, decision)));
        let Some((challenge_id, code)) = input.otp else {
            return Ok(Err((
                GateErrorCode::OtpRequired,
                ShareDecision::OtpRequired,
            )));
        };
        let Some(challenge) = tx.backend().challenge_lock(scope, challenge_id)? else {
            return rejected(ShareDecision::OtpRejected);
        };
        let browser_mac = keys.browser_mac(link.link_id.0, input.gate.browser_nonce);
        if challenge.link_id != link.link_id
            || challenge.generation != link.generation
            || challenge.browser_mac != browser_mac
        {
            return rejected(ShareDecision::StaleGeneration);
        }
        if challenge.consumed_at.is_some() {
            return rejected(ShareDecision::AlreadyUsed);
        }
        if now.secs() >= challenge.expires_at.secs() {
            return rejected(ShareDecision::Expired);
        }
        if challenge.attempts >= OTP_MAX_ATTEMPTS {
            return rejected(ShareDecision::OtpLocked);
        }
        // A signed-in audience must redeem with the mailbox the code was sent to.
        let mailbox_ok = audience.mailbox.as_deref().is_none_or(|mailbox| {
            keys.mailbox_mac(scope.tenant_id.0, mailbox) == challenge.email_mac
        });
        let code_ok = is_valid_otp(code.expose())
            && keys.otp_mac(
                &OtpBinding {
                    challenge_id: challenge.challenge_id.0,
                    link_id: challenge.link_id.0,
                    generation: challenge.generation,
                    browser_mac: &challenge.browser_mac,
                    mailbox_mac: &challenge.email_mac,
                },
                code.expose(),
            ) == challenge.code_mac;
        if !(mailbox_ok && code_ok) {
            tx.backend().challenge_fail(scope, challenge_id)?;
            return rejected(ShareDecision::OtpRejected);
        }
        tx.backend().challenge_consume(scope, challenge_id, now)?;
        Ok(Ok(challenge.email_mac))
    }

    /// `POST /v1/share/redeem`: exchange the link secret, and the passcode and one-time
    /// code when the link requires them, for an opaque session scoped to this one link.
    /// The session expires at `min(now + 15 minutes, link expiry)`.
    ///
    /// Commit the transaction whatever the outcome: a refusal may have counted a failed
    /// one-time-code attempt.
    pub fn redeem(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        input: &Redemption<'_>,
    ) -> Result<Gate<OpaqueSession>, DriveError> {
        let scope = tx.scope();
        let refuse = |code: GateErrorCode, decision: ShareDecision, generation: u64| {
            emit_redeem(scope, decision, generation, ShareChannel::Api);
            Ok(Gate::Refused(GateRefusal::new(code)))
        };
        for (bucket, key) in [
            (RateBucket::Network, input.gate.network.0),
            (RateBucket::Link, link_key(location.link_id)),
        ] {
            if let Some(refusal) = self.throttle(bucket, &key) {
                emit_redeem(scope, ShareDecision::RateLimited, 0, ShareChannel::Api);
                return Ok(Gate::Refused(refusal));
            }
        }
        // Shared lock: a concurrent revoke waits, then raises the generation past this
        // session.
        let Some(link) = self.live_link(tx, location, input.gate.token, RowLock::Shared)? else {
            return refuse(GateErrorCode::NotFound, ShareDecision::Invalid, 0);
        };
        let audience = match self.audience(tx, &link, input.gate.visitor) {
            Ok(audience) => audience,
            Err(GateErrorCode::Unavailable) => {
                return Err(DriveError::new(DriveErrorCode::Unavailable))
            }
            Err(code) => return refuse(code, ShareDecision::AudienceDenied, link.generation),
        };

        // With a one-time code required, the challenge was issued only after the passcode
        // check for this generation, so the two requirements compose.
        let identity_mac = if link.otp_required {
            match self.verify_otp(tx, &link, &audience, input)? {
                Ok(mailbox_mac) => Some(mailbox_mac),
                Err((code, decision)) => return refuse(code, decision, link.generation),
            }
        } else {
            if let Some(refusal) = self.check_passcode(&link, input.gate.passcode)? {
                emit_redeem(
                    scope,
                    ShareDecision::PasscodeRejected,
                    link.generation,
                    ShareChannel::Api,
                );
                return Ok(Gate::Refused(refusal));
            }
            None
        };

        let now = self.authority.now();
        let cookie = ShareToken::generate(self.outbox.rng())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        let expires_at = UnixTime(
            now.plus(LINK_SESSION_TTL_SECS)
                .secs()
                .min(link.expires_at.secs()),
        );
        tx.backend().session_insert(
            scope,
            &SessionRow {
                session_mac: self.outbox.keys().session_mac(&cookie),
                link_id: link.link_id,
                generation: link.generation,
                actor_id: audience.actor_id,
                identity_mac,
                expires_at,
                revoked_at: None,
            },
        )?;
        emit_redeem(
            scope,
            ShareDecision::Redeemed,
            link.generation,
            ShareChannel::Api,
        );
        Ok(Gate::Granted(OpaqueSession {
            cookie,
            link_id: link.link_id,
            expires_at,
        }))
    }

    /// Load the session and the current link from the primary and derive the session's cap
    /// for `item_id` (the linked item when `None`).
    fn authorize(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        cookie: &ShareToken,
        item_id: Option<ItemId>,
        action: ShareAction,
    ) -> Result<(Authority, LinkRow, SessionRow), (Denied, ShareDecision)> {
        let scope = tx.scope();
        let hidden = |decision| (Denied::Hidden, decision);
        let unavailable = |_: DriveError| (Denied::Unavailable, ShareDecision::Unavailable);
        if tx.role() != DriveDbRole::App || location.scope != scope {
            return Err(hidden(ShareDecision::Invalid));
        }
        let now = self.authority.now();
        let session = tx
            .backend()
            .session_get(scope, &self.outbox.keys().session_mac(cookie))
            .map_err(unavailable)?
            .ok_or(hidden(ShareDecision::Invalid))?;
        // Shared lock on the link for the final release decision.
        let link = tx
            .backend()
            .link_get(scope, session.link_id, RowLock::Shared)
            .map_err(unavailable)?
            .ok_or(hidden(ShareDecision::Invalid))?;
        if link.link_id != location.link_id {
            return Err(hidden(ShareDecision::Invalid));
        }
        if link.revoked_at.is_some() || session.revoked_at.is_some() {
            return Err(hidden(ShareDecision::Revoked));
        }
        if session.generation != link.generation {
            return Err(hidden(ShareDecision::StaleGeneration));
        }
        if now.secs() >= link.expires_at.secs() || now.secs() >= session.expires_at.secs() {
            return Err(hidden(ShareDecision::Expired));
        }

        // The audience is evaluated again on every release.
        let role = match link.audience {
            LinkAudience::Anyone => ShareRole::Viewer,
            LinkAudience::Restricted => {
                let actor_id = session
                    .actor_id
                    .ok_or(hidden(ShareDecision::AudienceDenied))?;
                let effective = self
                    .authority
                    .resolve_in(tx.backend(), scope, actor_id, link.item_id, false)
                    .map_err(|denied| match denied {
                        Denied::Unavailable => (Denied::Unavailable, ShareDecision::Unavailable),
                        _ => hidden(ShareDecision::AudienceDenied),
                    })?;
                if effective.role < ShareRole::Viewer {
                    return Err(hidden(ShareDecision::AudienceDenied));
                }
                effective.role.min(link.role)
            }
            LinkAudience::Workspace => {
                let actor_id = session
                    .actor_id
                    .ok_or(hidden(ShareDecision::AudienceDenied))?;
                let (principal, _) = self
                    .authority
                    .principal_in(tx.backend(), scope, actor_id)
                    .map_err(|denied| match denied {
                        Denied::Unavailable => (Denied::Unavailable, ShareDecision::Unavailable),
                        _ => hidden(ShareDecision::AudienceDenied),
                    })?;
                if principal.standing != Standing::Member {
                    return Err(hidden(ShareDecision::AudienceDenied));
                }
                link.role
            }
        };

        // The requested item must be inside the link's current scope.
        let target = item_id.unwrap_or(link.item_id);
        let path = tx.backend().acl_path(scope, target).map_err(unavailable)?;
        if !link_scope_allows(&path, link.item_id) {
            return Err(hidden(ShareDecision::OutOfScope));
        }

        let epoch = AclAuthority::primary_epoch(tx.backend(), scope)
            .map_err(|denied| (denied, denied.decision()))?;
        let authority = Authority::Link {
            item_id: target,
            cap: LinkCap {
                role,
                tiles_only: link.tiles_only,
                verified_identity: session.actor_id.is_some() || session.identity_mac.is_some(),
                epoch,
                generation: link.generation,
            },
        };
        decide(&authority, action, self.authority.policy())
            .map_err(|denied| (denied, denied.decision()))?;
        Ok((authority, link, session))
    }

    /// Authorize one release under a gateway session: one view, tile, range chunk or
    /// socket frame. Nothing is trusted from an earlier call, a warm cache or a retry.
    pub fn check(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        cookie: &ShareToken,
        item_id: ItemId,
        action: ShareAction,
        channel: ShareChannel,
    ) -> Result<Permit, Denied> {
        let scope = tx.scope();
        match self.authorize(tx, location, cookie, Some(item_id), action) {
            Ok((authority, link, _)) => {
                emit_check(
                    scope,
                    item_id,
                    ShareDecision::Allowed,
                    epoch_u64(authority.epoch()),
                    link.generation,
                    channel,
                );
                Ok(Permit::new(&authority, action))
            }
            Err((denied, decision)) => {
                emit_check(scope, item_id, decision, 0, 0, channel);
                Err(denied)
            }
        }
    }

    /// `GET /v1/share/view`: what this session may see.
    pub fn view(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        cookie: &ShareToken,
    ) -> Result<ShareViewResponse, Denied> {
        let scope = tx.scope();
        match self.authorize(tx, location, cookie, None, ShareAction::Open) {
            Ok((authority, link, session)) => {
                emit_check(
                    scope,
                    link.item_id,
                    ShareDecision::Allowed,
                    epoch_u64(authority.epoch()),
                    link.generation,
                    ShareChannel::View,
                );
                Ok(ShareViewResponse {
                    item_id: link.item_id,
                    role: authority.role().min(ShareRole::Editor),
                    tiles_only: link.tiles_only,
                    expires_at: session.expires_at,
                })
            }
            Err((denied, _)) => Err(denied),
        }
    }

    /// Children of a folder inside a folder link. Closure is checked for the folder on
    /// every listing. Restricted children are omitted without a trace or a count.
    pub fn list_children(
        &self,
        tx: &mut ScopedTx<'_>,
        location: LinkLocation,
        cookie: &ShareToken,
        folder_id: ItemId,
        after: Option<ItemId>,
        limit: u32,
    ) -> Result<Vec<SharedChild>, Denied> {
        self.check(
            tx,
            location,
            cookie,
            folder_id,
            ShareAction::List,
            ShareChannel::View,
        )?;
        let scope = tx.scope();
        let rows = tx
            .backend()
            .list_live_children(scope, folder_id, after, limit.clamp(1, MAX_LIST_PAGE_SIZE))
            .map_err(|_| Denied::Unavailable)?;
        Ok(rows
            .into_iter()
            .filter(|row| row.boundary == AccessBoundary::Inherit)
            .map(|row| SharedChild {
                item_id: row.item_id,
                kind: row.kind,
                name: row.name,
                revision: row.revision,
            })
            .collect())
    }
}

/// Gates every incoming and outgoing frame and bounded stream chunk.
///
/// `check` must run a fresh authorization on the primary (for a link session,
/// [`ShareGateway::check`] in a new scoped transaction). When the primary cannot be
/// reached, `check` fails and nothing is released. After the first denial the release
/// stays closed, whatever a retry or a warm cache holds.
pub struct GatedRelease<C> {
    check: C,
    closed: bool,
    released: u64,
}

impl<C: FnMut() -> Result<Permit, Denied>> GatedRelease<C> {
    pub fn new(check: C) -> Self {
        Self {
            check,
            closed: false,
            released: 0,
        }
    }

    /// Release one chunk or frame if, and only if, a fresh check allows it now.
    pub fn release<'a>(&mut self, chunk: &'a [u8]) -> Result<&'a [u8], Denied> {
        if self.closed {
            return Err(Denied::Hidden);
        }
        if chunk.len() > MAX_RELEASE_CHUNK {
            self.closed = true;
            return Err(Denied::Forbidden);
        }
        match (self.check)() {
            Ok(_permit) => {
                self.released += 1;
                Ok(chunk)
            }
            Err(denied) => {
                self.closed = true;
                Err(denied)
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Chunks released so far.
    pub fn released(&self) -> u64 {
        self.released
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::acl::Effective;
    use maktab_protocol::drive::AclEpoch;
    use maktab_protocol::sharing::GrantSource;
    use uuid::Uuid;

    fn item(id: u128) -> ItemId {
        ItemId(Uuid::from_u128(id))
    }

    fn node(id: u128, depth: u32, boundary: AccessBoundary) -> PathNode {
        PathNode {
            item_id: item(id),
            owner_id: ActorId(Uuid::from_u128(1)),
            boundary,
            trashed: false,
            is_root: false,
            depth,
        }
    }

    fn root(depth: u32) -> PathNode {
        PathNode {
            is_root: true,
            ..node(10, depth, AccessBoundary::Restricted)
        }
    }

    const INHERIT: AccessBoundary = AccessBoundary::Inherit;
    const RESTRICTED: AccessBoundary = AccessBoundary::Restricted;

    #[test]
    fn folder_link_scope_follows_the_live_closure() {
        // file(40) -> sub(30) -> linked(20) -> root(10)
        let inside = [
            node(40, 0, INHERIT),
            node(30, 1, INHERIT),
            node(20, 2, INHERIT),
            root(3),
        ];
        assert!(link_scope_allows(&inside, item(20)));
        // The linked folder itself, even when restricted, is covered.
        let own = [node(20, 0, RESTRICTED), root(1)];
        assert!(link_scope_allows(&own, item(20)));

        // The requested child is restricted.
        let restricted_child = [
            node(40, 0, RESTRICTED),
            node(30, 1, INHERIT),
            node(20, 2, INHERIT),
            root(3),
        ];
        assert!(!link_scope_allows(&restricted_child, item(20)));
        // A restricted folder sits between the link and the child.
        let restricted_between = [
            node(40, 0, INHERIT),
            node(30, 1, RESTRICTED),
            node(20, 2, INHERIT),
            root(3),
        ];
        assert!(!link_scope_allows(&restricted_between, item(20)));

        // Moved out: the linked folder is no longer on the path.
        let moved_out = [node(40, 0, INHERIT), node(50, 1, INHERIT), root(2)];
        assert!(!link_scope_allows(&moved_out, item(20)));
        // A sibling is never authorized by ID.
        let sibling = [node(41, 0, INHERIT), root(1)];
        assert!(!link_scope_allows(&sibling, item(40)));

        // Trashed anywhere on the path, a missing root or no path at all.
        let mut trashed = inside;
        trashed[1].trashed = true;
        assert!(!link_scope_allows(&trashed, item(20)));
        assert!(!link_scope_allows(&inside[..3], item(20)));
        assert!(!link_scope_allows(&[], item(20)));
    }

    #[test]
    fn fixed_window_limiter_counts_per_bucket_and_key() {
        let limiter = FixedWindowLimiter::new(60, 2, 3, 1);
        let key = [7u8; 32];
        let other = [8u8; 32];
        let now = UnixTime(120);
        assert_eq!(limiter.attempt(RateBucket::Network, &key, now), Ok(()));
        assert_eq!(limiter.attempt(RateBucket::Network, &key, now), Ok(()));
        assert_eq!(limiter.attempt(RateBucket::Network, &key, now), Err(60));
        assert_eq!(limiter.attempt(RateBucket::Network, &other, now), Ok(()));
        assert_eq!(limiter.attempt(RateBucket::Recipient, &key, now), Ok(()));
        assert_eq!(
            limiter.attempt(RateBucket::Recipient, &key, UnixTime(150)),
            Err(30)
        );
        // A new window starts clean.
        assert_eq!(
            limiter.attempt(RateBucket::Network, &key, UnixTime(180)),
            Ok(())
        );
        let refusal = GateRefusal::rate_limited(30);
        assert_eq!(refusal.code.http_status(), 429);
        assert_eq!(refusal.to_api_error().retry_after_secs, Some(30));
    }

    #[test]
    fn passcode_lanes_are_bounded_and_released_on_drop() {
        let lanes = PasscodeLanes::new(1);
        let held = lanes.try_acquire();
        assert!(held.is_some());
        assert!(lanes.try_acquire().is_none());
        drop(held);
        assert!(lanes.try_acquire().is_some());
    }

    fn permit() -> Permit {
        Permit::new(
            &Authority::Account {
                item_id: item(1),
                effective: Effective {
                    role: ShareRole::Viewer,
                    signer: false,
                    source: GrantSource::Direct,
                    source_item: Some(item(1)),
                    epoch: AclEpoch(1),
                },
            },
            ShareAction::Range,
        )
    }

    #[test]
    fn gated_release_checks_every_chunk_and_stays_closed_after_denial() {
        let mut checks = 0u32;
        let mut revoked_after = 2u32;
        let mut gate = GatedRelease::new(|| {
            checks += 1;
            if revoked_after == 0 {
                Err(Denied::Hidden)
            } else {
                revoked_after -= 1;
                Ok(permit())
            }
        });
        assert_eq!(gate.release(b"one"), Ok(b"one".as_slice()));
        assert_eq!(gate.release(b"two"), Ok(b"two".as_slice()));
        // Revoked between chunks: the next chunk is refused and so is every retry.
        assert_eq!(gate.release(b"three"), Err(Denied::Hidden));
        assert!(gate.is_closed());
        assert_eq!(gate.release(b"retry"), Err(Denied::Hidden));
        assert_eq!(gate.released(), 2);
        drop(gate);
        assert_eq!(checks, 3, "a closed gate never asks again");
    }

    #[test]
    fn gated_release_fails_closed_on_a_partitioned_primary_and_bounds_chunks() {
        let mut partitioned = GatedRelease::new(|| Err(Denied::Unavailable));
        assert_eq!(partitioned.release(b"x"), Err(Denied::Unavailable));
        assert_eq!(partitioned.release(b"x"), Err(Denied::Hidden));
        assert_eq!(partitioned.released(), 0);

        let mut bounded = GatedRelease::new(|| Ok(permit()));
        let oversized = vec![0u8; MAX_RELEASE_CHUNK + 1];
        assert_eq!(bounded.release(&oversized), Err(Denied::Forbidden));
        assert!(bounded.is_closed());
    }
}

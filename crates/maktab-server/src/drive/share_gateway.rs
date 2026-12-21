//! The regional `/s/:token` share gateway (S06-02).
//!
//! * `GET /s/:token` serves the inert shell ([`inert_shell_response`]) and consumes
//!   nothing. The page strips the address and POSTs the secret from memory.
//! * A dedicated locator connection ([`ShareLocator`]) binds only the secret's keyed
//!   digest and returns routing IDs. Every real check then runs in a new scoped
//!   transaction on this region's primary.
//! * [`ShareGateway::challenge`] and [`ShareGateway::redeem`] verify the optional Argon2id
//!   passcode under bounded concurrency, the audience, and the optional one-time code.
//!   They return [`Gate::Refused`] inside `Ok` so the caller commits failed attempts
//!   ([`Gate::settle`]). Invalid, expired and revoked secrets are one uniform refusal.
//! * A challenge only queues the code mail in the outbox. The mail worker
//!   ([`ShareGateway::deliver_code`]) mints the code and mails it after that commit, so no
//!   mail is sent under a link row lock and no code exists before delivery.
//! * Failed passcode and one-time-code attempts are counted in the shared database store
//!   (`link_failures`) per link and source. A signed-in visitor is their account. Anyone
//!   else is their network prefix, and within it their browser: the browser value comes
//!   from the client, so it can only narrow the network's allowance, never open a new
//!   one. Each source backs off exponentially and has a daily cap of its own, so one
//!   visitor cannot lock another out. An attempt is reserved in one atomic statement
//!   before any Argon2id work and given back when it succeeds. A signed-in visitor whose
//!   direct grant is at least the link's role gains nothing by guessing and is not slowed.
//! * The link itself has only a high daily ceiling ([`LINK_DAILY_CEILING`]). Reaching it
//!   writes an audit record and alerts the owner once that day. For the rest of the day
//!   the link asks every visitor for a one-time code before it looks at a passcode, and
//!   runs at most [`LINK_SLOW_LANE_PER_MINUTE`] passcode checks a minute across all
//!   sources and gateway processes. It never closes the link. The in-process
//!   [`RateLimiter`] is only a first filter in front of all this.
//! * A challenge records whether it checked the passcode. Redeeming a code that was mailed
//!   without one always checks the passcode, even when the link is no longer at its
//!   ceiling: the ceiling is counted per UTC day, so a code asked for before midnight can
//!   be redeemed after it. The code is spent only once the passcode was looked at, right
//!   or wrong. A refusal that looked at nothing, such as a full slow lane, leaves the code
//!   for a retry, so filling the lane cannot make the link unusable.
//! * A signed-in visitor who is not slowed (a direct grant covering the link's role)
//!   adds at most [`LINK_DAILY_FAILURE_CAP`] failures a day to the link's total, and
//!   always fewer than the ceiling, so one account cannot bring a link to its ceiling
//!   alone.
//! * Capacity: the attempts of one source on one link wait for each other on that
//!   source's counter row, so the Argon2id checks of one network on one link run one at a
//!   time. Different networks and different links run in parallel, up to the lanes.
//! * [`ShareGateway::check`] authorizes one release: it loads the session and the current
//!   link from the primary and requires an equal generation, a live session and link, the
//!   current audience, the item inside the link's scope and an allowed action. It also
//!   reads the item's current version and puts it in the [`Permit`]. Private Vault items
//!   are never inside a link's scope.
//!   [`GatedRelease`] runs that check before every frame and chunk and stays closed after
//!   the first denial.

use crate::drive::acl::AttemptSlot;
use crate::drive::acl::{
    cap_role, decide, AclAuthority, AclRevocation, Authority, Authorizer, ChallengeRow, Denied,
    LinkCap, LinkRow, PathNode, Permit, PermitSession, RowLock, SessionRow, ShareAuditEvent,
    ShareOutbox, Standing, Unwire, Wire, TOPIC_CODE_MAIL, TOPIC_LINK_ALERT,
};
use crate::drive::invites::{InviteLocation, MailboxCanonicalizer, ShareMailer, VerifiedIdentity};
use crate::drive::{DriveDbRole, DriveError, ScopedTx};
use crate::http::origin::host_cookie;
use maktab_crypto::share::{generate_otp, is_valid_otp, verify_passcode, OtpBinding, ShareToken};
use maktab_crypto::{Mac32, SecretString};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, DriveErrorCode, DriveScope, ItemId, ItemKind, Revision, VersionId,
    MAX_LIST_PAGE_SIZE,
};
use maktab_protocol::sharing::GrantSource;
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

/// Consecutive failed passcode or one-time-code attempts one source may make on a link
/// before its back-off starts.
pub const LINK_FREE_FAILURES: u32 = 10;
/// Longest back-off after a failed attempt, in seconds.
pub const LINK_MAX_BACKOFF_SECS: u64 = 3600;
/// Failed attempts one source may make on a link in one UTC day. After that the source,
/// and only that source, waits until the next day.
pub const LINK_DAILY_FAILURE_CAP: u32 = 200;
/// Failed attempts from all sources together that a link absorbs in one UTC day before
/// it asks every visitor for a one-time code and alerts its owner. The link stays open.
pub const LINK_DAILY_CEILING: u32 = 2000;
/// How many times the per-browser allowance (free failures and daily cap) a whole network
/// prefix gets, so several people behind one address are not slowed by one of them.
pub const LINK_NETWORK_ALLOWANCE: u32 = 4;
/// Passcode checks a link at its daily ceiling runs in one minute, counted in the
/// database across every source and every gateway process.
pub const LINK_SLOW_LANE_PER_MINUTE: u32 = 6;

const DAY_SECS: u64 = 86_400;

/// Back-off after `failures` consecutive failed attempts of one source on one link: none within the free
/// allowance, then one second, doubling with every further failure up to the cap.
pub fn link_backoff_secs(failures: u32) -> u64 {
    backoff_secs(failures, LINK_FREE_FAILURES)
}

/// Back-off after `failures` consecutive failed attempts with `free` of them allowed.
fn backoff_secs(failures: u32, free: u32) -> u64 {
    if failures < free {
        return 0;
    }
    let doublings = (failures - free).min(20);
    (1u64 << doublings).min(LINK_MAX_BACKOFF_SECS)
}

/// In-process rate limiter for gateway attempts. It is a cheap first filter only: it
/// cannot see other processes. The counts that hold across the fleet are the per-link
/// failure rows on the primary.
pub trait RateLimiter: Send + Sync {
    /// Count one attempt. `Err` carries the seconds to wait.
    fn attempt(&self, bucket: RateBucket, key: &[u8; 32], now: UnixTime) -> Result<(), u64>;
}

/// One limiter lane: the bucket and its keyed subject.
type RateKey = (RateBucket, [u8; 32]);
/// Window index and the attempts seen in it.
type RateWindow = (u64, u32);

/// Fixed-window in-process limiter.
pub struct FixedWindowLimiter {
    window_secs: u64,
    network_max: u32,
    link_max: u32,
    recipient_max: u32,
    windows: Mutex<HashMap<RateKey, RateWindow>>,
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
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |busy| {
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
/// a counted failed attempt, a back-off and an audit record that must persist.
#[derive(Debug)]
#[must_use = "commit the transaction for a refusal too: it may carry a counted failed attempt"]
pub enum Gate<T> {
    Granted(T),
    Refused(GateRefusal),
}

impl<T> Gate<T> {
    /// Finish a gateway step: run `commit` whatever the outcome, then hand the outcome
    /// back. Rolling back on [`Gate::Refused`] would erase the failed attempt it counted.
    ///
    /// TODO(S06-02 HTTP): the `/v1/share/challenge` and `/v1/share/redeem` handlers must
    /// end every gateway transaction through this method and never roll back a refusal.
    /// Tracked in the story file under "Open wiring", and pinned by the integration test
    /// `a_refused_gateway_step_persists_only_when_it_is_settled`.
    pub fn settle(
        self,
        commit: impl FnOnce() -> Result<(), DriveError>,
    ) -> Result<Self, DriveError> {
        commit()?;
        Ok(self)
    }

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

/// Opaque digest of the client's network prefix, computed at ingress.
///
/// Derive it only from the client address the edge itself verified on the connection it
/// terminated. Never derive it from `X-Forwarded-For` or any other header a client can
/// set. Hash the prefix, not the full address: the whole `/32` for IPv4, and the `/56`
/// (or the `/64` where the operator delegates only that) for IPv6, so that a client
/// cannot get a fresh key by moving inside its own allocation. The back-off trusts this
/// value: a key a client can vary is a back-off a client can reset.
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
/// Private Vault content is never covered: any Vault item on the path closes it.
pub fn link_scope_allows(path: &[PathNode], linked: ItemId) -> bool {
    let Some(last) = path.last() else {
        return false;
    };
    if !last.is_root || path.iter().any(|node| node.trashed || node.vault) {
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
    actor_id: Option<ActorId>,
    mailbox: Option<String>,
}

/// Where a gateway attempt comes from, as far as the back-off is concerned.
struct Source {
    /// The counters this source is held to, widest first. Empty for a signed-in visitor
    /// whose direct grant already covers the link's role, who is not slowed.
    keys: Vec<SourceKey>,
    /// The signed-in account, for the audit record.
    actor: Option<ActorId>,
    /// For a signed-in visitor who is not slowed: the counter that caps how many of their
    /// failures a day count toward the link's ceiling.
    exempt: Option<Mac32>,
}

/// One set of counters and its allowance.
struct SourceKey {
    mac: Mac32,
    /// Consecutive failures before the back-off starts.
    free: u32,
    /// Failures in one UTC day before the key waits until the next day.
    cap: u32,
}

/// One attempt, counted before the secret is checked.
enum Attempt {
    /// The source is not subject to the back-off.
    Exempt,
    /// Counted. `locked_out` when this attempt, if it fails, starts a wait.
    Reserved { locked_out: bool },
    /// The source is waiting. Nothing was counted and nothing is checked.
    Blocked(GateRefusal),
}

/// The outcome of the passcode step.
struct PasscodeCheck {
    /// `None` when the link has no passcode or it was right.
    refusal: Option<GateRefusal>,
    /// Whether a passcode was compared, right or wrong. A missing passcode, a waiting
    /// source or a full lane compares nothing.
    evaluated: bool,
}

impl PasscodeCheck {
    const fn passed(evaluated: bool) -> Self {
        Self {
            refusal: None,
            evaluated,
        }
    }

    const fn skipped(refusal: GateRefusal) -> Self {
        Self {
            refusal: Some(refusal),
            evaluated: false,
        }
    }
}

/// A one-time code that matched. Its challenge is not spent yet.
struct VerifiedCode {
    challenge_id: ChallengeId,
    mailbox_mac: Mac32,
    passcode_checked: bool,
}

/// Telemetry decision for a refusal of the passcode step.
fn passcode_decision(refusal: &GateRefusal) -> ShareDecision {
    match refusal.code {
        GateErrorCode::RateLimited => ShareDecision::RateLimited,
        _ => ShareDecision::PasscodeRejected,
    }
}

/// Which secret a failed attempt got wrong.
#[derive(Clone, Copy)]
enum FailedSecret {
    Passcode,
    Otp,
}

/// The one-time-code mail queued by a challenge and read back by the mail worker. It
/// holds the mailbox and no code: the code is minted at delivery.
#[derive(Clone)]
pub struct CodeMail {
    pub challenge_id: ChallengeId,
    pub link_id: LinkId,
    pub generation: u64,
    pub browser_mac: Mac32,
    pub expires_at: UnixTime,
    /// Whether the challenge checked the passcode. A link at its daily ceiling mails a
    /// code first and checks the passcode at redemption.
    pub passcode_checked: bool,
    mailbox: SecretString,
}

impl CodeMail {
    fn encode(&self) -> Vec<u8> {
        Wire::new()
            .uuid(self.challenge_id.0)
            .uuid(self.link_id.0)
            .u64(self.generation)
            .bytes(self.browser_mac.as_bytes())
            .u64(self.expires_at.secs())
            .byte(u8::from(self.passcode_checked))
            .bytes(self.mailbox.expose().as_bytes())
            .done()
    }

    /// Read back an opened outbox payload.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut wire = Unwire::new(bytes);
        let challenge_id = ChallengeId(wire.uuid().ok()?);
        let link_id = LinkId(wire.uuid().ok()?);
        let generation = wire.u64().ok()?;
        let browser_mac = Mac32::from_bytes(<[u8; 32]>::try_from(wire.slice(32).ok()?).ok()?);
        let expires_at = UnixTime(wire.u64().ok()?);
        let passcode_checked = match wire.byte().ok()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let mailbox = core::str::from_utf8(wire.rest()).ok()?;
        if mailbox.is_empty() {
            return None;
        }
        Some(Self {
            challenge_id,
            link_id,
            generation,
            browser_mac,
            expires_at,
            passcode_checked,
            mailbox: SecretString::new(mailbox),
        })
    }
}

impl core::fmt::Debug for CodeMail {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CodeMail")
            .field("challenge_id", &self.challenge_id)
            .field("link_id", &self.link_id)
            .field("generation", &self.generation)
            .field("passcode_checked", &self.passcode_checked)
            .finish_non_exhaustive()
    }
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
    link_ceiling: u32,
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
            link_ceiling: LINK_DAILY_CEILING,
        }
    }

    /// Use another per-link daily ceiling than [`LINK_DAILY_CEILING`].
    pub fn with_link_daily_ceiling(mut self, ceiling: u32) -> Self {
        self.link_ceiling = ceiling.max(1);
        self
    }

    /// How many failures a day of one signed-in visitor who is not slowed count toward
    /// the link's ceiling: the per-source cap, and always fewer than the ceiling itself.
    fn exempt_daily_cap(&self) -> u32 {
        LINK_DAILY_FAILURE_CAP.min(self.link_ceiling.saturating_sub(1))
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
        // Refused, retryably, while a restore waits for its reconcile: the restored link
        // may be one that was revoked or narrowed since the backup.
        tx.backend().get_workspace(scope)?;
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

    /// The passcode step of a gateway request. The attempt is reserved for its source
    /// before the Argon2id work, which runs in a bounded lane, and is given back when the
    /// passcode is right. With `slow`, the link is at its daily ceiling and the check
    /// first takes one of the few slots the whole fleet shares each minute.
    fn gate_passcode(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        gate: &GateRequest<'_>,
        slow: bool,
    ) -> Result<PasscodeCheck, DriveError> {
        let Some(phc) = link.passcode_phc.as_deref() else {
            return Ok(PasscodeCheck::passed(false));
        };
        let Some(passcode) = gate
            .passcode
            .filter(|p| !p.is_empty() && p.len() <= MAX_PASSCODE_BYTES)
        else {
            return Ok(PasscodeCheck::skipped(GateRefusal::new(
                GateErrorCode::PasscodeRequired,
            )));
        };
        let source = self.source(tx, link, gate);
        let attempt = match self.reserve(tx, link, &source)? {
            Attempt::Blocked(refusal) => return Ok(PasscodeCheck::skipped(refusal)),
            attempt => attempt,
        };
        if slow {
            let scope = tx.scope();
            let now = self.authority.now().secs();
            let taken = tx.backend().link_lane_take(
                scope,
                link.link_id,
                now / 60,
                LINK_SLOW_LANE_PER_MINUTE,
            )?;
            if !taken {
                // Nothing was checked, so the reservation is undone, not cleared.
                self.release(tx, link, &source, &attempt, false)?;
                return Ok(PasscodeCheck::skipped(GateRefusal::rate_limited(
                    60 - now % 60,
                )));
            }
        }
        let Some(lane) = self.lanes.try_acquire() else {
            self.release(tx, link, &source, &attempt, false)?;
            return Ok(PasscodeCheck::skipped(GateRefusal::rate_limited(1)));
        };
        let verified = verify_passcode(phc, passcode.expose().as_bytes());
        drop(lane);
        match verified {
            Ok(true) => {
                self.release(tx, link, &source, &attempt, true)?;
                Ok(PasscodeCheck::passed(true))
            }
            Ok(false) => {
                self.failed(tx, link, &source, &attempt, FailedSecret::Passcode, false)?;
                Ok(PasscodeCheck {
                    refusal: Some(GateRefusal::new(GateErrorCode::PasscodeRequired)),
                    evaluated: true,
                })
            }
            Err(_) => Err(DriveError::new(DriveErrorCode::Unavailable)),
        }
    }

    /// Who is attempting, for the back-off. A signed-in visitor is their account whatever
    /// network or browser they use. Anyone else is their network prefix, held to
    /// [`LINK_NETWORK_ALLOWANCE`] times the allowance, and within it their browser. The
    /// browser value is supplied by the client, so it is only ever an extra, narrower
    /// counter: changing it on every request gives no fresh allowance.
    fn source(&self, tx: &mut ScopedTx<'_>, link: &LinkRow, gate: &GateRequest<'_>) -> Source {
        let keys = self.outbox.keys();
        let narrow = |mac| SourceKey {
            mac,
            free: LINK_FREE_FAILURES,
            cap: LINK_DAILY_FAILURE_CAP,
        };
        if let Some(visitor) = gate.visitor.filter(|visitor| visitor.actor.tenant_bound) {
            let actor = visitor.actor.actor_id;
            // Someone the owner already gave at least the link's role gains nothing by
            // guessing. A lesser grant would gain the difference, so it is not exempt.
            let covered = self
                .authority
                .resolve(tx, &visitor.actor, link.item_id)
                .is_ok_and(|held| {
                    held.role >= ShareRole::Viewer
                        && held.role >= link.role
                        && matches!(held.source, GrantSource::Direct | GrantSource::Owner)
                });
            let account: [&[u8]; 2] = [b"actor", actor.0.as_bytes()];
            let exempt: [&[u8]; 2] = [b"exempt", actor.0.as_bytes()];
            return Source {
                keys: if covered {
                    Vec::new()
                } else {
                    vec![narrow(keys.source_mac(link.link_id.0, &account))]
                },
                actor: Some(actor),
                exempt: covered.then(|| keys.source_mac(link.link_id.0, &exempt)),
            };
        }
        let browser = keys.browser_mac(link.link_id.0, gate.browser_nonce);
        let network: [&[u8]; 2] = [b"net", &gate.network.0];
        let within: [&[u8]; 3] = [b"net", &gate.network.0, browser.as_bytes()];
        Source {
            keys: vec![
                SourceKey {
                    mac: keys.source_mac(link.link_id.0, &network),
                    free: LINK_FREE_FAILURES.saturating_mul(LINK_NETWORK_ALLOWANCE),
                    cap: LINK_DAILY_FAILURE_CAP.saturating_mul(LINK_NETWORK_ALLOWANCE),
                },
                narrow(keys.source_mac(link.link_id.0, &within)),
            ],
            actor: None,
            exempt: None,
        }
    }

    /// Count one attempt on every counter of its source before the secret is checked. One
    /// atomic upsert per counter counts it only while that counter is not waiting, so
    /// concurrent requests cannot run more checks than the back-off allows. Past a
    /// counter's free allowance the next wait is set here, and past its daily cap the
    /// wait lasts until the next UTC day. If any counter is waiting, nothing stays counted.
    fn reserve(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        source: &Source,
    ) -> Result<Attempt, DriveError> {
        if source.keys.is_empty() {
            return Ok(Attempt::Exempt);
        }
        let scope = tx.scope();
        let now = self.authority.now();
        let day = now.secs() / DAY_SECS;
        let mut locked_out = false;
        for (index, key) in source.keys.iter().enumerate() {
            match tx
                .backend()
                .attempt_reserve(scope, link.link_id, &key.mac, day, now)?
            {
                AttemptSlot::Blocked { until } => {
                    for earlier in &source.keys[..index] {
                        tx.backend()
                            .attempt_refund(scope, link.link_id, &earlier.mac, false)?;
                    }
                    return Ok(Attempt::Blocked(GateRefusal::rate_limited(
                        until.secs().saturating_sub(now.secs()).max(1),
                    )));
                }
                AttemptSlot::Reserved {
                    failures,
                    day_failures,
                } => {
                    let until = if day_failures >= key.cap {
                        Some(UnixTime((day + 1).saturating_mul(DAY_SECS)))
                    } else {
                        match backoff_secs(failures, key.free) {
                            0 => None,
                            wait => Some(now.plus(wait)),
                        }
                    };
                    if let Some(until) = until {
                        tx.backend()
                            .attempt_block(scope, link.link_id, &key.mac, until)?;
                        self.ledger_counter(
                            tx,
                            AclRevocation::LinkLockout {
                                item_id: link.item_id,
                                link: link.link_id,
                                source: key.mac,
                                failures,
                                day,
                                day_failures,
                                until,
                            },
                        )?;
                        locked_out = true;
                    }
                }
            }
        }
        Ok(Attempt::Reserved { locked_out })
    }

    /// Give a reserved attempt back on every counter. `passed` ends the source's run of
    /// failures; without it only this reservation is undone.
    fn release(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        source: &Source,
        attempt: &Attempt,
        passed: bool,
    ) -> Result<(), DriveError> {
        if !matches!(attempt, Attempt::Reserved { .. }) {
            return Ok(());
        }
        let scope = tx.scope();
        for key in &source.keys {
            tx.backend()
                .attempt_refund(scope, link.link_id, &key.mac, passed)?;
        }
        Ok(())
    }

    /// An attempt got its secret wrong: its reservation, if it has one, stands. A wait of
    /// the source, or (`challenge_locked`) the lockout of one challenge, writes an audit
    /// record in the same transaction. Every failure counts toward the link's daily
    /// ceiling. A signed-in visitor who is not slowed counts only up to
    /// [`Self::exempt_daily_cap`] failures a day, so they cannot bring the link to its
    /// ceiling alone. At or past the ceiling the owner is alerted and an audit record is
    /// written, once per link and day.
    fn failed(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        source: &Source,
        attempt: &Attempt,
        secret: FailedSecret,
        challenge_locked: bool,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        let now = self.authority.now();
        let locked_out = matches!(attempt, Attempt::Reserved { locked_out: true });
        // Counters first, audit records last: the audit chain has one writer per tenant,
        // and nothing here takes a row lock while it holds that place.
        let day = now.secs() / DAY_SECS;
        let counts = match (attempt, source.exempt.as_ref()) {
            // Nothing ever blocks this counter: it only caps the account's share.
            (Attempt::Exempt, Some(exempt)) => {
                match tx
                    .backend()
                    .attempt_reserve(scope, link.link_id, exempt, day, now)?
                {
                    AttemptSlot::Reserved { day_failures, .. } => {
                        day_failures <= self.exempt_daily_cap()
                    }
                    AttemptSlot::Blocked { .. } => false,
                }
            }
            _ => true,
        };
        let alert = counts && {
            let total = tx.backend().link_pressure_add(scope, link.link_id, day)?;
            let alert = total >= self.link_ceiling
                && tx.backend().link_alert_claim(scope, link.link_id, day)?;
            if alert {
                // Once per link and day: a restore must not take the link off its ceiling.
                self.ledger_counter(
                    tx,
                    AclRevocation::LinkCeiling {
                        item_id: link.item_id,
                        link: link.link_id,
                        day,
                        failures: total,
                    },
                )?;
            }
            alert
        };
        if locked_out || challenge_locked {
            let event = match secret {
                FailedSecret::Passcode => ShareAuditEvent::PasscodeLockout,
                FailedSecret::Otp => ShareAuditEvent::OtpLockout,
            };
            self.outbox.audit(
                tx,
                event,
                source.actor,
                Some(link.item_id),
                Some(link.link_id.0),
                now,
            )?;
        }
        if alert {
            self.outbox.audit(
                tx,
                ShareAuditEvent::LinkCeiling,
                None,
                Some(link.item_id),
                Some(link.link_id.0),
                now,
            )?;
            let mut reference = link.link_id.0.as_bytes().to_vec();
            reference.extend_from_slice(&day.to_be_bytes());
            self.outbox
                .publish(tx, TOPIC_LINK_ALERT, reference.clone(), &reference, now)?;
        }
        Ok(())
    }

    /// Keep a lockout or a link's ceiling across a restore: a ledger entry at the current
    /// epoch, in the attempt's transaction. A failed append fails the attempt.
    fn ledger_counter(
        &self,
        tx: &mut ScopedTx<'_>,
        revocation: AclRevocation,
    ) -> Result<(), DriveError> {
        let scope = tx.scope();
        let epoch = AclAuthority::primary_epoch(tx.backend(), scope)?;
        self.authority
            .ledger_revocation(tx, scope, revocation, epoch)
    }

    /// Whether the link reached its daily ceiling of failed attempts.
    fn under_pressure(&self, tx: &mut ScopedTx<'_>, link: &LinkRow) -> Result<bool, DriveError> {
        let scope = tx.scope();
        let day = self.authority.now().secs() / DAY_SECS;
        Ok(tx.backend().link_pressure(scope, link.link_id, day)? >= self.link_ceiling)
    }

    /// Whether the link asks for a one-time code now: by its own policy, or because it
    /// reached its daily ceiling of failed attempts.
    fn otp_needed(&self, tx: &mut ScopedTx<'_>, link: &LinkRow) -> Result<bool, DriveError> {
        Ok(link.otp_required || self.under_pressure(tx, link)?)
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
                    actor_id: Some(identity.actor.actor_id),
                    mailbox: Some(verified_mailbox(identity)?),
                })
            }
        }
    }

    /// `POST /v1/share/challenge`: after the passcode and audience checks, queue the mail
    /// of a one-time code for this challenge, mailbox, link generation, browser nonce and
    /// link. The code will expire at `min(now + 10 minutes, link expiry)`.
    ///
    /// The link row is read `FOR SHARE` and nothing is mailed here: the outbox message
    /// commits with this transaction and [`Self::deliver_code`] mints and mails the code
    /// afterwards. Commit the transaction whatever the outcome ([`Gate::settle`]).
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
        let Some(link) = self.live_link(tx, location, input.gate.token, RowLock::Shared)? else {
            return refuse(GateErrorCode::NotFound, ShareDecision::Invalid, 0);
        };
        let pressed = self.under_pressure(tx, &link)?;
        if !(link.otp_required || pressed) {
            return refuse(
                GateErrorCode::InvalidInput,
                ShareDecision::Invalid,
                link.generation,
            );
        }
        // A link at its ceiling evaluates no passcode until a one-time code was redeemed,
        // so this step cannot be used to tell a right passcode from a wrong one. The code
        // records that, and its redemption checks the passcode whatever the day.
        if !pressed {
            if let Some(refusal) = self.gate_passcode(tx, &link, &input.gate, false)?.refusal {
                emit_redeem(
                    scope,
                    passcode_decision(&refusal),
                    link.generation,
                    ShareChannel::Mail,
                );
                return Ok(Gate::Refused(refusal));
            }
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
        let expires_at = UnixTime(now.plus(OTP_TTL_SECS).secs().min(link.expires_at.secs()));
        let mail = CodeMail {
            challenge_id: input.challenge_id,
            link_id: link.link_id,
            generation: link.generation,
            browser_mac: keys.browser_mac(link.link_id.0, input.gate.browser_nonce),
            expires_at,
            passcode_checked: !pressed,
            mailbox: SecretString::new(mailbox),
        };
        // One message per challenge ID: a retried request queues no second mail.
        self.outbox.publish(
            tx,
            TOPIC_CODE_MAIL,
            input.challenge_id.0.as_bytes().to_vec(),
            &mail.encode(),
            now,
        )?;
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

    /// Decrypt a [`TOPIC_CODE_MAIL`] outbox payload of `scope` for the mail worker.
    pub fn open_code_mail(
        &self,
        scope: DriveScope,
        payload_cipher: &[u8],
    ) -> Result<CodeMail, DriveError> {
        let plain = self.outbox.open(scope, TOPIC_CODE_MAIL, payload_cipher)?;
        CodeMail::decode(&plain).ok_or_else(|| DriveError::new(DriveErrorCode::Unavailable))
    }

    /// Mail worker step, in its own transaction after the challenge committed: mint a
    /// random eight-digit code bound to the challenge, mailbox, link generation, browser
    /// nonce and link, store only its keyed digest and mail it. Any earlier challenge of
    /// the same browser is invalidated.
    ///
    /// The link is read without a lock, so a slow mail server never holds up a
    /// revocation: a link changed in the meantime has a higher generation, and a code
    /// minted for the old one cannot be redeemed. The challenge's primary key makes the
    /// delivery happen once. A failed
    /// delivery rolls the challenge back with the caller's transaction. Returns `false`,
    /// and mails nothing, when the message is stale or was already delivered.
    pub fn deliver_code(&self, tx: &mut ScopedTx<'_>, mail: &CodeMail) -> Result<bool, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let now = self.authority.now();
        let Some(link) = tx.backend().link_get(scope, mail.link_id, RowLock::None)? else {
            return Ok(false);
        };
        if !link.is_live(now)
            || !self.otp_needed(tx, &link)?
            || link.generation != mail.generation
            || now.secs() >= mail.expires_at.secs()
        {
            return Ok(false);
        }
        let path = tx.backend().acl_path(scope, link.item_id)?;
        if !link_scope_allows(&path, link.item_id) {
            return Ok(false);
        }
        // An existing row is an earlier delivery. Two deliveries running at once are
        // settled by the primary key, not by this read: the second insert below waits for
        // the first transaction and then fails, before its mail is sent.
        if tx
            .backend()
            .challenge_lock(scope, mail.challenge_id)?
            .is_some()
        {
            return Ok(false);
        }
        let keys = self.outbox.keys();
        let mailbox_mac = keys.mailbox_mac(scope.tenant_id.0, mail.mailbox.expose());
        tx.backend()
            .challenges_invalidate(scope, link.link_id, Some(&mail.browser_mac), now)?;
        let code = generate_otp(self.outbox.rng())
            .map_err(|_| DriveError::new(DriveErrorCode::Unavailable))?;
        let code_mac = keys.otp_mac(
            &OtpBinding {
                challenge_id: mail.challenge_id.0,
                link_id: link.link_id.0,
                generation: link.generation,
                browser_mac: &mail.browser_mac,
                mailbox_mac: &mailbox_mac,
            },
            code.expose(),
        );
        tx.backend().challenge_insert(
            scope,
            &ChallengeRow {
                challenge_id: mail.challenge_id,
                link_id: link.link_id,
                generation: link.generation,
                browser_mac: mail.browser_mac,
                email_mac: mailbox_mac,
                code_mac,
                attempts: 0,
                expires_at: mail.expires_at,
                consumed_at: None,
                passcode_checked: mail.passcode_checked,
            },
        )?;
        self.mailer.send_code(scope.region, &mail.mailbox, &code)?;
        Ok(true)
    }

    /// Verify a one-time code under the challenge row lock. A wrong code is counted on
    /// the challenge, where the count stops at five, and for its source in the shared
    /// store. A right code is not spent here: the caller spends it once the rest of the
    /// redemption was evaluated, and the row lock held until commit makes that happen
    /// at most once.
    fn verify_otp(
        &self,
        tx: &mut ScopedTx<'_>,
        link: &LinkRow,
        audience: &Audience,
        input: &Redemption<'_>,
    ) -> Result<Result<VerifiedCode, (GateRefusal, ShareDecision)>, DriveError> {
        let scope = tx.scope();
        let now = self.authority.now();
        let keys = self.outbox.keys();
        let rejected = |decision| {
            Ok(Err((
                GateRefusal::new(GateErrorCode::OtpRejected),
                decision,
            )))
        };
        let Some((challenge_id, code)) = input.otp else {
            return Ok(Err((
                GateRefusal::new(GateErrorCode::OtpRequired),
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
        // The attempt is counted for its source before the code is compared.
        let source = self.source(tx, link, &input.gate);
        let attempt = match self.reserve(tx, link, &source)? {
            Attempt::Blocked(refusal) => return Ok(Err((refusal, ShareDecision::RateLimited))),
            attempt => attempt,
        };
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
            let attempts = tx.backend().challenge_fail(scope, challenge_id)?;
            self.failed(
                tx,
                link,
                &source,
                &attempt,
                FailedSecret::Otp,
                attempts >= OTP_MAX_ATTEMPTS,
            )?;
            return rejected(ShareDecision::OtpRejected);
        }
        // A right code ends the source's run of failures only when nothing else is left to
        // check. A code mailed without a passcode check gives its reservation back but
        // keeps the count, so the passcode's back-off is not wiped before the passcode is
        // looked at: the passcode clears it when it passes.
        let settled = challenge.passcode_checked || link.passcode_phc.is_none();
        self.release(tx, link, &source, &attempt, settled)?;
        Ok(Ok(VerifiedCode {
            challenge_id,
            mailbox_mac: challenge.email_mac,
            passcode_checked: challenge.passcode_checked,
        }))
    }

    /// `POST /v1/share/redeem`: exchange the link secret, and the passcode and one-time
    /// code when the link requires them, for an opaque session scoped to this one link.
    /// The session expires at `min(now + 15 minutes, link expiry)`.
    ///
    /// Commit the transaction whatever the outcome ([`Gate::settle`]): a refusal may have
    /// counted a failed passcode or one-time-code attempt.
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

        // With a one-time code required by the link, a challenge made below the ceiling was
        // issued only after the passcode check for this generation, so the two requirements
        // compose. A link at its daily ceiling asks for a code too, and mails it without a
        // passcode check.
        let pressed = self.under_pressure(tx, &link)?;
        let identity_mac = if link.otp_required || pressed {
            let code = match self.verify_otp(tx, &link, &audience, input)? {
                Ok(code) => code,
                Err((refusal, decision)) => {
                    emit_redeem(scope, decision, link.generation, ShareChannel::Api);
                    return Ok(Gate::Refused(refusal));
                }
            };
            // A code mailed without a passcode check gets one here, after the code, whether
            // or not the link is still at its ceiling: the ceiling is counted per UTC day,
            // and a code asked for before midnight can be redeemed after it. At the ceiling
            // the check runs in the fleet-wide slow lane.
            if !code.passcode_checked {
                let check = self.gate_passcode(tx, &link, &input.gate, pressed)?;
                if let Some(refusal) = check.refusal {
                    // A passcode that was looked at, right or wrong, spends the code. A
                    // refusal that looked at nothing, such as a full lane, leaves it.
                    if check.evaluated {
                        tx.backend().challenge_consume(
                            scope,
                            code.challenge_id,
                            self.authority.now(),
                        )?;
                    }
                    emit_redeem(
                        scope,
                        passcode_decision(&refusal),
                        link.generation,
                        ShareChannel::Api,
                    );
                    return Ok(Gate::Refused(refusal));
                }
            }
            tx.backend()
                .challenge_consume(scope, code.challenge_id, self.authority.now())?;
            Some(code.mailbox_mac)
        } else {
            if let Some(refusal) = self.gate_passcode(tx, &link, &input.gate, false)?.refusal {
                emit_redeem(
                    scope,
                    passcode_decision(&refusal),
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

        let (epoch, ceiling) = AclAuthority::primary_policy(tx.backend(), scope)
            .map_err(|denied| (denied, denied.decision()))?;
        // The organization ceiling caps a link as it caps every account grant.
        let role = cap_role(role, ceiling);
        if role == ShareRole::None {
            return Err(hidden(ShareDecision::AudienceDenied));
        }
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
        let authorized = self
            .authorize(tx, location, cookie, Some(item_id), action)
            .and_then(|(authority, link, session)| {
                let version = self
                    .current_version(tx, item_id)
                    .map_err(|denied| (denied, denied.decision()))?;
                Ok((authority, link, session, version))
            });
        match authorized {
            Ok((authority, link, session, version)) => {
                emit_check(
                    scope,
                    item_id,
                    ShareDecision::Allowed,
                    epoch_u64(authority.epoch()),
                    link.generation,
                    channel,
                );
                Ok(Permit::new(&authority, action)
                    .with_version(version)
                    .with_session(PermitSession {
                        scope,
                        link_id: link.link_id,
                        session_mac: session.session_mac,
                    }))
            }
            Err((denied, decision)) => {
                emit_check(scope, item_id, decision, 0, 0, channel);
                Err(denied)
            }
        }
    }

    /// The item's current version on the primary, checked to be a version of this item.
    /// `None` for a folder or a file without content.
    fn current_version(
        &self,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
    ) -> Result<Option<VersionId>, Denied> {
        let scope = tx.scope();
        let item = tx
            .backend()
            .get_item(scope, item_id)
            .map_err(|_| Denied::Unavailable)?
            .ok_or(Denied::Hidden)?;
        let Some(head) = item.head_id else {
            return Ok(None);
        };
        let version = tx
            .backend()
            .get_version(scope, item_id, head)
            .map_err(|_| Denied::Unavailable)?
            .ok_or(Denied::Unavailable)?;
        if version.item_id != item_id || version.version_id != head {
            return Err(Denied::Unavailable);
        }
        Ok(Some(head))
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
    /// every listing. Restricted and Private Vault children are omitted without a trace
    /// or a count.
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
            .filter(|row| row.boundary == AccessBoundary::Inherit && !row.vault)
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
            vault: false,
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
    fn a_vault_item_anywhere_on_the_path_is_outside_every_link() {
        // file(40) -> vault(30) -> linked(20) -> root(10)
        let mut path = [
            node(40, 0, INHERIT),
            node(30, 1, INHERIT),
            node(20, 2, INHERIT),
            root(3),
        ];
        assert!(link_scope_allows(&path, item(20)));
        // The requested item itself is Vault content.
        path[0].vault = true;
        assert!(!link_scope_allows(&path, item(20)));
        // A Vault folder sits between the link and the item.
        path[0].vault = false;
        path[1].vault = true;
        assert!(!link_scope_allows(&path, item(20)));
        // The linked item is in the Vault, or the link sits on the root above a Vault.
        path[1].vault = false;
        path[2].vault = true;
        assert!(!link_scope_allows(&path, item(20)));
        assert!(!link_scope_allows(&path, item(10)));
    }

    #[test]
    fn link_back_off_is_exponential_after_the_free_allowance_and_capped() {
        for failures in 0..LINK_FREE_FAILURES {
            assert_eq!(link_backoff_secs(failures), 0, "{failures}");
        }
        assert_eq!(link_backoff_secs(LINK_FREE_FAILURES), 1);
        assert_eq!(link_backoff_secs(LINK_FREE_FAILURES + 1), 2);
        assert_eq!(link_backoff_secs(LINK_FREE_FAILURES + 5), 32);
        assert_eq!(
            link_backoff_secs(LINK_FREE_FAILURES + 12),
            LINK_MAX_BACKOFF_SECS
        );
        assert_eq!(link_backoff_secs(u32::MAX), LINK_MAX_BACKOFF_SECS);
    }

    #[test]
    fn a_refused_gate_step_is_still_committed() {
        let mut commits = 0u32;
        let refused: Gate<()> = Gate::Refused(GateRefusal::new(GateErrorCode::OtpRejected));
        let settled = refused
            .settle(|| {
                commits += 1;
                Ok(())
            })
            .expect("commit");
        assert_eq!(
            settled.refusal().map(|refusal| refusal.code),
            Some(GateErrorCode::OtpRejected)
        );
        let granted = Gate::Granted(7u8)
            .settle(|| {
                commits += 1;
                Ok(())
            })
            .expect("commit");
        assert_eq!(granted.granted(), Some(7));
        assert_eq!(commits, 2);
        // A failed commit is an error, never a silent refusal.
        let lost: Result<Gate<()>, DriveError> =
            Gate::Refused(GateRefusal::new(GateErrorCode::OtpRejected))
                .settle(|| Err(DriveError::new(DriveErrorCode::Unavailable)));
        assert!(lost.is_err());
    }

    #[test]
    fn code_mail_round_trips_and_never_formats_the_mailbox() {
        let mail = CodeMail {
            challenge_id: ChallengeId(Uuid::from_u128(1)),
            link_id: LinkId(Uuid::from_u128(2)),
            generation: 3,
            browser_mac: Mac32::from_bytes([4; 32]),
            expires_at: UnixTime(5),
            passcode_checked: true,
            mailbox: SecretString::new("reviewer@example.test"),
        };
        let decoded = CodeMail::decode(&mail.encode()).expect("payload");
        assert_eq!(
            (decoded.challenge_id, decoded.link_id, decoded.generation),
            (mail.challenge_id, mail.link_id, mail.generation)
        );
        assert!(decoded.browser_mac == mail.browser_mac);
        assert_eq!(decoded.expires_at, mail.expires_at);
        assert!(decoded.passcode_checked);
        assert!(decoded.mailbox.expose() == "reviewer@example.test");
        // A code mailed at the ceiling, without a passcode check, says so after the trip.
        let unchecked = CodeMail {
            passcode_checked: false,
            ..mail.clone()
        };
        assert!(
            !CodeMail::decode(&unchecked.encode())
                .expect("payload")
                .passcode_checked
        );
        // The flag is one byte, 0 or 1, right before the mailbox. Anything else is refused.
        let mut forged = mail.encode();
        forged[80] = 2;
        assert!(CodeMail::decode(&forged).is_none());
        assert!(!format!("{decoded:?}").contains("reviewer"));
        assert!(CodeMail::decode(&mail.encode()[..80]).is_none());
        assert!(CodeMail::decode(&[]).is_none());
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

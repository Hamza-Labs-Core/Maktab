//! Explicit account actions only. The regional native service owns discovery,
//! JWKS rotation, ID-token validation and DPoP-bound regional token issuance.
use maktab_crypto::{OsRandom, SecretString};
use maktab_protocol::{
    auth::{AuthEnvironment, Issuer},
    native::{DeviceAuthorization, Locale, NativeStartResponse, NATIVE_TRANSACTION_TTL_SECS},
    HomeRegion, WorkspaceId,
};
use maktab_sdk::auth::{
    device_code::{PollObservation, PollPlan, PollStep},
    loopback::{LoopbackError, LoopbackReceiver},
    native::NativeAttempt,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Policy,
    Unavailable,
    Cancelled,
    Denied,
    Expired,
    Invalid,
    UseDeviceCode,
}

pub struct Account {
    environment: AuthEnvironment,
    workspace: WorkspaceId,
    region: HomeRegion,
    issuer: Issuer,
}
impl Account {
    pub fn consumer(
        environment: AuthEnvironment,
        workspace: WorkspaceId,
        region: HomeRegion,
    ) -> Result<Self, Error> {
        if matches!(region, HomeRegion::MeKsa | HomeRegion::Ae) || workspace.0.is_nil() {
            return Err(Error::Policy);
        }
        Ok(Self {
            environment,
            workspace,
            region,
            issuer: Issuer::registered(environment),
        })
    }
    /// Only a provisioned regional broker is accepted for sovereign workspaces.
    pub fn domestic(
        environment: AuthEnvironment,
        workspace: WorkspaceId,
        broker: Issuer,
    ) -> Result<Self, Error> {
        let region = HomeRegion::MeKsa;
        let host = environment.regional_host(region).ok_or(Error::Policy)?;
        if workspace.0.is_nil() || !broker.as_str().starts_with(&format!("https://{host}/")) {
            return Err(Error::Policy);
        }
        Ok(Self {
            environment,
            workspace,
            region,
            issuer: broker,
        })
    }
    pub fn environment(&self) -> AuthEnvironment {
        self.environment
    }
    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }
    pub fn region(&self) -> HomeRegion {
        self.region
    }
    pub fn issuer(&self) -> &str {
        self.issuer.as_str()
    }
}
pub struct Start<'a> {
    pub account: &'a Account,
    pub redirect: &'a str,
    pub challenge: &'a str,
    pub state: &'a SecretString,
    pub nonce: &'a SecretString,
}
pub struct Exchange<'a> {
    pub account: &'a Account,
    pub tx: Uuid,
    pub redirect: &'a str,
    pub code: &'a SecretString,
    pub verifier: &'a SecretString,
}
/// Implement with the authenticated regional API and installation DPoP key.
/// Start sends the Desktop client kind. Exchange returns only a pending result;
/// callers commit it on the UI thread if the initiating switch is still current.
pub trait RegionalAuth {
    type Pending;
    fn start(&self, request: Start<'_>) -> Result<NativeStartResponse, Error>;
    fn exchange(&self, request: Exchange<'_>) -> Result<Self::Pending, Error>;
}

fn live(cancel: &AtomicBool, deadline: Instant) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        Err(Error::Cancelled)
    } else if Instant::now() >= deadline {
        Err(Error::Expired)
    } else {
        Ok(())
    }
}
/// Consumes the bound socket. No callback can arrive through ordinary IPC.
pub fn sign_in<T: RegionalAuth>(
    account: &Account,
    api: &T,
    browser: impl FnOnce(&str) -> Result<(), Error>,
    cancel: &AtomicBool,
    locale: Locale,
) -> Result<T::Pending, Error> {
    tracing::info!(name:"oauth.flow",flow="loopback");
    let result = run(account, api, browser, cancel, locale);
    let failure = match result.as_ref().err() {
        None => "none",
        Some(Error::Policy) => "policy",
        Some(Error::Unavailable) => "unavailable",
        Some(Error::Denied) => "denied",
        Some(Error::Cancelled) => "cancelled",
        Some(Error::Expired) => "expired",
        Some(Error::Invalid) => "invalid",
        Some(Error::UseDeviceCode) => "use_device",
    };
    tracing::info!(name: "oauth.outcome",failure);
    result
}
fn run<T: RegionalAuth>(
    account: &Account,
    api: &T,
    browser: impl FnOnce(&str) -> Result<(), Error>,
    cancel: &AtomicBool,
    locale: Locale,
) -> Result<T::Pending, Error> {
    let mut deadline = Instant::now() + Duration::from_secs(NATIVE_TRANSACTION_TTL_SECS);
    live(cancel, deadline)?;
    let receiver = LoopbackReceiver::bind_v4()
        .or_else(|_| LoopbackReceiver::bind_v6())
        .map_err(|_| {
            if account.region == HomeRegion::MeKsa {
                Error::Unavailable
            } else {
                Error::UseDeviceCode
            }
        })?;
    let redirect = receiver.redirect_uri();
    let mut attempt = NativeAttempt::new(&OsRandom).map_err(|_| Error::Unavailable)?;
    let response = api.start(Start {
        account,
        redirect: &redirect,
        challenge: attempt.challenge(),
        state: attempt.state(),
        nonce: attempt.nonce(),
    })?;
    attempt.set_start(&response);
    let url = Zeroizing::new(response.authorization_url);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_secs();
    deadline = deadline.min(
        Instant::now()
            + Duration::from_secs(
                response
                    .expires_at
                    .0
                    .saturating_sub(now)
                    .min(NATIVE_TRANSACTION_TTL_SECS),
            ),
    );
    live(cancel, deadline)?;
    if response.tx.is_nil()
        || url.len() > 8192
        || !url.starts_with(&format!("{}/", account.issuer()))
        || url.contains(['#', '\\'])
        || !url.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Error::Invalid);
    }
    browser(&url)?;
    drop(url);
    live(cancel, deadline)?;
    let code = receiver
        .wait(
            &attempt,
            account.issuer(),
            deadline.saturating_duration_since(Instant::now()),
            cancel,
            locale,
        )
        .map_err(|e| match e {
            LoopbackError::TimedOut => Error::Expired,
            LoopbackError::Denied => Error::Denied,
            LoopbackError::Cancelled => Error::Cancelled,
            LoopbackError::Io(_) => Error::Unavailable,
        })?;
    live(cancel, deadline)?;
    let pending = api.exchange(Exchange {
        account,
        tx: response.tx,
        redirect: &redirect,
        code: &code,
        verifier: attempt.verifier(),
    })?;
    live(cancel, deadline)?;
    Ok(pending)
}

pub struct DeviceFlow {
    plan: PollPlan,
    step: PollStep,
    next: u64,
    expires: u64,
    tx: Uuid,
    code: SecretString,
    uri: String,
}
impl DeviceFlow {
    pub fn new(account: &Account, response: DeviceAuthorization, now: u64) -> Result<Self, Error> {
        if account.region == HomeRegion::MeKsa
            || response.verification_uri != format!("{}/activate", account.issuer())
            || response.tx.is_nil()
            || response.user_code.is_empty()
            || response.user_code.len() > 64
            || !response
                .user_code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(Error::Policy);
        }
        tracing::info!(name: "oauth.flow",flow="device");
        let plan = PollPlan::new(response.interval, response.expires_in, now);
        let step = plan.first(now);
        Ok(Self {
            plan,
            step,
            next: now.saturating_add(plan.interval()),
            expires: now.saturating_add(
                response
                    .expires_in
                    .min(maktab_protocol::native::DEVICE_MAX_LIFETIME_SECS),
            ),
            tx: response.tx,
            code: SecretString::new(response.user_code),
            uri: response.verification_uri,
        })
    }
    pub fn display(&self) -> (&str, &str) {
        (self.code.expose(), &self.uri)
    }
    /// Use a monotonic clock in seconds. Drop the flow to cancel.
    pub fn poll(&mut self, now: u64, call: impl FnOnce(Uuid) -> PollObservation) -> PollStep {
        use maktab_protocol::native::PollState;
        if let PollStep::Stop(_) = self.step {
            return self.step;
        }
        if now >= self.expires {
            self.step = PollStep::Stop(PollState::Expired)
        } else if now < self.next {
            return PollStep::WaitSecs(self.next - now);
        } else {
            self.step = self.plan.next(call(self.tx), now);
            if let PollStep::WaitSecs(wait) = self.step {
                self.next = now.saturating_add(wait)
            }
        }
        self.step
    }
}

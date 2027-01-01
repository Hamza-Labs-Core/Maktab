//! Hamza Labs OIDC relying-party wire types shared by the regional BFF and the web shell.
//!
//! These types describe registered clients, login context, verified subjects and the
//! same-origin session bootstrap. None of them can carry an OAuth access, refresh or ID
//! token: the browser only ever sees opaque session metadata and a CSRF synchronizer token.

use crate::{ActorId, HomeRegion, TenantId};
use alloc::string::String;
use core::fmt;
use serde::{Deserialize, Serialize};

/// Login transactions expire five minutes after `POST /auth/start`.
pub const LOGIN_TRANSACTION_TTL_SECS: u64 = 5 * 60;
/// Regional browser sessions expire after 30 idle minutes.
pub const SESSION_IDLE_SECS: u64 = 30 * 60;
/// Regional browser sessions expire 12 hours after login regardless of activity.
pub const SESSION_ABSOLUTE_SECS: u64 = 12 * 60 * 60;
/// Admin and Sign require verified passkey or MFA assurance at most five minutes old.
pub const STEP_UP_MAX_AGE_SECS: u64 = 5 * 60;
/// Bounded clock skew accepted for `exp`, `iat`, `nbf` and `auth_time`.
pub const MAX_CLOCK_SKEW_SECS: u64 = 60;
/// Longest accepted issuer-scoped subject (OIDC Core section 2).
pub const MAX_SUBJECT_BYTES: usize = 255;
/// Longest accepted upstream session identifier.
pub const MAX_SID_BYTES: usize = 255;

const REDACTED: &str = "[REDACTED]";

/// Separate Hamza Labs deployments. Credentials, keys and sessions never cross them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthEnvironment {
    Production,
    Stage,
    Qa,
}

impl AuthEnvironment {
    pub const ALL: [Self; 3] = [Self::Production, Self::Stage, Self::Qa];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Stage => "stage",
            Self::Qa => "qa",
        }
    }

    /// Exact configured issuer. Discovery metadata must repeat it byte for byte.
    pub const fn issuer_url(self) -> &'static str {
        match self {
            Self::Production => "https://auth.hamzalabs.dev",
            Self::Stage => "https://auth.stage.hamzalabs.dev",
            Self::Qa => "https://auth.qa.hamzalabs.dev",
        }
    }

    /// A regional client cannot be inferred from the issuer alone.
    pub fn maktab_web_client_id(self, region: HomeRegion) -> Option<&'static str> {
        registered_client(self, region).map(|client| client.client_id)
    }

    /// Registered regional host. `ae` has no registered `maktab-web` redirect yet.
    pub const fn regional_host(self, region: HomeRegion) -> Option<&'static str> {
        match (self, region) {
            (Self::Production, HomeRegion::MeKsa) => Some("me.maktab.hamzalabs.dev"),
            (Self::Production, HomeRegion::Eu) => Some("eu.maktab.hamzalabs.dev"),
            (Self::Production, HomeRegion::Us) => Some("us.maktab.hamzalabs.dev"),
            (Self::Stage, HomeRegion::MeKsa) => Some("me.maktab.stage.hamzalabs.dev"),
            (Self::Stage, HomeRegion::Eu) => Some("eu.maktab.stage.hamzalabs.dev"),
            (Self::Stage, HomeRegion::Us) => Some("us.maktab.stage.hamzalabs.dev"),
            (Self::Qa, HomeRegion::MeKsa) => Some("me.maktab.qa.hamzalabs.dev"),
            (Self::Qa, HomeRegion::Eu) => Some("eu.maktab.qa.hamzalabs.dev"),
            (Self::Qa, HomeRegion::Us) => Some("us.maktab.qa.hamzalabs.dev"),
            (_, HomeRegion::Ae) => None,
        }
    }

    /// Exact `Origin` value a browser sends from the regional host.
    pub const fn regional_origin(self, region: HomeRegion) -> Option<&'static str> {
        match (self, region) {
            (Self::Production, HomeRegion::MeKsa) => Some("https://me.maktab.hamzalabs.dev"),
            (Self::Production, HomeRegion::Eu) => Some("https://eu.maktab.hamzalabs.dev"),
            (Self::Production, HomeRegion::Us) => Some("https://us.maktab.hamzalabs.dev"),
            (Self::Stage, HomeRegion::MeKsa) => Some("https://me.maktab.stage.hamzalabs.dev"),
            (Self::Stage, HomeRegion::Eu) => Some("https://eu.maktab.stage.hamzalabs.dev"),
            (Self::Stage, HomeRegion::Us) => Some("https://us.maktab.stage.hamzalabs.dev"),
            (Self::Qa, HomeRegion::MeKsa) => Some("https://me.maktab.qa.hamzalabs.dev"),
            (Self::Qa, HomeRegion::Eu) => Some("https://eu.maktab.qa.hamzalabs.dev"),
            (Self::Qa, HomeRegion::Us) => Some("https://us.maktab.qa.hamzalabs.dev"),
            (_, HomeRegion::Ae) => None,
        }
    }

    /// Exact registered `redirect_uri` for the regional `maktab-web` client.
    pub const fn callback_uri(self, region: HomeRegion) -> Option<&'static str> {
        match (self, region) {
            (Self::Production, HomeRegion::MeKsa) => {
                Some("https://me.maktab.hamzalabs.dev/auth/callback")
            }
            (Self::Production, HomeRegion::Eu) => {
                Some("https://eu.maktab.hamzalabs.dev/auth/callback")
            }
            (Self::Production, HomeRegion::Us) => {
                Some("https://us.maktab.hamzalabs.dev/auth/callback")
            }
            (Self::Stage, HomeRegion::MeKsa) => {
                Some("https://me.maktab.stage.hamzalabs.dev/auth/callback")
            }
            (Self::Stage, HomeRegion::Eu) => {
                Some("https://eu.maktab.stage.hamzalabs.dev/auth/callback")
            }
            (Self::Stage, HomeRegion::Us) => {
                Some("https://us.maktab.stage.hamzalabs.dev/auth/callback")
            }
            (Self::Qa, HomeRegion::MeKsa) => {
                Some("https://me.maktab.qa.hamzalabs.dev/auth/callback")
            }
            (Self::Qa, HomeRegion::Eu) => Some("https://eu.maktab.qa.hamzalabs.dev/auth/callback"),
            (Self::Qa, HomeRegion::Us) => Some("https://us.maktab.qa.hamzalabs.dev/auth/callback"),
            (_, HomeRegion::Ae) => None,
        }
    }

    const fn code(self) -> u16 {
        match self {
            Self::Production => 1,
            Self::Stage => 2,
            Self::Qa => 3,
        }
    }
}

/// One registered confidential `maktab-web` client. The secret lives in regional storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegisteredClient {
    pub region: HomeRegion,
    pub environment: AuthEnvironment,
    pub issuer: &'static str,
    pub client_id: &'static str,
}

impl RegisteredClient {
    const fn new(
        environment: AuthEnvironment,
        region: HomeRegion,
        client_id: &'static str,
    ) -> Self {
        Self {
            environment,
            region,
            issuer: environment.issuer_url(),
            client_id,
        }
    }
}

/// Public identifiers from hamza-labs-auth/config/clients.{production,stage,qa}.json.
/// Both callbacks at a regional origin use the same confidential client.
pub const REGISTERED_MAKTAB_WEB_CLIENTS: [RegisteredClient; 9] = [
    RegisteredClient::new(
        AuthEnvironment::Production,
        HomeRegion::MeKsa,
        "34787024-4dae-44bb-b589-7051c10af5a4",
    ),
    RegisteredClient::new(
        AuthEnvironment::Production,
        HomeRegion::Eu,
        "1251401b-717a-4bd3-82fb-20552e874fa3",
    ),
    RegisteredClient::new(
        AuthEnvironment::Production,
        HomeRegion::Us,
        "54f4b416-95a2-4309-8c8b-3958cd90963c",
    ),
    RegisteredClient::new(
        AuthEnvironment::Stage,
        HomeRegion::MeKsa,
        "46bb7b1e-b8ed-43fb-aff6-81a765ab540e",
    ),
    RegisteredClient::new(
        AuthEnvironment::Stage,
        HomeRegion::Eu,
        "cf73de17-6f1c-426b-879a-1230e70beff5",
    ),
    RegisteredClient::new(
        AuthEnvironment::Stage,
        HomeRegion::Us,
        "7c8f4aee-569a-4343-975a-068915691bff",
    ),
    RegisteredClient::new(
        AuthEnvironment::Qa,
        HomeRegion::MeKsa,
        "cb9690b0-6063-430c-955a-a02fd2169e10",
    ),
    RegisteredClient::new(
        AuthEnvironment::Qa,
        HomeRegion::Eu,
        "f1f371d7-6894-41f8-b7b9-5e37d1eaa26a",
    ),
    RegisteredClient::new(
        AuthEnvironment::Qa,
        HomeRegion::Us,
        "81e568ad-d675-4afd-8a12-6662e0eab529",
    ),
];

pub fn registered_client(
    environment: AuthEnvironment,
    region: HomeRegion,
) -> Option<RegisteredClient> {
    REGISTERED_MAKTAB_WEB_CLIENTS
        .into_iter()
        .find(|client| client.environment == environment && client.region == region)
}

/// The region comes from the configured site, never from the sign-in response.
pub fn registered_client_for_issuer(issuer: &str, region: HomeRegion) -> Option<RegisteredClient> {
    REGISTERED_MAKTAB_WEB_CLIENTS
        .into_iter()
        .find(|client| client.issuer == issuer && client.region == region)
}

/// Resolve an exact regional origin to its environment and region.
pub fn site_for_origin(origin: &str) -> Option<(AuthEnvironment, HomeRegion)> {
    for environment in AuthEnvironment::ALL {
        for region in [HomeRegion::MeKsa, HomeRegion::Eu, HomeRegion::Us] {
            if environment.regional_origin(region) == Some(origin) {
                return Some((environment, region));
            }
        }
    }
    None
}

fn is_plain_https_url(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    !rest.is_empty()
        && value.is_ascii()
        && !value.ends_with('/')
        && !value
            .bytes()
            .any(|byte| matches!(byte, b'?' | b'#' | b'@' | b'\\') || byte <= b' ' || byte == 0x7f)
}

/// Exact OIDC issuer identifier, compared byte for byte.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Issuer(String);

impl Issuer {
    /// Registered Hamza Labs issuer for one environment.
    pub fn registered(environment: AuthEnvironment) -> Self {
        Self(String::from(environment.issuer_url()))
    }

    /// Configured issuer: absolute `https` URL with no query, fragment, userinfo or trailing slash.
    pub fn parse(value: &str) -> Result<Self, LoginError> {
        if is_plain_https_url(value) {
            Ok(Self(String::from(value)))
        } else {
            Err(LoginError::InvalidIssuer)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Registered OAuth client identifier.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ClientId(String);

impl ClientId {
    pub fn registered(environment: AuthEnvironment, region: HomeRegion) -> Option<Self> {
        Some(Self(String::from(
            environment.maktab_web_client_id(region)?,
        )))
    }

    /// Deployment-configured client identifier (for example the S00-04 `maktab-desktop`
    /// and `maktab-mobile` public clients): 1-128 visible ASCII characters, no spaces.
    pub fn configured(value: &str) -> Result<Self, LoginError> {
        let valid = (1..=128).contains(&value.len())
            && value.bytes().all(|byte| byte.is_ascii_graphic())
            && !value.contains(['"', '\\']);
        if valid {
            Ok(Self(String::from(value)))
        } else {
            Err(LoginError::InvalidTransaction)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Issuer-scoped subject. Exact and case-sensitive; only meaningful together with an issuer.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Subject(String);

impl Subject {
    pub fn new(value: &str) -> Result<Self, LoginError> {
        if value.is_empty()
            || value.len() > MAX_SUBJECT_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(LoginError::InvalidClaims);
        }
        Ok(Self(String::from(value)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Upstream session identifier (`sid`). Only its keyed digest is stored.
#[derive(Clone, Eq, PartialEq)]
pub struct UpstreamSid(String);

impl UpstreamSid {
    pub fn new(value: &str) -> Result<Self, LoginError> {
        if value.is_empty() || value.len() > MAX_SID_BYTES || value.chars().any(char::is_control) {
            return Err(LoginError::InvalidClaims);
        }
        Ok(Self(String::from(value)))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for UpstreamSid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Exact registered regional callback. Never derived from request data.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RegisteredUri {
    environment: AuthEnvironment,
    region: HomeRegion,
    uri: &'static str,
}

impl RegisteredUri {
    pub const fn callback(environment: AuthEnvironment, region: HomeRegion) -> Option<Self> {
        match environment.callback_uri(region) {
            Some(uri) => Some(Self {
                environment,
                region,
                uri,
            }),
            None => None,
        }
    }

    pub const fn as_str(&self) -> &'static str {
        self.uri
    }

    pub const fn environment(&self) -> AuthEnvironment {
        self.environment
    }

    pub const fn region(&self) -> HomeRegion {
        self.region
    }

    /// Stable storage identifier for `login_tx.redirect_id`.
    pub const fn id(&self) -> u16 {
        let region = match self.region {
            HomeRegion::MeKsa => 1,
            HomeRegion::Eu => 2,
            HomeRegion::Us => 3,
            HomeRegion::Ae => 4,
        };
        self.environment.code() * 16 + region
    }
}

/// Seconds since the Unix epoch.
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct UnixTime(pub u64);

impl UnixTime {
    pub const fn secs(self) -> u64 {
        self.0
    }

    pub const fn plus(self, secs: u64) -> Self {
        Self(self.0.saturating_add(secs))
    }

    pub const fn minus(self, secs: u64) -> Self {
        Self(self.0.saturating_sub(secs))
    }
}

/// Authentication strength mapped from the upstream `amr` claim.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Assurance {
    Password,
    EmailOtp,
    Passkey,
    Mfa,
    Unknown,
}

impl Assurance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::EmailOtp => "email_otp",
            Self::Passkey => "passkey",
            Self::Mfa => "mfa",
            Self::Unknown => "unknown",
        }
    }

    /// Stable storage code for `web_sessions.assurance`.
    pub const fn code(self) -> i16 {
        match self {
            Self::Unknown => 0,
            Self::Password => 1,
            Self::EmailOtp => 2,
            Self::Passkey => 3,
            Self::Mfa => 4,
        }
    }

    /// Map RFC 8176 `amr` values. Unrecognized methods add no assurance.
    pub fn from_amr<'a, I: IntoIterator<Item = &'a str>>(values: I) -> Self {
        let mut password = false;
        let mut otp = false;
        let mut mfa = false;
        let mut passkey = false;
        for value in values {
            match value {
                "pwd" => password = true,
                "otp" => otp = true,
                "mfa" => mfa = true,
                "hwk" | "swk" | "fido" | "passkey" | "webauthn" => passkey = true,
                _ => {}
            }
        }
        if passkey {
            Self::Passkey
        } else if mfa || (password && otp) {
            Self::Mfa
        } else if otp {
            Self::EmailOtp
        } else if password {
            Self::Password
        } else {
            Self::Unknown
        }
    }

    /// Verified passkey or multi-factor authentication.
    pub const fn is_strong(self) -> bool {
        matches!(self, Self::Passkey | Self::Mfa)
    }

    /// Admin and Sign require strong assurance no older than [`STEP_UP_MAX_AGE_SECS`].
    pub const fn satisfies_step_up(self, auth_time: UnixTime, now: UnixTime) -> bool {
        self.is_strong()
            && auth_time.0 <= now.0.saturating_add(MAX_CLOCK_SKEW_SECS)
            && now.0.saturating_sub(auth_time.0) <= STEP_UP_MAX_AGE_SECS
    }
}

/// Organization identity binding. Pinned tenants never contact the default global issuer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgIdentityMode {
    DefaultHamzaSso,
    KsaLocalOnly,
}

/// Server-mapped local return route. Free-form return URLs are never accepted.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnRoute {
    Home,
    Drive,
    Settings,
    Admin,
    Sign,
}

impl ReturnRoute {
    pub const ALL: [Self; 5] = [
        Self::Home,
        Self::Drive,
        Self::Settings,
        Self::Admin,
        Self::Sign,
    ];

    pub const fn path(self) -> &'static str {
        match self {
            Self::Home => "/",
            Self::Drive => "/drive",
            Self::Settings => "/settings",
            Self::Admin => "/admin",
            Self::Sign => "/sign",
        }
    }

    pub const fn id(self) -> i16 {
        match self {
            Self::Home => 1,
            Self::Drive => 2,
            Self::Settings => 3,
            Self::Admin => 4,
            Self::Sign => 5,
        }
    }

    pub fn from_id(id: i16) -> Option<Self> {
        Self::ALL.into_iter().find(|route| route.id() == id)
    }

    pub fn from_path(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|route| route.path() == path)
    }

    /// Admin and signing destinations require recent verified passkey or MFA.
    pub const fn requires_step_up(self) -> bool {
        matches!(self, Self::Admin | Self::Sign)
    }
}

/// Everything a callback must match, fixed when the login transaction is created.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginContext {
    pub tenant: TenantId,
    pub region: HomeRegion,
    pub binding_ver: u64,
    pub issuer: Issuer,
    pub client: ClientId,
    pub redirect: RegisteredUri,
}

impl LoginContext {
    /// Context for the registered regional `maktab-web` client.
    pub fn registered(
        environment: AuthEnvironment,
        tenant: TenantId,
        region: HomeRegion,
        binding_ver: u64,
    ) -> Option<Self> {
        Some(Self {
            tenant,
            region,
            binding_ver,
            issuer: Issuer::registered(environment),
            client: ClientId::registered(environment, region)?,
            redirect: RegisteredUri::callback(environment, region)?,
        })
    }
}

/// Claims that survived signature, issuer, audience, time, nonce and assurance checks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedSubject {
    pub iss: Issuer,
    pub sub: Subject,
    pub sid: UpstreamSid,
    pub auth_time: UnixTime,
    pub assurance: Assurance,
}

/// Generic login failures. Upstream error text is never surfaced.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginError {
    InvalidTransaction,
    InvalidIssuer,
    InvalidClaims,
    StepUp,
    Unavailable,
}

impl LoginError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidTransaction => "invalid_transaction",
            Self::InvalidIssuer => "invalid_issuer",
            Self::InvalidClaims => "invalid_claims",
            Self::StepUp => "step_up",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl core::error::Error for LoginError {}

/// Same-origin, `no-store` session bootstrap. Opaque metadata and the CSRF synchronizer
/// token only: unknown fields (including any OAuth token) fail deserialization.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionBootstrap {
    pub csrf_token: String,
    pub environment: AuthEnvironment,
    pub region: HomeRegion,
    pub tenant_id: TenantId,
    pub actor_id: ActorId,
    pub assurance: Assurance,
    pub auth_time: UnixTime,
    pub idle_expires_at: UnixTime,
    pub absolute_expires_at: UnixTime,
    pub external_identity_disclosure: bool,
}

impl fmt::Debug for SessionBootstrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionBootstrap")
            .field("csrf_token", &REDACTED)
            .field("environment", &self.environment)
            .field("region", &self.region)
            .field("assurance", &self.assurance)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use uuid::Uuid;

    #[test]
    fn regional_clients_have_distinct_ids_and_exact_callbacks() {
        let expected = [
            (
                AuthEnvironment::Production,
                "https://auth.hamzalabs.dev",
                "maktab.hamzalabs.dev",
            ),
            (
                AuthEnvironment::Stage,
                "https://auth.stage.hamzalabs.dev",
                "maktab.stage.hamzalabs.dev",
            ),
            (
                AuthEnvironment::Qa,
                "https://auth.qa.hamzalabs.dev",
                "maktab.qa.hamzalabs.dev",
            ),
        ];
        let mut seen = alloc::collections::BTreeSet::new();
        for (environment, issuer, suffix) in expected {
            assert_eq!(registered_client(environment, HomeRegion::Ae), None);
            for (region, prefix) in [
                (HomeRegion::MeKsa, "me"),
                (HomeRegion::Eu, "eu"),
                (HomeRegion::Us, "us"),
            ] {
                let client = registered_client(environment, region).unwrap();
                assert!(seen.insert(client.client_id));
                assert_eq!(client.issuer, issuer);
                assert_eq!(registered_client_for_issuer(issuer, region), Some(client));
                let origin = format!("https://{prefix}.{suffix}");
                assert_eq!(environment.regional_origin(region), Some(origin.as_str()));
                let callback = format!("{origin}/auth/callback");
                let registered = RegisteredUri::callback(environment, region).unwrap();
                assert_eq!(registered.as_str(), callback);
                assert_eq!(site_for_origin(&origin), Some((environment, region)));
            }
            assert_eq!(RegisteredUri::callback(environment, HomeRegion::Ae), None);
        }
        assert_eq!(
            AuthEnvironment::Production.regional_host(HomeRegion::MeKsa),
            Some(HomeRegion::MeKsa.hostname())
        );
    }

    #[test]
    fn issuer_lookup_is_exact() {
        for candidate in [
            "https://auth.hamzalabs.dev/",
            "https://AUTH.hamzalabs.dev",
            "http://auth.hamzalabs.dev",
            "https://auth.hamzalabs.dev.evil.example",
            "https://evil.example/https://auth.hamzalabs.dev",
        ] {
            assert_eq!(
                registered_client_for_issuer(candidate, HomeRegion::Eu),
                None,
                "{candidate}"
            );
        }
        assert_eq!(site_for_origin("https://maktab.hamzalabs.dev"), None);
        assert_eq!(site_for_origin("https://me.maktab.hamzalabs.dev/"), None);
        assert_eq!(site_for_origin("null"), None);
    }

    #[test]
    fn issuer_parse_rejects_non_canonical_urls() {
        assert!(Issuer::parse("https://auth.hamzalabs.dev").is_ok());
        for bad in [
            "",
            "https://",
            "http://auth.hamzalabs.dev",
            "https://auth.hamzalabs.dev/",
            "https://auth.hamzalabs.dev?x=1",
            "https://auth.hamzalabs.dev#x",
            "https://user@auth.hamzalabs.dev",
            "https://auth.hamzalabs.dev /x",
        ] {
            assert_eq!(Issuer::parse(bad), Err(LoginError::InvalidIssuer), "{bad}");
        }
    }

    #[test]
    fn subjects_are_exact_and_redacted() {
        let lower = Subject::new("user-a").unwrap();
        let upper = Subject::new("USER-A").unwrap();
        assert_ne!(lower, upper);
        assert_eq!(format!("{lower:?}"), "[REDACTED]");
        assert!(Subject::new("").is_err());
        assert!(Subject::new("a\nb").is_err());
        let long = "x".repeat(MAX_SUBJECT_BYTES + 1);
        assert!(Subject::new(&long).is_err());
        let sid = UpstreamSid::new("sid-value").unwrap();
        assert_eq!(format!("{sid:?}"), "[REDACTED]");
    }

    #[test]
    fn amr_maps_to_assurance() {
        assert_eq!(Assurance::from_amr(["pwd"]), Assurance::Password);
        assert_eq!(Assurance::from_amr(["otp"]), Assurance::EmailOtp);
        assert_eq!(Assurance::from_amr(["pwd", "otp"]), Assurance::Mfa);
        assert_eq!(Assurance::from_amr(["mfa"]), Assurance::Mfa);
        assert_eq!(Assurance::from_amr(["hwk", "user"]), Assurance::Passkey);
        assert_eq!(Assurance::from_amr(["face"]), Assurance::Unknown);
        assert_eq!(Assurance::from_amr([]), Assurance::Unknown);
    }

    #[test]
    fn step_up_requires_recent_strong_assurance() {
        let now = UnixTime(10_000);
        assert!(Assurance::Passkey.satisfies_step_up(now.minus(STEP_UP_MAX_AGE_SECS), now));
        assert!(!Assurance::Passkey.satisfies_step_up(now.minus(STEP_UP_MAX_AGE_SECS + 1), now));
        assert!(!Assurance::Password.satisfies_step_up(now, now));
        assert!(!Assurance::EmailOtp.satisfies_step_up(now, now));
        assert!(!Assurance::Mfa.satisfies_step_up(now.plus(MAX_CLOCK_SKEW_SECS + 1), now));
        assert!(ReturnRoute::Admin.requires_step_up());
        assert!(ReturnRoute::Sign.requires_step_up());
        assert!(!ReturnRoute::Drive.requires_step_up());
    }

    #[test]
    fn return_routes_round_trip_through_ids_and_paths() {
        for route in ReturnRoute::ALL {
            assert_eq!(ReturnRoute::from_id(route.id()), Some(route));
            assert_eq!(ReturnRoute::from_path(route.path()), Some(route));
        }
        assert_eq!(ReturnRoute::from_path("//evil.example"), None);
        assert_eq!(
            ReturnRoute::from_path("/drive?next=https://evil.example"),
            None
        );
        assert_eq!(ReturnRoute::from_id(0), None);
    }

    #[test]
    fn bootstrap_rejects_token_fields_and_redacts_csrf() {
        let bootstrap = SessionBootstrap {
            csrf_token: String::from("csrf-canary"),
            environment: AuthEnvironment::Qa,
            region: HomeRegion::Eu,
            tenant_id: TenantId(Uuid::from_u128(1)),
            actor_id: ActorId(Uuid::from_u128(2)),
            assurance: Assurance::Passkey,
            auth_time: UnixTime(1),
            idle_expires_at: UnixTime(2),
            absolute_expires_at: UnixTime(3),
            external_identity_disclosure: false,
        };
        assert!(!format!("{bootstrap:?}").contains("csrf-canary"));
        let mut value = serde_json::to_value(&bootstrap).unwrap();
        assert_eq!(
            serde_json::from_value::<SessionBootstrap>(value.clone()).unwrap(),
            bootstrap
        );
        value["access_token"] = serde_json::Value::from("leak");
        assert!(serde_json::from_value::<SessionBootstrap>(value).is_err());
    }

    #[test]
    fn login_context_uses_registered_redirect() {
        let tenant = TenantId(Uuid::from_u128(7));
        let context =
            LoginContext::registered(AuthEnvironment::Stage, tenant, HomeRegion::Us, 3).unwrap();
        assert_eq!(context.issuer.as_str(), "https://auth.stage.hamzalabs.dev");
        assert_eq!(
            context.redirect.as_str(),
            "https://us.maktab.stage.hamzalabs.dev/auth/callback"
        );
        assert!(
            LoginContext::registered(AuthEnvironment::Stage, tenant, HomeRegion::Ae, 3).is_none()
        );
        assert_eq!(LoginError::StepUp.as_str(), "step_up");
        assert_eq!(format!("{}", LoginError::Unavailable), "unavailable");
    }
}

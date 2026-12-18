//! Exact regional host and `Origin` guards, auth response security headers, host-only
//! `__Host-` cookies, and the WebSocket `Origin` + single-use first-frame ticket gate.
//!
//! The expected host and origin always come from configuration. `Forwarded`,
//! `X-Forwarded-Host` and similar headers are never consulted.

use super::{Method, RequestHead, ResponseHead};
use crate::auth::store::WebSessionRecord;
use crate::auth::AuthRuntime;
use maktab_crypto::{base64url_decode, KeyPurpose, SecretBytes, SecretString};
use maktab_protocol::auth::{AuthEnvironment, OrgIdentityMode};
use maktab_protocol::HomeRegion;

pub const LOGIN_COOKIE: &str = "__Host-maktab_login";
pub const SESSION_COOKIE: &str = "__Host-maktab_session";
pub const CACHE_CONTROL_NO_STORE: &str = "private, no-store";
pub const REFERRER_POLICY: &str = "no-referrer";
pub const AUTH_CONTENT_SECURITY_POLICY: &str =
    "default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'";
/// Headers on every auth response, including errors and redirects.
pub const AUTH_SECURITY_HEADERS: [(&str, &str); 3] = [
    ("cache-control", CACHE_CONTROL_NO_STORE),
    ("referrer-policy", REFERRER_POLICY),
    ("content-security-policy", AUTH_CONTENT_SECURITY_POLICY),
];
/// WebSocket tickets are single use and expire quickly.
pub const SOCKET_TICKET_TTL_SECS: u64 = 30;
/// Random handles (state, browser binding, session, tickets) are 32 bytes.
pub const HANDLE_BYTES: usize = 32;
const MAX_COOKIE_VALUE_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OriginError {
    MissingOrigin,
    NullOrigin,
    ForeignOrigin,
    WrongHost,
    WrongMethod,
    DuplicateHeader,
    CrossSiteFetch,
    MalformedCookie,
    DuplicateCookie,
    UrlTicket,
    InvalidTicket,
    Unavailable,
}

/// One regional deployment: environment, region, exact host and exact origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegionalSite {
    environment: AuthEnvironment,
    region: HomeRegion,
    host: &'static str,
    origin: &'static str,
}

impl RegionalSite {
    /// `None` for regions without a registered `maktab-web` client (for example `ae`).
    pub fn new(environment: AuthEnvironment, region: HomeRegion) -> Option<Self> {
        Some(Self {
            environment,
            region,
            host: environment.regional_host(region)?,
            origin: environment.regional_origin(region)?,
        })
    }

    pub fn environment(&self) -> AuthEnvironment {
        self.environment
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    pub fn host(&self) -> &'static str {
        self.host
    }

    pub fn origin(&self) -> &'static str {
        self.origin
    }

    /// Exact `Host` match. Forwarding headers are ignored.
    pub fn verify_host(&self, head: &RequestHead) -> Result<(), OriginError> {
        let host = head
            .single_header("host")
            .map_err(|_| OriginError::DuplicateHeader)?
            .ok_or(OriginError::WrongHost)?;
        if host == self.host {
            Ok(())
        } else {
            Err(OriginError::WrongHost)
        }
    }

    /// Exact `Origin: https://<regional-host>`. Missing, `null`, sibling and wildcard
    /// origins fail, as does a browser-reported cross-site fetch.
    pub fn verify_origin(&self, head: &RequestHead) -> Result<(), OriginError> {
        let origin = head
            .single_header("origin")
            .map_err(|_| OriginError::DuplicateHeader)?
            .ok_or(OriginError::MissingOrigin)?;
        if origin == "null" {
            return Err(OriginError::NullOrigin);
        }
        if origin != self.origin {
            return Err(OriginError::ForeignOrigin);
        }
        if head
            .single_header("sec-fetch-site")
            .map_err(|_| OriginError::DuplicateHeader)?
            .is_some_and(|site| site != "same-origin")
        {
            return Err(OriginError::CrossSiteFetch);
        }
        Ok(())
    }

    /// State-changing request: POST, exact host and exact origin.
    pub fn verify_mutation(&self, head: &RequestHead) -> Result<(), OriginError> {
        if head.method != Method::Post {
            return Err(OriginError::WrongMethod);
        }
        self.verify_host(head)?;
        self.verify_origin(head)
    }
}

/// Replace any caching, referrer or CSP header with the auth policy.
pub fn with_auth_security_headers(mut response: ResponseHead) -> ResponseHead {
    response.headers.retain(|(name, _)| {
        !AUTH_SECURITY_HEADERS
            .iter()
            .any(|(policy, _)| name.eq_ignore_ascii_case(policy))
    });
    for (name, value) in AUTH_SECURITY_HEADERS {
        response = response.with_header(name, value);
    }
    response
}

fn is_cookie_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_COOKIE_VALUE_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// `name=value; Secure; HttpOnly; Path=/; SameSite=Lax` with no `Domain`.
pub fn host_cookie(name: &str, value: &str) -> Result<String, OriginError> {
    if !name.starts_with("__Host-") || !is_cookie_value(value) {
        return Err(OriginError::MalformedCookie);
    }
    Ok(format!(
        "{name}={value}; Secure; HttpOnly; Path=/; SameSite=Lax"
    ))
}

/// Clear a host-only cookie immediately.
pub fn expired_host_cookie(name: &str) -> String {
    format!("{name}=; Secure; HttpOnly; Path=/; SameSite=Lax; Max-Age=0")
}

/// Validate an outgoing `Set-Cookie`: `__Host-` prefix, `Secure`, `HttpOnly`, `Path=/`,
/// `SameSite=Lax`, optional `Max-Age`, and never `Domain`.
pub fn validate_set_cookie(header: &str) -> Result<(), OriginError> {
    let mut parts = header.split(';').map(str::trim);
    let (name, _) = parts
        .next()
        .and_then(|pair| pair.split_once('='))
        .ok_or(OriginError::MalformedCookie)?;
    if !name.starts_with("__Host-") {
        return Err(OriginError::MalformedCookie);
    }
    let mut secure = false;
    let mut http_only = false;
    let mut root_path = false;
    let mut lax = false;
    for attribute in parts {
        let (key, value) = attribute.split_once('=').unwrap_or((attribute, ""));
        match key.to_ascii_lowercase().as_str() {
            "secure" if value.is_empty() => secure = true,
            "httponly" if value.is_empty() => http_only = true,
            "path" if value == "/" => root_path = true,
            "samesite" if value.eq_ignore_ascii_case("lax") => lax = true,
            "max-age" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {}
            _ => return Err(OriginError::MalformedCookie),
        }
    }
    if secure && http_only && root_path && lax {
        Ok(())
    } else {
        Err(OriginError::MalformedCookie)
    }
}

/// Read one cookie. A repeated name (cookie tossing from a sibling host) fails closed.
pub fn read_cookie<'a>(head: &'a RequestHead, name: &str) -> Result<Option<&'a str>, OriginError> {
    let mut found = None;
    for header in head.header_values("cookie") {
        for pair in header.split(';') {
            let Some((key, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if key.trim() == name {
                if found.is_some() {
                    return Err(OriginError::DuplicateCookie);
                }
                found = Some(value.trim());
            }
        }
    }
    match found {
        Some(value) if !is_cookie_value(value) => Err(OriginError::MalformedCookie),
        other => Ok(other),
    }
}

/// Decode a base64url 32-byte handle (cookie, state or ticket).
pub fn decode_handle(value: &str) -> Option<SecretBytes> {
    let bytes = base64url_decode(value).ok()?;
    if bytes.len() == HANDLE_BYTES {
        Some(SecretBytes::new(bytes))
    } else {
        None
    }
}

/// WebSocket admission: exact Origin on the upgrade, no URL tickets, and a short-lived
/// single-use session-bound ticket as the first frame.
pub struct SocketGate {
    site: RegionalSite,
    runtime: AuthRuntime,
}

impl SocketGate {
    pub fn new(site: RegionalSite, runtime: AuthRuntime) -> Self {
        Self { site, runtime }
    }

    /// Issue a ticket for a session that already passed Origin and CSRF checks.
    pub fn issue_ticket(&self, session: &WebSessionRecord) -> Result<SecretString, OriginError> {
        let ticket = SecretBytes::random(self.runtime.rng.as_ref(), HANDLE_BYTES)
            .map_err(|_| OriginError::Unavailable)?;
        let ticket_mac = self
            .runtime
            .keys
            .mac(KeyPurpose::SocketTicket, &[ticket.expose()]);
        let expires_at = self.runtime.clock.now().plus(SOCKET_TICKET_TTL_SECS);
        self.runtime
            .store
            .insert_socket_ticket(ticket_mac, session.handle_mac, expires_at)
            .map_err(|_| OriginError::Unavailable)?;
        Ok(ticket.to_base64url())
    }

    /// Upgrade request: GET, exact host and origin, and no query string at all.
    pub fn verify_upgrade(&self, head: &RequestHead) -> Result<(), OriginError> {
        if head.method != Method::Get {
            return Err(OriginError::WrongMethod);
        }
        if head.query().is_some() {
            return Err(OriginError::UrlTicket);
        }
        self.site.verify_host(head)?;
        self.site.verify_origin(head)
    }

    /// Consume the first frame's ticket exactly once and return the live session.
    pub fn accept_first_frame(&self, frame: &str) -> Result<WebSessionRecord, OriginError> {
        let ticket = decode_handle(frame).ok_or(OriginError::InvalidTicket)?;
        let ticket_mac = self
            .runtime
            .keys
            .mac(KeyPurpose::SocketTicket, &[ticket.expose()]);
        let now = self.runtime.clock.now();
        let handle_mac = self
            .runtime
            .store
            .consume_socket_ticket(&ticket_mac, now)
            .map_err(|_| OriginError::Unavailable)?
            .ok_or(OriginError::InvalidTicket)?;
        let session = self
            .runtime
            .store
            .find_session(&handle_mac)
            .map_err(|_| OriginError::Unavailable)?
            .filter(|session| session.is_active(now))
            .ok_or(OriginError::InvalidTicket)?;
        let binding_ok = session.issuer.as_str() == self.site.environment().issuer_url()
            && self
                .runtime
                .store
                .binding_for_tenant(session.tenant_id)
                .map_err(|_| OriginError::Unavailable)?
                .is_some_and(|binding| {
                    binding.enabled
                        && binding.binding_ver == session.binding_ver
                        && binding.region == self.site.region()
                        && binding.environment == self.site.environment()
                        && binding.mode == OrgIdentityMode::DefaultHamzaSso
                });
        let member_ok = if binding_ok {
            self.runtime
                .store
                .membership(session.tenant_id, session.actor_id)
                .map_err(|_| OriginError::Unavailable)?
                .is_some_and(|membership| membership.is_active())
        } else {
            false
        };
        if !binding_ok || !member_ok {
            let _ = self.runtime.store.revoke_session(&handle_mac, now);
            self.runtime
                .streams
                .close_session_streams(session.session_id);
            return Err(OriginError::InvalidTicket);
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> RegionalSite {
        RegionalSite::new(AuthEnvironment::Production, HomeRegion::MeKsa).unwrap()
    }

    fn post(origin: Option<&str>) -> RequestHead {
        let head = RequestHead::new(Method::Post, "/auth/logout")
            .with_header("host", "me.maktab.hamzalabs.dev");
        match origin {
            Some(origin) => head.with_header("origin", origin),
            None => head,
        }
    }

    #[test]
    fn origin_must_be_the_exact_regional_origin() {
        let site = site();
        assert_eq!(site.origin(), "https://me.maktab.hamzalabs.dev");
        assert_eq!(
            site.verify_mutation(&post(Some("https://me.maktab.hamzalabs.dev"))),
            Ok(())
        );
        for (origin, expected) in [
            (None, OriginError::MissingOrigin),
            (Some("null"), OriginError::NullOrigin),
            (
                Some("https://eu.maktab.hamzalabs.dev"),
                OriginError::ForeignOrigin,
            ),
            (
                Some("https://maktab.hamzalabs.dev"),
                OriginError::ForeignOrigin,
            ),
            (
                Some("https://evil.me.maktab.hamzalabs.dev"),
                OriginError::ForeignOrigin,
            ),
            (
                Some("http://me.maktab.hamzalabs.dev"),
                OriginError::ForeignOrigin,
            ),
            (
                Some("https://me.maktab.hamzalabs.dev:443"),
                OriginError::ForeignOrigin,
            ),
            (Some("*"), OriginError::ForeignOrigin),
        ] {
            assert_eq!(
                site.verify_mutation(&post(origin)),
                Err(expected),
                "{origin:?}"
            );
        }
        let duplicate = post(Some("https://me.maktab.hamzalabs.dev"))
            .with_header("origin", "https://me.maktab.hamzalabs.dev");
        assert_eq!(
            site.verify_mutation(&duplicate),
            Err(OriginError::DuplicateHeader)
        );
        let cross_site = post(Some("https://me.maktab.hamzalabs.dev"))
            .with_header("sec-fetch-site", "cross-site");
        assert_eq!(
            site.verify_mutation(&cross_site),
            Err(OriginError::CrossSiteFetch)
        );
        let get = RequestHead::new(Method::Get, "/auth/logout")
            .with_header("host", "me.maktab.hamzalabs.dev")
            .with_header("origin", "https://me.maktab.hamzalabs.dev");
        assert_eq!(site.verify_mutation(&get), Err(OriginError::WrongMethod));
    }

    #[test]
    fn forwarded_headers_never_override_the_configured_host() {
        let site = site();
        let spoofed = RequestHead::new(Method::Post, "/auth/start")
            .with_header("host", "evil.example")
            .with_header("x-forwarded-host", "me.maktab.hamzalabs.dev")
            .with_header("forwarded", "host=me.maktab.hamzalabs.dev")
            .with_header("origin", "https://me.maktab.hamzalabs.dev");
        assert_eq!(site.verify_mutation(&spoofed), Err(OriginError::WrongHost));
        assert!(RegionalSite::new(AuthEnvironment::Production, HomeRegion::Ae).is_none());
    }

    #[test]
    fn host_cookies_are_host_only_and_strict() {
        let cookie = host_cookie(SESSION_COOKIE, "abc_DEF-123").unwrap();
        assert_eq!(
            cookie,
            "__Host-maktab_session=abc_DEF-123; Secure; HttpOnly; Path=/; SameSite=Lax"
        );
        assert_eq!(validate_set_cookie(&cookie), Ok(()));
        let expired = expired_host_cookie(LOGIN_COOKIE);
        assert!(expired.ends_with("Max-Age=0"));
        assert_eq!(validate_set_cookie(&expired), Ok(()));
        for bad in [
            "__Host-maktab_session=x; Secure; HttpOnly; Path=/; SameSite=Lax; Domain=hamzalabs.dev",
            "__Host-maktab_session=x; Secure; HttpOnly; Path=/; SameSite=None",
            "__Host-maktab_session=x; HttpOnly; Path=/; SameSite=Lax",
            "__Host-maktab_session=x; Secure; Path=/; SameSite=Lax",
            "__Host-maktab_session=x; Secure; HttpOnly; Path=/auth; SameSite=Lax",
            "maktab_session=x; Secure; HttpOnly; Path=/; SameSite=Lax",
        ] {
            assert!(validate_set_cookie(bad).is_err(), "{bad}");
        }
        assert!(host_cookie("maktab_session", "x").is_err());
        assert!(host_cookie(SESSION_COOKIE, "a;b").is_err());
        assert!(host_cookie(SESSION_COOKIE, "").is_err());
    }

    #[test]
    fn cookie_reader_rejects_tossed_duplicates() {
        let head = RequestHead::new(Method::Get, "/")
            .with_header("cookie", "a=1; __Host-maktab_session=abc; b=2");
        assert_eq!(read_cookie(&head, SESSION_COOKIE), Ok(Some("abc")));
        assert_eq!(read_cookie(&head, LOGIN_COOKIE), Ok(None));
        let tossed = head
            .clone()
            .with_header("cookie", "__Host-maktab_session=attacker");
        assert_eq!(
            read_cookie(&tossed, SESSION_COOKIE),
            Err(OriginError::DuplicateCookie)
        );
        let malformed =
            RequestHead::new(Method::Get, "/").with_header("cookie", "__Host-maktab_session=a\"b");
        assert_eq!(
            read_cookie(&malformed, SESSION_COOKIE),
            Err(OriginError::MalformedCookie)
        );
    }

    #[test]
    fn security_headers_replace_weaker_values() {
        let response = with_auth_security_headers(
            ResponseHead::new(303)
                .with_header("Cache-Control", "public, max-age=600")
                .with_header("location", "/"),
        );
        assert_eq!(response.get("cache-control"), Some("private, no-store"));
        assert_eq!(response.get_all("cache-control").count(), 1);
        assert_eq!(response.get("referrer-policy"), Some("no-referrer"));
        assert_eq!(
            response.get("content-security-policy"),
            Some("default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'")
        );
        assert_eq!(response.get("location"), Some("/"));
    }
}

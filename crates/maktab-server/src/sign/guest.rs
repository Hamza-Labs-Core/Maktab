//! Browser interstitial for GET/HEAD /sign/{locator}. No aggregate or
//! invitation store is passed to this handler. Only a user submit redeems.
use crate::http::ResponseHead;
use uuid::Uuid;
pub fn landing(head_only: bool, csrf: Uuid, nonce: Uuid) -> (ResponseHead, String) {
    let policy=format!("default-src 'none'; script-src 'nonce-{nonce}'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
    let headers = ResponseHead::new(200)
        .with_header("Content-Type", "text/html; charset=utf-8")
        .with_header("Cache-Control", "private, no-store")
        .with_header("Referrer-Policy", "no-referrer")
        .with_header("Content-Security-Policy", policy);
    let body = if head_only {
        String::new()
    } else {
        include_str!("landing.html")
            .replace("NONCE", &nonce.to_string())
            .replace("CSRF", &csrf.simple().to_string())
    };
    (headers, body)
}

use crate::http::{origin::RegionalSite, Method, RequestHead};
use maktab_crypto::secret::{base64url_decode, SecretBytes};
use maktab_protocol::sign::fields::Field;
use maktab_sign_service::{
    guest::{Grant, GuestHost, Post, Session},
    Context, Envelope, Error,
};

/// Created after resolving the locator and enforcing the recipient challenge.
/// All state changes run under the caller's regional transaction lock.
pub struct Request<'a> {
    pub site: RegionalSite,
    pub head: &'a RequestHead,
    pub actor: Context,
    pub csrf: &'a SecretBytes,
    pub now: u64,
}
impl Request<'_> {
    pub(super) fn guard(&self, method: Method, path: &str, csrf: &str) -> Result<Context, Error> {
        if self.head.method != method
            || self.head.target != path
            || self.actor.scope.region != self.site.region()
            || self.site.verify_host(self.head).is_err()
            || self.site.verify_origin(self.head).is_err()
            || self.csrf.len() < 32
            || !maktab_crypto::secret::constant_time_eq(self.csrf.expose(), csrf.as_bytes())
        {
            return Err(Error::Forbidden);
        }
        let key = self
            .head
            .single_header("idempotency-key")
            .ok()
            .flatten()
            .and_then(|h| Uuid::parse_str(h).ok())
            .filter(|k| !k.is_nil())
            .ok_or(Error::Invalid)?;
        Ok(Context { key, ..self.actor })
    }
    pub fn put_fields(
        &self,
        e: &mut Envelope,
        pages: &[Uuid],
        plan: Vec<Field>,
        advanced: bool,
    ) -> Result<u64, Error> {
        let path = format!("/v1/sign/envelopes/{}/fields", e.scope().envelope);
        let mut c = self.guard(
            Method::Put,
            &path,
            self.head
                .single_header("x-csrf-token")
                .ok()
                .flatten()
                .ok_or(Error::Forbidden)?,
        )?;
        c.expected = self
            .head
            .single_header("if-match")
            .ok()
            .flatten()
            .and_then(|s| s.strip_prefix('"')?.strip_suffix('"')?.parse().ok())
            .ok_or(Error::Stale)?;
        e.replace_fields(c, pages, plan, advanced)
    }
    /// The adapter supplies the verified MFA result. Only the reviewed
    /// consent and deliberate decision are accepted from the guest.
    pub fn submit(
        &self,
        e: &mut Envelope,
        host: &GuestHost<'_>,
        session: &Session,
        mut command: maktab_sign_service::guest::Submission,
    ) -> Result<maktab_sign_service::Receipt, Error> {
        let csrf = self
            .head
            .single_header("x-csrf-token")
            .ok()
            .flatten()
            .ok_or(Error::Forbidden)?;
        let action = match &command.decision {
            maktab_sign_service::guest::Decision::Consent(_) => "authorize",
            maktab_sign_service::guest::Decision::Decline => "decline",
        };
        let path = format!("/v1/sign/envelopes/{}/actions/{action}", e.scope().envelope);
        command.key = self.guard(Method::Post, &path, csrf)?.key;
        if e.scope() != self.actor.scope || host.origin != self.site.origin() {
            return Err(Error::Forbidden);
        }
        session.submit(
            host,
            e,
            Post {
                origin: self.site.origin(),
                csrf: csrf.as_bytes(),
                expected_csrf: self.csrf,
            },
            command,
            self.now,
        )
    }
    pub fn redeem(
        &self,
        e: &mut Envelope,
        host: &GuestHost<'_>,
        grant: &Grant,
        body: &[u8],
    ) -> Result<(ResponseHead, Session), Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            grant: String,
            csrf: String,
            locator: String,
            locale: String,
        }
        if body.len() > 4096 {
            return Err(Error::Invalid);
        }
        let data: Body = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
        if data.locator.is_empty()
            || !matches!(data.locale.as_str(), "en" | "ar")
            || host.origin != self.site.origin()
        {
            return Err(Error::Forbidden);
        }
        let c = self.guard(Method::Post, "/v1/sign/sessions/redeem", &data.csrf)?;
        let token = SecretBytes::new(base64url_decode(&data.grant).map_err(|_| Error::Forbidden)?);
        let session = host.redeem(
            e,
            c,
            Post {
                origin: self.site.origin(),
                csrf: data.csrf.as_bytes(),
                expected_csrf: self.csrf,
            },
            grant,
            token,
            self.now,
        )?;
        Ok((
            ResponseHead::new(204)
                .with_header("Cache-Control", "private, no-store")
                .with_header("Set-Cookie", session.cookie().expose()),
            session,
        ))
    }
}

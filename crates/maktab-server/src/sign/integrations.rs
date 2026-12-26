//! Library handlers. Resolve regional adapters from trusted configuration,
//! authorize Context, and lock the scoped aggregate before entering.
use super::guest::Request;
use crate::http::{origin::RegionalSite, Method, RequestHead, ResponseHead};
use maktab_crypto::{secret::SecretBytes, SecureRandom};
use maktab_protocol::sign::integration::*;
use maktab_sign_service::{integrations::*, Context, Envelope, Error};
use uuid::Uuid;

/// Native scheme must authenticate the original headers and bytes before
/// projecting a minimal result. Pull authenticated status when required.
pub trait NativeCallback {
    fn verify(&self, head: &RequestHead, raw: &[u8], now: u64) -> Result<Callback, Error>;
}
/// Adapter for regional brokers signing the exact JSON body with Ed25519.
/// The pinned key is unique to this adapter and account. The signed body
/// includes event time, merchant, operation and the complete frozen intent.
pub struct SignedBroker {
    pub public_key: [u8; 32],
}
impl NativeCallback for SignedBroker {
    fn verify(&self, head: &RequestHead, raw: &[u8], _: u64) -> Result<Callback, Error> {
        let signature = head
            .single_header("x-broker-signature")
            .ok()
            .flatten()
            .filter(|s| s.len() == 86)
            .and_then(|s| maktab_crypto::secret::base64url_decode(s).ok())
            .ok_or(Error::Verification)?;
        if !maktab_crypto::audit::verify_checkpoint(&self.public_key, raw, &signature) {
            return Err(Error::Verification);
        }
        serde_json::from_slice(raw).map_err(|_| Error::Invalid)
    }
}
pub fn callback(
    site: RegionalSite,
    head: &RequestHead,
    raw: &[u8],
    now: u64,
    e: &mut Envelope,
    r: Route,
    native: &dyn NativeCallback,
) -> Result<bool, Error> {
    if head.method != Method::Post
        || site.verify_host(head).is_err()
        || site.region() != e.scope().region
        || head.target != format!("/v1/sign/callbacks/{}", r.adapter)
        || raw.len() > 65536
        || r.scope != e.scope()
        || (!r.domestic
            && matches!(
                site.region(),
                maktab_protocol::HomeRegion::Ae | maktab_protocol::HomeRegion::MeKsa
            ))
    {
        return Err(Error::Forbidden);
    }
    let cb = native.verify(head, raw, now)?;
    let t = cb.intent;
    let purpose = match t.command {
        Command::Remind { channel, .. } => Purpose::Delivery(channel),
        Command::Challenge { .. } => Purpose::Idv,
        Command::Checkout { .. } => Purpose::Payment,
        _ => return Err(Error::Invalid),
    };
    if r.adapter != t.adapter || r.merchant != t.merchant || r.purpose != purpose {
        return Err(Error::Verification);
    }
    e.receive(cb, now)
}
/// Dedicated regional Ed25519 signing operation (external custody).
pub trait ManifestSigner {
    fn sign(&self, message: &[u8]) -> Result<[u8; 64], Error>;
}
pub enum Provider<'a> {
    Idv(&'a dyn GovIdv),
    Payment(&'a dyn Checkout),
}
impl Request<'_> {
    fn integration_context(&self, e: &Envelope, cmd: Command) -> Result<Context, Error> {
        let root = format!("/v1/sign/envelopes/{}", e.scope().envelope);
        let path = match cmd {
            Command::Remind { .. } => format!("{root}/actions/remind"),
            Command::Challenge { .. } => "/v1/sign/challenges".to_owned(),
            Command::Checkout { .. } => format!("{root}/checkout"),
            Command::Attest { .. } => format!("{root}/attestations"),
        };
        let header = |name| {
            self.head
                .single_header(name)
                .ok()
                .flatten()
                .ok_or(Error::Forbidden)
        };
        let mut c = self.guard(Method::Post, &path, header("x-csrf-token")?)?;
        c.expected = header("if-match")?
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .and_then(|v| v.parse().ok())
            .ok_or(Error::Stale)?;
        Ok(c)
    }
    pub fn remind(
        &self,
        e: &mut Envelope,
        cmd: Command,
        r: Route,
        host: &ReminderHost<'_>,
    ) -> Result<Uuid, Error> {
        let c = self.integration_context(e, cmd)?;
        Ok(e.remind(c, cmd, r, self.now, host)?.id)
    }
    pub fn hosted(
        &self,
        e: &mut Envelope,
        cmd: Command,
        r: Route,
        rng: &dyn SecureRandom,
        provider: Provider<'_>,
    ) -> Result<SecretBytes, Error> {
        let c = self.integration_context(e, cmd)?;
        match (cmd, provider) {
            (Command::Checkout { .. }, Provider::Payment(p)) => {
                p.create(e.begin(c, cmd, r, self.now, rng)?)
            }
            (Command::Challenge { .. }, Provider::Idv(p)) => {
                p.start(e.begin(c, cmd, r, self.now, rng)?)
            }
            _ => Err(Error::Invalid),
        }
    }
    pub fn attest(&self, e: &mut Envelope, cmd: Command, proof: Ceremony) -> Result<(), Error> {
        let c = self.integration_context(e, cmd)?;
        e.attest(c, cmd, proof, self.now)
    }
    pub fn manifest(
        &self,
        e: &Envelope,
        purpose: Artifact,
        policy: u64,
        signer: &dyn ManifestSigner,
    ) -> Result<(ResponseHead, SignedManifest), Error> {
        if self.head.method != Method::Get
            || self.head.target != format!("/v1/sign/envelopes/{}/manifest", e.scope().envelope)
            || self.site.region() != e.scope().region
            || self.site.verify_host(self.head).is_err()
            || purpose == Artifact::Review
            || policy == 0
        {
            return Err(Error::Forbidden);
        }
        let (agreement, certificate) = e.download(self.actor).ok_or(Error::Forbidden)?;
        let claims = Claims {
            binding: Binding {
                scope: e.scope(),
                account: self.actor.actor,
                version: e.version(),
                policy,
                purpose,
            },
            issued: self.now,
            exp: self.now.checked_add(300).ok_or(Error::Invalid)?,
            agreement,
            certificate,
        };
        let signature = signer.sign(&claims.message())?.to_vec();
        Ok((
            ResponseHead::new(200)
                .with_header("Cache-Control", "private, no-store")
                .with_header("Content-Type", "application/json"),
            SignedManifest { claims, signature },
        ))
    }
}

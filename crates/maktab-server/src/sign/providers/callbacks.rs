//! Isolated ingress. Resolve the operation by pinned deployment and transaction
//! before calling finish. The adapter authenticates the exact bytes or performs
//! an authenticated backchannel lookup. Never deserialize a workspace claim.
use super::*;

pub const PENDING: (&str, &str) = ("Pending confirmation", "في انتظار التأكيد");

pub trait NationalIdentity {
    fn deployment(&self) -> Uuid;
    fn begin(&self, request: &Challenge) -> Result<()>;
    fn authenticate(&self, raw: &[u8]) -> Result<Assertion>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Challenge {
    pub issuer: Uuid,
    pub audience: Uuid,
    pub callback: Uuid,
    pub transaction: Uuid,
    pub nonce: Uuid,
    pub actor: Uuid,
    pub binding: Hash,
    pub required: Authentication,
    pub issued: u64,
    pub expires: u64,
}
pub struct Assertion {
    pub challenge: Challenge,
    pub actual: Authentication,
    pub event: Uuid,
    pub authenticated_at: u64,
    pub until: u64,
}
pub struct Identity {
    pub(super) binding: Hash,
    pub(super) event: Uuid,
    pub(super) until: u64,
}

impl Operation {
    pub fn begin(&self, live: &Live<'_>, adapter: &dyn NationalIdentity) -> Result<Challenge> {
        self.current(live)?;
        if adapter.deployment() != self.deployment {
            return Err(Error::Denied);
        }
        let p = &live.route.policy;
        let challenge = Challenge {
            issuer: p.issuer,
            audience: p.audience,
            callback: p.callback,
            transaction: self.intent.lease.operation,
            nonce: self.intent.nonce,
            actor: self.intent.actor,
            binding: self.intent.binding()?,
            required: p.authentication,
            issued: live.now,
            expires: self.intent.expires,
        };
        adapter.begin(&challenge)?;
        Ok(challenge)
    }
    pub fn finish(
        &self,
        live: &Live<'_>,
        challenge: &Challenge,
        adapter: &dyn NationalIdentity,
        raw: &[u8],
    ) -> Result<Identity> {
        live.route.trace("eid.finish", || {
            self.current(live)?;
            let p = &live.route.policy;
            if adapter.deployment() != self.deployment
                || raw.is_empty()
                || raw.len() > 65536
                || challenge.binding != self.intent.binding()?
                || challenge.transaction != self.intent.lease.operation
                || challenge.actor != self.intent.actor
                || challenge.nonce != self.intent.nonce
                || challenge.issuer != p.issuer
                || challenge.audience != p.audience
                || challenge.callback != p.callback
                || challenge.required != p.authentication
                || challenge.expires != self.intent.expires
            {
                return Err(Error::Denied);
            }
            validate(challenge, adapter.authenticate(raw)?, live.now)
        })
    }
}

pub(super) fn validate(expected: &Challenge, a: Assertion, now: u64) -> Result<Identity> {
    if a.challenge != *expected
        || a.event.is_nil()
        || a.authenticated_at < expected.issued
        || a.authenticated_at > now
        || a.until <= now
        || now >= expected.expires
        || !(expected.required == a.actual
            || (expected.required == Authentication::Sop2 && a.actual == Authentication::Sop3))
    {
        return Err(Error::InvalidEvidence);
    }
    Ok(Identity {
        binding: expected.binding,
        event: a.event,
        until: a.until.min(expected.expires),
    })
}

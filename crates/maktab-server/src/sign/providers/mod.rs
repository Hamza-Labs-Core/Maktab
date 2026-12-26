//! S08-05. Host-injected regional adapters only. No default provider or network client.
//! Resolve an approval from authenticated workspace configuration before any egress.
//! Hold the envelope lock for transitions and persist the dispatch reservation before I/O.
use super::{
    envelopes::{Consent, Context, Envelope, Hash, HomeRegion, Lease, Proof, Scope, Verifier},
    IssuanceGate,
};
use maktab_crypto::{
    sha256,
    sign::{sha256_slices, verify_p256_prehash_der, verify_p256_sha256_der},
    SecretBytes,
};
use maktab_sign_pki::{
    Certificate, CmsCodec, CryptoCheckOutcome, DetachedCms, PadesCodec, PadesProfile, RemoteProof,
    ToSign, VerificationStatus, VerifiedToken,
};
use serde::Serialize;
use uuid::Uuid;

mod registry;
pub use registry::*;
#[cfg(not(target_arch = "wasm32"))]
mod storage;
#[cfg(not(target_arch = "wasm32"))]
pub use storage::PgInbox;
mod callbacks;
pub use callbacks::*;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Denied,
    Suspended,
    Stale,
    InvalidEvidence,
    Replay,
    Pending,
}
type Result<T> = std::result::Result<T, Error>;

fn digest(value: &impl Serialize) -> Result<Hash> {
    serde_json::to_vec(value)
        .map(|bytes| sha256(&bytes))
        .map_err(|_| Error::Denied)
}

/// Returned by the regional credential resolver after path, usage, protected
/// owner mapping and service-list checks. These are never client assertions.
pub struct Credential {
    pub leaf: Certificate,
    pub owner: Uuid,
    pub subject: Subject,
    pub deployment: Uuid,
    pub listing: Hash,
    pub valid_until: u64,
    pub qualified_certificate: bool,
    pub qscd: bool,
    pub advanced: bool,
}

/// Only the contracted adapter receives activation data. Implementations must
/// use native prehash signing, and map ambiguous network results to Pending.
pub trait RemoteSigner {
    fn deployment(&self) -> Uuid;
    fn credential(&self, actor: Uuid) -> Result<Credential>;
    fn authorize(&self, intent: &Intent, approval: SecretBytes) -> Result<Grant>;
    fn sign_hash(&self, operation: Uuid, grant: SecretBytes, prehash: &Hash)
        -> Result<RemoteProof>;
    fn reconcile(&self, operation: Uuid) -> Result<RemoteProof>;
}
pub struct Grant {
    pub binding: Hash,
    pub expires: u64,
    pub activation: SecretBytes,
}

#[derive(Serialize)]
pub struct Intent {
    pub scope: Scope,
    pub lease: Lease,
    pub actor: Uuid,
    pub consent: Consent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commitment: Option<Hash>,
    pub policy: Hash,
    pub subject: Subject,
    pub credential: Hash,
    pub range: Hash,
    pub attributes: Hash,
    pub nonce: Uuid,
    pub issued: u64,
    pub expires: u64,
}
impl Intent {
    pub fn binding(&self) -> Result<Hash> {
        digest(&("maktab.sign.intent.v1", self))
    }
}

/// The host supplies immutable slices from the server-prepared revision.
pub struct Prepared<'a> {
    pub lease: Lease,
    pub before: &'a [u8],
    pub after: &'a [u8],
    pub nonce: Uuid,
}
pub struct Live<'a> {
    pub envelope: &'a Envelope,
    pub context: Context,
    pub now: u64,
    pub gate: &'a IssuanceGate,
    pub route: &'a Route,
}

pub struct Operation {
    intent: Intent,
    request: ToSign,
    deployment: Uuid,
}
impl Live<'_> {
    fn check(&self, lease: Lease) -> Result<(Consent, Option<Hash>)> {
        if self.gate.is_suspended() {
            return Err(Error::Suspended);
        }
        self.route.check(self.context.scope, self.now)?;
        self.envelope
            .signing_authorization(self.context, lease, self.now)
            .map_err(|_| Error::Stale)
    }

    pub fn prepare(&self, pdf: Prepared<'_>, adapter: &dyn RemoteSigner) -> Result<Operation> {
        let (consent, commitment) = self.check(pdf.lease)?;
        let p = &self.route.policy;
        if adapter.deployment() != p.deployment
            || pdf.nonce.is_nil()
            || pdf.before.is_empty()
            || pdf.after.is_empty()
        {
            return Err(Error::Denied);
        }
        use maktab_sign_pki::path::key_usage::{DIGITAL_SIGNATURE, NON_REPUDIATION};
        let credential = adapter.credential(self.context.actor)?;
        if credential.deployment != p.deployment
            || credential.subject != p.subject
            || credential.owner
                != match p.subject {
                    Subject::Individual => self.context.actor,
                    Subject::Organization => self.context.scope.workspace,
                }
            || credential.listing != p.listing
            || credential.valid_until <= self.now
            || !credential.leaf.valid_at(self.now)
            || credential.leaf.is_ca()
            || credential.leaf.has_unknown_critical_extension()
            || !credential
                .leaf
                .key_usage()
                .is_some_and(|usage| usage & (DIGITAL_SIGNATURE | NON_REPUDIATION) != 0)
            || (p.qualified && !(credential.qualified_certificate && credential.qscd))
            || (p.service == Service::UaePass && !credential.advanced)
        {
            return Err(Error::InvalidEvidence);
        }
        let range = sha256_slices(&[pdf.before, pdf.after]);
        let request = CmsCodec::default()
            .attributes(range, &credential.leaf)
            .map_err(|_| Error::InvalidEvidence)?;
        let intent = Intent {
            scope: self.context.scope,
            lease: pdf.lease,
            actor: self.context.actor,
            consent,
            commitment,
            policy: self.route.pin,
            subject: p.subject,
            credential: credential.leaf.digest().0,
            range: range.0,
            attributes: request.prehash().0,
            nonce: pdf.nonce,
            issued: self.now,
            expires: pdf
                .lease
                .until
                .min(p.until)
                .min(credential.valid_until)
                .min(self.now.saturating_add(180)),
        };
        Ok(Operation {
            intent,
            request,
            deployment: p.deployment,
        })
    }
}

/// Atomically insert the authenticated event and reserve the operation in
/// regional storage. A uniqueness conflict must never dispatch a second call.
pub trait Inbox {
    fn reserve(&mut self, route: &Route, intent: &Intent, event: Uuid) -> Result<()>;
}
pub struct Dispatched(Operation);
impl Operation {
    pub fn intent(&self) -> &Intent {
        &self.intent
    }
    fn current(&self, live: &Live<'_>) -> Result<()> {
        let i = &self.intent;
        if i.policy != live.route.pin
            || i.actor != live.context.actor
            || i.scope != live.context.scope
            || i.issued > live.now
            || i.expires <= live.now
            || !self.request.leaf().valid_at(live.now)
            || (i.consent, i.commitment) != live.check(i.lease)?
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Persist the reservation before crossing the signHash boundary. On loss
    /// of response only the reconciliation path remains available.
    pub fn dispatch(
        self,
        live: &Live<'_>,
        identity: Identity,
        approval: SecretBytes,
        adapter: &dyn RemoteSigner,
        inbox: &mut dyn Inbox,
    ) -> Result<(Dispatched, Result<RemoteProof>)> {
        live.route.trace("custody.authorize", || {
            self.current(live)?;
            if adapter.deployment() != self.deployment
                || identity.binding != self.intent.binding()?
                || identity.until <= live.now
                || approval.is_empty()
            {
                return Err(Error::Denied);
            }
            inbox.reserve(live.route, &self.intent, identity.event)?;
            let grant = adapter.authorize(&self.intent, approval)?;
            if grant.binding != identity.binding
                || grant.expires <= live.now
                || grant.expires > self.intent.expires
                || grant.activation.is_empty()
            {
                return Err(Error::InvalidEvidence);
            }
            let result = adapter.sign_hash(
                self.intent.lease.operation,
                grant.activation,
                &self.intent.attributes,
            );
            Ok((Dispatched(self), result))
        })
    }
}

/// Trusted local S08-02 bridge. Embed the CMS into the reserved gap only, then
/// verify the completed revision, prior prefixes, policy and offline evidence.
pub trait RevisionVerifier {
    fn timestamp(&self, signature: &[u8]) -> Result<VerifiedToken>;
    fn complete(&self, intent: &Intent, cms: DetachedCms) -> Result<(Hash, CryptoCheckOutcome)>;
}
impl Dispatched {
    pub fn reconcile(&self, route: &Route, adapter: &dyn RemoteSigner) -> Result<RemoteProof> {
        route.trace("custody.reconcile", || {
            if route.pin != self.0.intent.policy || adapter.deployment() != self.0.deployment {
                return Err(Error::Denied);
            }
            adapter.reconcile(self.0.intent.lease.operation)
        })
    }
    pub fn verify(
        &self,
        live: &Live<'_>,
        proof: RemoteProof,
        codec: &CmsCodec,
        local: &dyn RevisionVerifier,
    ) -> Result<Receipt> {
        live.route.trace("custody.verify", || {
            let op = &self.0;
            op.current(live)?;
            if !verify_p256_prehash_der(
                op.request.leaf().spki(),
                op.request.prehash(),
                &proof.signature_der,
            )
            .is_valid()
            {
                return Err(Error::InvalidEvidence);
            }
            let timestamp = local.timestamp(&proof.signature_der)?;
            let at = timestamp.gen_time().0;
            if at < op.intent.issued || at >= op.intent.expires || at > live.now {
                return Err(Error::InvalidEvidence);
            }
            let cms = codec
                .assemble(op.request.clone(), proof, Some(timestamp))
                .map_err(|_| Error::InvalidEvidence)?;
            let (output, report) = local.complete(&op.intent, cms)?;
            if output == op.intent.lease.base
                || report.proven_time.map(|t| t.0) != Some(at)
                || !acceptable(&report)
            {
                return Err(Error::InvalidEvidence);
            }
            Ok(Receipt {
                binding: op.intent.binding()?,
                output,
                scope: op.intent.scope,
                lease: op.intent.lease,
                actor: op.intent.actor,
                consent: op.intent.consent,
                commitment: op.intent.commitment,
                profile: report.profile,
                service: live.route.policy.service,
                subject: op.intent.subject,
                version: live.route.policy.version,
            })
        })
    }
}

fn acceptable(report: &CryptoCheckOutcome) -> bool {
    report.status() == VerificationStatus::Valid
        && report.proven_time.is_some()
        && matches!(report.profile, PadesProfile::BLT | PadesProfile::BLTA)
}

/// Internal evidence only. The envelope emits recipient completion after commit.
pub struct Receipt {
    binding: Hash,
    output: Hash,
    scope: Scope,
    lease: Lease,
    actor: Uuid,
    consent: Consent,
    commitment: Option<Hash>,
    pub profile: PadesProfile,
    pub service: Service,
    pub subject: Subject,
    pub version: u64,
}
impl Receipt {
    pub fn binding(&self) -> Hash {
        self.binding
    }
    pub fn output(&self) -> Hash {
        self.output
    }
}
impl Verifier for Receipt {
    fn verify(&self, scope: Scope, input: Proof, output: Hash) -> bool {
        scope == self.scope
            && output == self.output
            && matches!(input,Proof::Revision{lease,identity,consent,commitment} if lease==self.lease && identity==self.actor && consent==self.consent && commitment==self.commitment)
    }
}

#[cfg(test)]
mod tests;

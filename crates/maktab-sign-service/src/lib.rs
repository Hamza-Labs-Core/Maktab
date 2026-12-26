//! Regional Sign aggregate. The host authenticates Context, holds the envelope
//! lock, and supplies the server clock. Commit the aggregate and outbox together.
//! Invitation secrets belong only in the encrypted delivery outbox.
#![forbid(unsafe_code)]
pub mod audit;
pub mod automation;
mod certificate;
mod envelope;
pub mod fields;
pub mod guest;
pub mod integrations;
mod routing;
pub mod webhooks;
pub use certificate::Certificate;
use maktab_crypto::{
    secret::{constant_time_eq, sha256, SecretBytes},
    sign::sha256_slices,
    SecureRandom,
};
pub use maktab_protocol::{
    sign::{commands::*, events::*},
    HomeRegion,
};
pub use routing::Policy;
use routing::Progress;
use std::collections::HashMap;
use uuid::Uuid;
const MAX_TIME: u64 = 253402300799;

#[derive(Clone, Copy)]
pub struct Context {
    pub scope: Scope,
    pub actor: Uuid,
    pub session: Uuid,
    pub assurance: u8,
    /// Independent grants resolved by the regional adapter, never request fields.
    pub sender: bool,
    pub worker: bool,
    pub expected: u64,
    pub key: Uuid,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Lease {
    pub slot: Uuid,
    pub operation: Uuid,
    pub generation: u64,
    pub fence: u64,
    pub until: u64,
    pub base: Hash,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub state: State,
    pub version: u64,
    pub lease: Option<Lease>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Forbidden,
    Conflict,
    Stale,
    Transition,
    Entropy,
    Verification,
    Busy,
}

fn fingerprint<S: serde::Serializer>(token: &SecretBytes, s: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&sha256(token.expose()), s)
}
#[derive(serde::Serialize)]
pub enum Action {
    Send,
    SendPlan(u64),
    Resend(Uuid),
    Reassign(Uuid, Uuid, u8),
    Open(Uuid, #[serde(serialize_with = "fingerprint")] SecretBytes),
    Consent(Uuid, Consent),
    Approve(Uuid),
    Claim(Uuid),
    Commit(Lease, Hash),
    Decline(Uuid),
    Void,
    EmergencyVoid,
    Expire,
    Seal(Hash),
    Publish(Hash),
}
/// Only a trusted backend may implement this. Verify immutable uploaded bytes,
/// prior signature preservation, external authorization and regional trust.
/// Certificate verification must compare the sealed contents to the exact render.
pub trait Verifier {
    fn verify(&self, scope: Scope, input: Proof, output: Hash) -> bool;
}
pub enum Proof {
    Revision {
        lease: Lease,
        identity: Uuid,
        commitment: Option<Hash>,
        consent: Consent,
    },
    Agreement {
        head: Hash,
        checkpoint: Anchor,
    },
    Certificate {
        render_digest: Hash,
        agreement: Hash,
        checkpoint: Anchor,
    },
}
#[derive(Clone)]
pub struct Envelope {
    integrations: integrations::Ledger,
    studio: fields::Studio,
    draft: Draft,
    policy: Policy,
    state: State,
    head: Hash,
    progress: Vec<Progress>,
    events: Vec<Event>,
    receipts: HashMap<(Uuid, Uuid), (Hash, Receipt)>,
    fence: u64,
    lease: Option<Lease>,
    sealed: bool,
    published: Option<Hash>,
}
impl Envelope {
    pub fn new(draft: Draft, policy: Policy) -> Result<Self, Error> {
        routing::validate(&draft, policy)?;
        Ok(Self {
            progress: vec![Progress::default(); draft.slots.len()],
            integrations: integrations::Ledger::default(),
            studio: fields::Studio::default(),
            head: draft.original,
            draft,
            policy,
            state: State::Draft,
            events: vec![],
            receipts: HashMap::new(),
            fence: 0,
            lease: None,
            sealed: false,
            published: None,
        })
    }
    pub fn scope(&self) -> Scope {
        self.draft.scope
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn version(&self) -> u64 {
        self.events.len() as u64 + 1
    }
    /// Recheck the authenticated recipient and live lease under the envelope lock.
    pub fn signing_consent(&self, c: Context, lease: Lease, now: u64) -> Result<Consent, Error> {
        self.signing_authorization(c, lease, now)
            .map(|(consent, _)| consent)
    }
    /// Bind external custody to the currently satisfied integration gates.
    pub fn signing_authorization(
        &self,
        c: Context,
        lease: Lease,
        now: u64,
    ) -> Result<(Consent, Option<Hash>), Error> {
        let i = self.index(lease.slot)?;
        let slot = self.draft.slots[i];
        let progress = &self.progress[i];
        if c.scope != self.scope()
            || c.actor != slot.identity
            || c.assurance < slot.assurance
            || progress.session != Some(c.session)
            || progress.done
            || (slot.role == Role::InPerson && c.sender)
        {
            return Err(Error::Forbidden);
        }
        if self.lease != Some(lease)
            || lease.until <= now
            || lease.base != self.head
            || progress.generation != lease.generation
            || !matches!(self.state, State::Sent | State::Delivered)
        {
            return Err(Error::Stale);
        }
        Ok((
            progress.consent.ok_or(Error::Transition)?,
            self.gates(i, now)?,
        ))
    }
    pub fn head(&self) -> Hash {
        self.head
    }
    pub fn events(&self) -> &[Event] {
        &self.events
    }
    pub fn anchor(&self) -> Anchor {
        audit::anchor(&self.events)
    }
    /// Trusted dispatcher only. Delivery itself never redeems a link.
    pub fn invitation(&self, slot: Uuid) -> Option<&SecretBytes> {
        self.progress.get(self.index(slot).ok()?)?.token.as_ref()
    }
    pub fn certificate(&self) -> Option<Certificate> {
        if !self.sealed {
            return None;
        }
        let end = self.events.len() - usize::from(self.published.is_some());
        Certificate::from_events(&self.events[..end])
    }
    pub fn download(&self, c: Context) -> Option<(Hash, Hash)> {
        if c.scope != self.scope()
            || !(self.owner(c)
                || self
                    .draft
                    .slots
                    .iter()
                    .any(|s| s.identity == c.actor && c.assurance >= s.assurance))
        {
            return None;
        }
        Some((self.head, self.published?))
    }
    fn owner(&self, c: Context) -> bool {
        c.sender && c.actor == self.draft.sender
    }
    fn index(&self, slot: Uuid) -> Result<usize, Error> {
        self.draft
            .slots
            .iter()
            .position(|s| s.id == slot)
            .ok_or(Error::Forbidden)
    }
}
#[cfg(test)]
mod tests;

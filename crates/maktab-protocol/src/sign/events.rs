//! Restricted evidence records, never public webhook or tracing payloads.
use super::commands::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Sent,
    Opened,
    Resent,
    Reassigned,
    Consented,
    Claimed,
    Signed,
    Approved,
    Declined,
    Voided,
    Expired,
    AgreementSealed,
    Completed,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub scope: Scope,
    pub seq: u64,
    pub actor: Uuid,
    pub at: u64,
    pub kind: Kind,
    pub state: State,
    pub slot: Option<Slot>,
    pub assurance: u8,
    pub consent: Option<Consent>,
    pub revision: Hash,
    pub manifest: Option<Hash>,
    pub certificate: Option<Hash>,
    pub operation: Uuid,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub body: Body,
    pub previous: Hash,
    pub digest: Hash,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub seq: u64,
    pub digest: Hash,
}

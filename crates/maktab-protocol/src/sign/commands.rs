//! Frozen envelope inputs. Identity references are opaque and confer no authority.
use crate::HomeRegion;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
pub type Hash = [u8; 32];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Draft,
    Sent,
    Delivered,
    Finalizing,
    Completed,
    Declined,
    Voided,
    Expired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Sign,
    Approve,
    Copy,
    InPerson,
    Witness,
    Notary,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Locale {
    En,
    Ar,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub tenant: Uuid,
    pub workspace: Uuid,
    pub envelope: Uuid,
    pub region: HomeRegion,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub id: Uuid,
    pub identity: Uuid,
    pub group: u16,
    pub role: Role,
    pub assurance: u8,
    pub predecessor: Option<Uuid>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Draft {
    pub scope: Scope,
    pub sender: Uuid,
    pub original: Hash,
    pub terms: Hash,
    pub terms_version: u32,
    /// UTC Unix seconds.
    pub expires: u64,
    pub slots: Vec<Slot>,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consent {
    pub locale: Locale,
    pub version: u32,
    pub terms: Hash,
    pub reviewed: Hash,
    /// Digest of settled values, attachments and applicable fees.
    pub fields: Hash,
    pub evidence: Option<Hash>,
}

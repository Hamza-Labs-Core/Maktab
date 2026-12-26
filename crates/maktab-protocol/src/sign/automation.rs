use super::commands::Hash;
use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
#[derive(Clone, Serialize, Deserialize)]
pub struct MaskedRow {
    pub row: u32,
    pub target: String,
    pub error: Option<RowError>,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RowError {
    Duplicate,
    Contact,
    Locale,
    Required,
}
#[derive(Serialize, Deserialize)]
pub struct Preview {
    pub job: Uuid,
    pub preview_sha: Hash,
    pub valid: u32,
    pub invalid: u32,
    pub rows: Vec<MaskedRow>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dispatch {
    pub preview_sha: Hash,
    pub rows: Vec<u32>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Embedded {
    pub envelope: Uuid,
    pub slot: Uuid,
    pub origin: String,
    pub nonce: Uuid,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Callback {
    pub version: u8,
    pub event_id: Uuid,
    #[serde(rename = "type")]
    pub kind: String,
    pub envelope: Uuid,
    pub sequence: u64,
    pub region: crate::HomeRegion,
    pub at: u64,
}

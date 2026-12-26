//! Version review wire types. Content-bearing records deliberately omit Debug.
use crate::{
    drive::{DocEpoch, Revision, VersionId},
    ActorId,
};
use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub label: String,
    pub expected_frontier: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restore {
    pub expected_epoch: DocEpoch,
    pub expected_frontier: Vec<u8>,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub base: VersionId,
    pub target: VersionId,
}
#[derive(Serialize, Deserialize)]
pub struct Head {
    pub head: VersionId,
    pub parent: Option<VersionId>,
    pub restored_from: Option<VersionId>,
    pub doc_epoch: DocEpoch,
    pub revision: Revision,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Insert,
    Delete,
    Move,
    Replace,
    Format,
    Formula,
    Value,
    Structure,
    Unavailable,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Inline,
    SideBySide,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Locator {
    pub entity: Uuid,
    pub address: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct Hunk {
    pub id: Uuid,
    pub kind: Kind,
    pub left: Option<Locator>,
    pub right: Option<Locator>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub author: Option<ActorId>,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Report {
    pub hunks: Vec<Hunk>,
    pub incomplete: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Page {
    pub comparison: Uuid,
    pub pair: Pair,
    pub total: usize,
    pub incomplete: bool,
    pub hunks: Vec<Hunk>,
    pub next: Option<String>,
}

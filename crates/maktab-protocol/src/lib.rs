//! Shared wire types. IDs carry no authority and must be scoped to their tenant.
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::string::String;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod acl;
pub mod agents;
pub mod audit;
pub mod auth;
pub mod collab;
pub mod comments;
pub mod drive;
pub mod drive_gateway;
pub mod export;
pub mod history;
pub mod mobile;
pub mod native;
pub mod objects;
mod region;
pub mod search;
pub mod shared_document;
pub mod sharing;
pub mod sign;
pub mod upload;
pub mod web;
pub use region::{HomeRegion, RegionConfig};

macro_rules! ids {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);
    )+};
}

ids!(
    RequestId,
    TenantId,
    WorkspaceId,
    DocumentId,
    ActorId,
    OperationId,
    ObjectId,
    KeyId,
    DeviceId
);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppType {
    Wathaeq,
    Nosos,
    Jadawel,
    Shara2e7,
    Rosoom,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncryptionMode {
    Standard,
    Vault,
}

impl EncryptionMode {
    /// Canonical lowercase code stored in the regional database enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Vault => "vault",
        }
    }

    /// Compare the stored mode with an incoming update. Conversion requires a new object.
    pub fn validate_update(self, requested: Self) -> Result<(), MaktabErrorCode> {
        let _span = tracing::debug_span!("encryption.validate_update").entered();
        if self != requested {
            tracing::warn!(name: "encryption.mode_change_rejected", "immutable mode");
            return Err(MaktabErrorCode::ImmutableEncryptionMode);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceRole {
    Owner,
    Admin,
    Member,
    Guest,
}

/// Signing authority is a separate envelope capability, never a document role.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentRole {
    Owner,
    Editor,
    Commenter,
    Viewer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningAssurance {
    ElectronicAcceptance,
    SaudiRegulated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditEvent {
    WorkspaceCreated,
    DocumentCreated,
    AccessGranted,
    AccessRevoked,
    DocumentSigned,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaktabErrorCode {
    InvalidRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    ResidencyViolation,
    ImmutableHomeRegion,
    ImmutableEncryptionMode,
}

impl core::fmt::Display for MaktabErrorCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl core::error::Error for MaktabErrorCode {}

#[cfg(test)]
mod tests;

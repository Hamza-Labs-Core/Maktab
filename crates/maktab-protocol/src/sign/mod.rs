//! Maktab Sign wire types (S08-02).
//!
//! Verification reports are revision-aware: every signature reports the revision it
//! covered, later changes and independent integrity, current trust, historical trust,
//! trusted time, revocation and PAdES profile results. Reasons are typed, allowlisted
//! codes. They never carry certificate names, serial numbers, file names or other
//! free text, so they are safe to log, cache and return across workspace boundaries.

pub mod automation;
pub mod commands;
pub mod events;
#[cfg(feature = "sign-fields")]
pub mod fields;
#[cfg(feature = "sign-fields")]
pub mod geometry;
pub mod integration;
mod report;

pub use report::{
    aggregate, ArtifactDigest, ArtifactId, EvidenceAgeBucket, LaterChanges, PadesProfile,
    ReportMismatch, RevisionReport, SignOutcome, SignatureKind, SignatureReport, TrustPolicy,
    VerificationFinishedEvent, VerificationReason, VerificationRequest, VerificationResponse,
    VerificationStatus,
};

#[cfg(test)]
mod tests;

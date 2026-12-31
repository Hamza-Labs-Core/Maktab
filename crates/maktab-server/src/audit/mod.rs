//! Tamper-evident audit (S04-05): a per-tenant hash chain, Ed25519-signed checkpoints,
//! a write-once regional archive and an independent verifier.
//!
//! Records are allowlisted tuples of opaque identifiers and codes. There is no free-text
//! field, so file content and identity secrets cannot enter the evidence.

pub mod api;
pub mod chain;
pub mod checkpoint;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;

pub use chain::{
    verify, Appended, AuditChain, AuditError, AuditReader, AuditStore, InMemoryAuditStore,
    StoredEntry, VerifyInput, VerifyReport,
};
pub use checkpoint::{
    CheckpointError, CheckpointSigner, Checkpointer, InMemoryWormArchive, KeyEpoch, KeyHistory,
    LocalCheckpointSigner, Segment, WormArchive,
};

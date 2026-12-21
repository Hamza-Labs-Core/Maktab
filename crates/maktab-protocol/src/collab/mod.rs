//! Collaboration engine, preservation manifest, bilingual UI strings, and `maktab.collab.v1`
//! framing contracts for Epic 05 (`S05-01`).
//!
//! This module is `#![no_std]` + `alloc` and independent of CRDT engine crates, UI toolkits,
//! and socket runtimes.

pub mod cbor;
pub mod types;

pub use cbor::{
    decode_frame_header, decode_offer_cbor, encode_frame_header, encode_offer_cbor, FrameHeader,
    FrameKind, OfferMetadata, COLLAB_FRAME_HEADER_LEN, COLLAB_FRAME_MAGIC, COLLAB_FRAME_VERSION,
    MAX_CBOR_DEPTH, MAX_CONTROL_FRAME_BYTES, MAX_UPDATE_FRAME_BYTES,
};
pub use types::{
    ActionSource, Applied, Artifact, Batch, BlobId, BlockReasonCode, Checkpoint, Codec,
    CollabError, CollabErrorCode, CollabMessage, CollabOutcome, CollabShortcut, CorruptInputCode,
    Cut, Digest, Effect, EffectKind, EffectSet, EntityId, ExportPlan, ExportRoute, IdMap, Intent,
    IntentErrorCode, LocalOrigin, Manifest, NativeKind, NativeRef, PackId, Part, PartPolicy,
    PeerId, Reason, SerializerVersion, SourceSpan, Stamp, UndoBlockReason, COLLAB_SCHEMA_VERSION,
    GENESIS_PEER_ID, MANIFEST_VERSION, MAX_WRITER_PEER_ID,
};

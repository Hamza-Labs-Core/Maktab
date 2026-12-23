//! Collaboration engine, preservation manifest, bilingual UI strings, and `maktab.collab.v1`
//! framing contracts for Epic 05 (`S05-01` & `S05-02`).
//!
//! This module is `#![no_std]` + `alloc` and independent of CRDT engine crates, UI toolkits,
//! and socket runtimes.

pub mod cbor;
pub mod control;
pub mod frame;
pub mod limits;
pub mod types;

pub use cbor::{
    decode_offer_cbor, encode_offer_cbor, validate_offer_server_broadcast_budget, OfferMetadata,
};
pub use control::{
    decode_ack, decode_error, decode_hello, decode_need, decode_ping_pong, decode_presence,
    decode_reset, decode_snapshot, decode_welcome, encode_ack, encode_error, encode_hello,
    encode_need, encode_ping_pong, encode_presence, encode_reset, encode_snapshot, encode_welcome,
    AckPayload, ErrorPayload, FrameBody, HelloPayload, NeedPayload, NeedReason, PingPongPayload,
    PresencePayload, ResetPayload, ResetReason, RetryReason, SnapshotPayload, SyncShortcut,
    SyncStatusLabel, WelcomePayload, WireErrorCode,
};
pub use frame::{
    decode_frame, decode_frame_header, encode_frame, encode_frame_header, Admission, FrameHeader,
    FrameKind, InboundEvent, InboundSequencer, OutboundSequencer, StreamDirection, SyncState,
    VerifiedOfferPair, WireFrame,
};
pub use limits::{
    WireLimits, COLLAB_FRAME_HEADER_LEN, COLLAB_FRAME_MAGIC, COLLAB_FRAME_VERSION,
    COLLAB_SUBPROTOCOL, FULL_COMPACTION_BATCH_THRESHOLD, FULL_COMPACTION_TAIL_BYTES,
    HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES, MAX_CBOR_ARRAY_ITEMS, MAX_CBOR_DEPTH,
    MAX_CBOR_MAP_ENTRIES, MAX_CONTROL_FRAME_BYTES, MAX_EXPANDED_OPS, MAX_PRESENCE_FRAME_BYTES,
    MAX_STREAM_SEQ, MAX_UPDATE_FRAME_BYTES, RECONNECT_BASE_MS, RECONNECT_MAX_MS, ROOM_LEASE_MS,
    ROOM_LEASE_RENEW_MS,
};
pub use types::{
    ActionSource, Applied, Artifact, Batch, BlobId, BlockReasonCode, Checkpoint, Codec,
    CollabError, CollabErrorCode, CollabMessage, CollabOutcome, CollabShortcut, CorruptInputCode,
    Cut, Digest, Effect, EffectKind, EffectSet, EntityId, ExportPlan, ExportRoute, IdMap, Intent,
    IntentErrorCode, LocalOrigin, Manifest, NativeKind, NativeRef, PackId, Part, PartPolicy,
    PeerId, Reason, SerializerVersion, SourceSpan, Stamp, UndoBlockReason, COLLAB_SCHEMA_VERSION,
    GENESIS_PEER_ID, MANIFEST_VERSION, MAX_WRITER_PEER_ID,
};

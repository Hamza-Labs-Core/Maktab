//! Server-side collaboration genesis, binary `maktab.collab.v1` socket protocol,
//! authoritative room actor, encrypted PostgreSQL WAL, and compaction (`S05-01` & `S05-02`).

pub mod admission;
pub mod checkpoint;
pub mod compactor;
pub mod crypto;
pub mod genesis;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
pub mod room;
pub mod socket;
pub mod wal;

pub use admission::{
    admit_offer_pair, authorize_session_for_room, authorize_session_for_room_at,
    prepare_offer_pair, validate_uploaded_checkpoint, AdmissionOutcome, AuthSessionRef,
    AuthenticatedSession, PreparedOffer, RoomPolicyGuard, TestRoomPolicyGuard,
};
pub use checkpoint::{
    checkpoint_blob_handle, load_and_verify_checkpoint, load_verified_with_fallback,
    serve_authenticated_checkpoint_download, upload_and_verify_checkpoint, CheckpointBlobStore,
    CheckpointCutKind, CheckpointDownloadRequest, CheckpointRecord, CheckpointStatus,
    InMemoryCheckpointBlobStore, RoomScope, VerifiedCheckpointDownload,
};
pub use compactor::{
    prepare_full_compaction_snapshot, publish_prepared_full_snapshot, run_shallow_epoch_transition,
    should_run_full_compaction, CompactionConfig, FullCompactionResult, PreparedFullSnapshot,
    ShallowTransitionResult,
};
pub use crypto::{
    open_collab_payload, open_collab_payload_with_dek, seal_collab_payload, sha256_digest,
    CollabPayloadKind, RoomCipherKey,
};
pub use genesis::{
    GenesisCommit, GenesisFailureStage, GenesisImportRequest, GenesisScope, GenesisService,
    GenesisStore, InMemoryGenesisStore, PublishedGenesis, PublishedUploadSource, UploadScanState,
    INSERT_COLLAB_GENESIS_SQL, INSERT_COLLAB_MANIFEST_SQL, INSERT_COLLAB_SOURCE_SQL,
    SEALED_MANIFEST_MARKER_JSON, SELECT_COLLAB_GENESIS_SQL, SELECT_COLLAB_MANIFEST_SQL,
    SELECT_COLLAB_SOURCE_SQL,
};
#[cfg(not(target_arch = "wasm32"))]
pub use pg::PostgresGenesisStore;
pub use room::{
    CellConflict, InMemoryOutboxConsumer, OutboxConsumer, RoomActor, RoomOutbound, SubscriberState,
    ACCESS_RECHECK_INTERVAL_MS, DEFAULT_REPLAY_PAGE_BYTES, DEFAULT_REPLAY_PAGE_LIMIT,
    DEFAULT_ROOM_MAX_OUTBOUND_BYTES, DEFAULT_SUBSCRIBER_MAX_BYTES, DEFAULT_SUBSCRIBER_QUEUE_CAP,
    SESSION_TOUCH_THROTTLE_MS,
};
pub use socket::{
    validate_ws_upgrade, validate_ws_upgrade_at, CollabSocketSession, UpgradeAuth, WsMessage,
    WsUpgradeRequest,
};
#[cfg(not(target_arch = "wasm32"))]
pub use wal::pg_wal::PostgresRoomWalStore;
pub use wal::{
    canonical_request_hash, AcquiredLease, ActorAccessState, FullCheckpointPublishInput,
    InMemoryRoomWalStore, OutboxRow, PeerHighWater, ReceiptRow, RenewedLease, RoomRow,
    RoomWalStore, WalChangeRow, WalCommitInput, WalCommitResult, WalFault,
};

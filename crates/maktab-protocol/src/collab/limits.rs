//! Wire protocol limits, timing budgets, and compaction thresholds for `maktab.collab.v1` (`S05-02`).

/// WebSocket subprotocol identifier negotiated on TLS upgrade at the workspace home host.
pub const COLLAB_SUBPROTOCOL: &str = "maktab.collab.v1";

/// Exact 2-byte frame magic (`MK` = `0x4d 0x4b`).
pub const COLLAB_FRAME_MAGIC: [u8; 2] = *b"MK";

/// Wire protocol version 1 (`maktab.collab.v1`).
pub const COLLAB_FRAME_VERSION: u8 = 1;

/// Exact fixed binary header size in bytes (2 + 1 + 1 + 2 + 2 + 16 + 4 + 4 + 4 = 36).
pub const COLLAB_FRAME_HEADER_LEN: usize = 36;

/// Maximum control (CBOR) payload size: 64 KiB.
pub const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;

/// Maximum presence (CBOR) payload size: 4 KiB.
pub const MAX_PRESENCE_FRAME_BYTES: usize = 4 * 1024;

/// Maximum raw UPDATE payload size: 1 MiB.
pub const MAX_UPDATE_FRAME_BYTES: usize = 1024 * 1024;

/// Maximum CBOR nesting depth.
pub const MAX_CBOR_DEPTH: usize = 32;

/// Maximum entries in a single CBOR map.
pub const MAX_CBOR_MAP_ENTRIES: usize = 64;

/// Maximum items in a single CBOR array.
pub const MAX_CBOR_ARRAY_ITEMS: usize = 64;

/// Independent expanded-operation budget per admitted update batch.
pub const MAX_EXPANDED_OPS: usize = 4_096;

/// Default heartbeat interval in milliseconds (10 seconds).
pub const HEARTBEAT_INTERVAL_MS: u32 = 10_000;

/// Maximum consecutive missed heartbeats before closing the socket.
pub const HEARTBEAT_MAX_MISSES: u8 = 3;

/// Base reconnect backoff in milliseconds.
pub const RECONNECT_BASE_MS: u32 = 500;

/// Maximum reconnect backoff cap in milliseconds (30 seconds).
pub const RECONNECT_MAX_MS: u32 = 30_000;

/// Default authoritative room lease duration in milliseconds (15 seconds).
pub const ROOM_LEASE_MS: u64 = 15_000;

/// Default authoritative room lease renewal cadence in milliseconds (5 seconds).
pub const ROOM_LEASE_RENEW_MS: u64 = 5_000;

/// Default full compaction threshold by committed batch count.
pub const FULL_COMPACTION_BATCH_THRESHOLD: u64 = 10_000;

/// Default full compaction threshold by WAL tail size in bytes (64 MiB).
pub const FULL_COMPACTION_TAIL_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum stream sequence before the endpoint must reconnect cleanly (reserves one slot
/// for an OFFER+UPDATE pair without wrapping `u32`).
pub const MAX_STREAM_SEQ: u32 = u32::MAX - 1;

/// Wire limits advertised by the server in `WELCOME` (`0x02`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WireLimits {
    pub max_control_bytes: u32,
    pub max_presence_bytes: u32,
    pub max_update_bytes: u32,
    pub max_cbor_depth: u16,
    pub max_expanded_ops: u32,
}

impl Default for WireLimits {
    fn default() -> Self {
        Self {
            max_control_bytes: MAX_CONTROL_FRAME_BYTES as u32,
            max_presence_bytes: MAX_PRESENCE_FRAME_BYTES as u32,
            max_update_bytes: MAX_UPDATE_FRAME_BYTES as u32,
            max_cbor_depth: MAX_CBOR_DEPTH as u16,
            max_expanded_ops: MAX_EXPANDED_OPS as u32,
        }
    }
}

impl WireLimits {
    /// Reject advertised limits that exceed hard protocol ceilings or allow zero-size control frames.
    pub const fn validate(self) -> bool {
        self.max_control_bytes > 0
            && self.max_control_bytes as usize <= MAX_CONTROL_FRAME_BYTES
            && self.max_presence_bytes > 0
            && self.max_presence_bytes as usize <= MAX_PRESENCE_FRAME_BYTES
            && self.max_update_bytes > 0
            && self.max_update_bytes as usize <= MAX_UPDATE_FRAME_BYTES
            && self.max_cbor_depth > 0
            && self.max_cbor_depth as usize <= MAX_CBOR_DEPTH
            && self.max_expanded_ops > 0
            && self.max_expanded_ops as usize <= MAX_EXPANDED_OPS
    }
}

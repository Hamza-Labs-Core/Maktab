//! Admission limits enforced inside the worker before any allocation or mutation.

use maktab_protocol::web::WebEngine;

/// Per-session ceilings. The shell applies the same frame limits on its side.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// Largest single surface, in pixels (4 MP).
    pub max_surface_px: u32,
    /// Frames the shell may hold before returning a lease.
    pub frame_credits: u8,
    /// Bytes of frames that may be outstanding at once (32 MiB).
    pub max_frame_cache_bytes: usize,
    /// Acknowledged operations remembered for idempotent retries.
    pub max_cached_ops: usize,
    /// Largest transferred input document.
    pub max_input_bytes: u64,
    /// Largest exported document.
    pub max_export_bytes: usize,
}

impl Limits {
    pub const fn for_engine(engine: WebEngine) -> Self {
        Self {
            max_surface_px: 4 * 1024 * 1024,
            frame_credits: 2,
            max_frame_cache_bytes: 32 * 1024 * 1024,
            max_cached_ops: 1024,
            max_input_bytes: engine.max_file_bytes(),
            max_export_bytes: engine.max_file_bytes() as usize,
        }
    }
}

/// Coarse duration bucket. Exact timings are never logged.
pub const fn duration_bucket(ms: u64) -> &'static str {
    if ms < 16 {
        "lt_16ms"
    } else if ms < 100 {
        "lt_100ms"
    } else if ms < 1_000 {
        "lt_1s"
    } else if ms < 5_000 {
        "lt_5s"
    } else {
        "ge_5s"
    }
}

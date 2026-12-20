//! Maktab document workers.
//!
//! This crate is built five times for `wasm32-unknown-unknown`, once per engine
//! feature, into five independent single-threaded modules. Each build carries exactly
//! one engine, the shared dispatcher, the font pack installer and the pixel adapters.
//! It has no Slint, CLI, filesystem, socket, shared memory, thread pool, embedded font
//! or native log writer, and no heap is shared between engines.
//!
//! The `nosos` build links the Nosos engine crates without their bundled fonts. The
//! other four still run the deterministic test adapter.

pub mod adapter;
pub mod dispatch;
pub mod fonts;
pub mod limits;
#[cfg(feature = "nosos")]
pub mod nosos;
pub mod pixels;
pub mod sfnt;
#[cfg(target_arch = "wasm32")]
pub mod worker;

use maktab_protocol::web::WebEngine;

#[cfg(any(
    all(feature = "nosos", feature = "wathaeq"),
    all(feature = "nosos", feature = "jadawel"),
    all(feature = "nosos", feature = "rosoom"),
    all(feature = "nosos", feature = "shara2e7"),
    all(feature = "wathaeq", feature = "jadawel"),
    all(feature = "wathaeq", feature = "rosoom"),
    all(feature = "wathaeq", feature = "shara2e7"),
    all(feature = "jadawel", feature = "rosoom"),
    all(feature = "jadawel", feature = "shara2e7"),
    all(feature = "rosoom", feature = "shara2e7"),
))]
compile_error!(
    "maktab-wasm builds exactly one engine per worker: enable only one of the \
     `nosos`, `wathaeq`, `jadawel`, `rosoom` or `shara2e7` features"
);

/// The document session of this build: the Nosos engine in the `nosos` worker, and the
/// deterministic test adapter until the other engines land (S01-04 to S01-06).
#[cfg(feature = "nosos")]
pub type Session = nosos::NososAdapter;
#[cfg(not(feature = "nosos"))]
pub type Session = adapter::TestAdapter;

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(feature = "nosos")]
pub fn session(_engine: WebEngine, clock: fn() -> u64) -> Session {
    nosos::NososAdapter::new(clock)
}

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(not(feature = "nosos"))]
pub fn session(engine: WebEngine, _clock: fn() -> u64) -> Session {
    adapter::TestAdapter::new(engine)
}

/// The single engine compiled into this build, if any.
///
/// Library checks and native tests build with no engine feature. A worker entry point
/// only exists when exactly one feature is enabled.
pub const ENGINE: Option<WebEngine> = if cfg!(feature = "nosos") {
    Some(WebEngine::Nosos)
} else if cfg!(feature = "wathaeq") {
    Some(WebEngine::Wathaeq)
} else if cfg!(feature = "jadawel") {
    Some(WebEngine::Jadawel)
} else if cfg!(feature = "rosoom") {
    Some(WebEngine::Rosoom)
} else if cfg!(feature = "shara2e7") {
    Some(WebEngine::Shara2e7)
} else {
    None
};

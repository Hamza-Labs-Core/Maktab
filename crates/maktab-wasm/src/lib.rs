//! Maktab document workers.
//!
//! This crate is built five times for `wasm32-unknown-unknown`, once per engine
//! feature, into five independent single-threaded modules. Each build carries exactly
//! one engine, the shared dispatcher, the font pack installer and the pixel adapters.
//! It has no Slint, CLI, filesystem, socket, shared memory, thread pool, embedded font
//! or native log writer, and no heap is shared between engines.
//!
//! The `nosos` build links the Nosos engine crates without their bundled fonts, and
//! the `wathaeq` build links the Wathaeq PDF core and region renderer crates. The other
//! three still run the deterministic test adapter.

pub mod adapter;
pub mod collab_worker;
pub mod dispatch;
pub mod fonts;
#[cfg(feature = "pdf-export")]
pub use maktab_pdf as pdf_export;
#[cfg(feature = "jadawel")]
pub mod jadawel;
pub mod limits;
#[cfg(feature = "nosos")]
pub mod nosos;
pub mod pixels;
pub mod recovery;
#[cfg(feature = "rosoom")]
pub mod rosoom;
#[cfg(feature = "rosoom")]
mod rosoom_fit;
#[cfg(feature = "rosoom")]
pub mod rosoom_hold;
#[cfg(feature = "rosoom")]
mod rosoom_layers;
#[cfg(feature = "rosoom")]
pub mod rosoom_line;
#[cfg(feature = "rosoom")]
mod rosoom_look;
#[cfg(feature = "rosoom")]
pub mod rosoom_sharp;
pub mod sfnt;
#[cfg(feature = "shara2e7")]
pub mod shara2e7;
pub mod slant;
#[cfg(feature = "wathaeq")]
pub mod wathaeq;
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

/// The document session of this build: the Nosos engine in the `nosos` worker, the
/// Wathaeq engine in the `wathaeq` worker, and the deterministic test adapter until
/// the remaining engines land.
#[cfg(feature = "nosos")]
pub type Session = nosos::NososAdapter;
#[cfg(feature = "wathaeq")]
pub type Session = wathaeq::WathaeqSession;
#[cfg(feature = "jadawel")]
pub type Session = jadawel::JadawelSession;
#[cfg(feature = "rosoom")]
pub type Session = rosoom::RosoomSession;
#[cfg(feature = "shara2e7")]
pub type Session = shara2e7::Shara2e7Session;
#[cfg(not(any(
    feature = "nosos",
    feature = "wathaeq",
    feature = "jadawel",
    feature = "rosoom",
    feature = "shara2e7"
)))]
pub type Session = adapter::TestAdapter;

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(feature = "nosos")]
pub fn session(_engine: WebEngine, clock: fn() -> u64) -> Session {
    nosos::NososAdapter::new(clock)
}

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(feature = "wathaeq")]
pub fn session(_engine: WebEngine, clock: fn() -> u64) -> Session {
    let mut sess = wathaeq::WathaeqSession::new();
    crate::dispatch::EngineSession::set_clock(&mut sess, clock);
    sess
}

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(feature = "jadawel")]
pub fn session(_engine: WebEngine, clock: fn() -> u64) -> Session {
    let mut sess = jadawel::JadawelSession::new();
    crate::dispatch::EngineSession::set_clock(&mut sess, clock);
    sess
}

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(feature = "rosoom")]
pub fn session(_engine: WebEngine, clock: fn() -> u64) -> Session {
    rosoom::RosoomSession::new(clock)
}

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(feature = "shara2e7")]
pub fn session(_engine: WebEngine, clock: fn() -> u64) -> Session {
    shara2e7::Shara2e7Session::new(clock)
}

/// A fresh session for `engine`. `clock` gives milliseconds for duration buckets.
#[cfg(not(any(
    feature = "nosos",
    feature = "wathaeq",
    feature = "jadawel",
    feature = "rosoom",
    feature = "shara2e7"
)))]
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

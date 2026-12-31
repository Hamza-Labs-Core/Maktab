//! The Rust side of the Maktab apps for iOS and Android.
//!
//! Two doors lead in. UniFFI carries commands and small records. Pixels go through the C
//! functions in [`pixels`], and on Android through one JNI function, because a tile is a
//! megabyte and must not be copied into a managed array. No other door exists, no panic leaves
//! through either, and nothing that crosses them names a file, a path or an address.

mod adapters;
pub mod auth;
pub mod budget;
mod collab;
pub mod demo;
pub mod error;
pub mod fonts;
pub mod ink;
#[cfg(target_os = "android")]
mod jni;
pub mod log;
pub mod pixels;
pub mod runtime;
pub mod scanner;
pub mod scheduler;
pub mod session;
pub mod sign;
pub mod source;
pub mod studio;
pub mod text_window;
pub mod tiles;

pub use collab::{SaveReport, SyncRecovery, SyncStep};
pub use demo::EngineKind;
pub use error::{FailureCode, MobileError};
pub use runtime::{MobileRuntime, RuntimeConfig, ScanSession, TrimLevel};
pub use session::{MobileEvent, MobileSession};
pub use source::DocumentSource;
pub use studio::StudioCommand;

uniffi::setup_scaffolding!();

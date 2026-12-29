//! Agent tools for local documents (`S09-08`).
//!
//! [`EngineDispatcher`] works on bytes and also builds for wasm32, so web workers can run it.
//! Everything that touches files, logs or the terminal is native only.
#![forbid(unsafe_code)]

mod engines;

#[cfg(not(target_arch = "wasm32"))]
pub mod cli;
#[cfg(not(target_arch = "wasm32"))]
pub mod logging;
#[cfg(not(target_arch = "wasm32"))]
pub mod mcp;
#[cfg(not(target_arch = "wasm32"))]
pub mod sidecar;
#[cfg(not(target_arch = "wasm32"))]
pub mod workspace;

pub use engines::{sha256, EngineDispatcher};

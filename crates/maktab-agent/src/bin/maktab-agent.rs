//! The local agent program. See `maktab-agent help`.
#![forbid(unsafe_code)]

/// Browsers have no files or terminal to work with.
#[cfg(target_arch = "wasm32")]
fn main() {}

/// Large documents nest deeper than the first thread's stack on Windows allows.
#[cfg(not(target_arch = "wasm32"))]
const STACK_BYTES: usize = 32 * 1024 * 1024;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(maktab_agent::cli::main)
        .ok()
        .and_then(|thread| thread.join().ok())
        .unwrap_or(std::process::ExitCode::FAILURE)
}

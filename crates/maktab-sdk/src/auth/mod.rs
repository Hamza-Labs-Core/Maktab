//! Native authentication client.

pub mod device_code;
#[cfg(not(target_arch = "wasm32"))]
pub mod loopback;
pub mod native;
pub mod refresh;

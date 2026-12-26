//! Local startup uses only activation. Connected operations require explicit host intent.
#[cfg(feature = "cloud")]
pub mod account;
pub mod activation;
#[cfg(feature = "cloud")]
pub mod credentials;
#[cfg(feature = "cloud")]
pub mod ipc;
#[cfg(feature = "cloud")]
pub mod oauth;

//! Local startup uses only activation. Connected operations require explicit host intent.
#[cfg(feature = "cloud")]
pub mod account;
pub mod activation;
#[cfg(feature = "cloud")]
pub mod credentials;
#[cfg(any(feature = "cloud", feature = "hub-ipc"))]
pub mod ipc;
#[cfg(feature = "cloud")]
pub mod oauth;
#[cfg(feature = "cloud")]
pub mod pilot {
    pub use maktab_sdk::adapter::*;
    #[cfg(feature = "pilot")]
    pub mod rollout;
    #[cfg(feature = "pilot")]
    pub mod ui;
}

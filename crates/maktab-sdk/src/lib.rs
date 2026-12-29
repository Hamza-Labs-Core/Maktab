//! Shared client SDK for Maktab native apps (desktop and mobile).
//!
//! S04-02 adds the native sign-in client: per-attempt PKCE/state/nonce values and strict
//! callback validation ([`auth::native`]), the desktop loopback receiver
//! ([`auth::loopback`]), RFC 8628 poll pacing ([`auth::device_code`]) and serialized,
//! single-use refresh with credential stores that must be platform protected
//! ([`auth::refresh`]).
//!
//! S04-04 adds the client side of the immutable encryption-mode boundary
//! ([`drive::mode`]).
//!
//! S06-02 adds share-link handling ([`sharing`]): strict regional URL parsing that keeps
//! the secret out of logs and history, the gateway steps a visitor is asked for, and the
//! controls a link session may show.

#[cfg(all(feature = "cloud", not(target_arch = "wasm32")))]
pub mod adapter;
pub mod auth;
pub mod collab;
pub mod drive;
pub mod export;
pub mod history;
pub mod journal;
#[cfg(all(feature = "cloud", not(target_arch = "wasm32")))]
pub mod mirror;
pub mod outside;
#[cfg(all(feature = "cloud", not(target_arch = "wasm32")))]
pub mod runtime;
pub mod search;
pub mod sign {
    pub mod card;
    pub mod embedded;
    pub use maktab_protocol::sign::{automation, fields, geometry};
}
#[cfg(not(target_arch = "wasm32"))]
pub mod shared_document;
pub mod sharing;

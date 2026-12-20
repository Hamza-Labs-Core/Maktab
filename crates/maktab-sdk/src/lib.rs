//! Shared client SDK for Maktab native apps (desktop and mobile).
//!
//! S04-02 adds the native sign-in client: per-attempt PKCE/state/nonce values and strict
//! callback validation ([`auth::native`]), the desktop loopback receiver
//! ([`auth::loopback`]), RFC 8628 poll pacing ([`auth::device_code`]) and serialized,
//! single-use refresh with credential stores that must be platform protected
//! ([`auth::refresh`]).

pub mod auth;
pub mod collab;
pub mod drive;

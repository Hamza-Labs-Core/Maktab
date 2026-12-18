//! Regional BFF authentication models for the web shell.
//!
//! The regional host (`me.`, `eu.` or `us.`) owns login through Hamza Labs. The browser
//! never holds OAuth tokens: it starts login with a same-origin form post, receives an
//! HttpOnly `__Host-maktab_session` cookie, and keeps only opaque session metadata and the
//! CSRF synchronizer token in memory. Nothing here is persisted to `localStorage` or
//! `sessionStorage`. These models are pure Rust and add no dependencies to the launcher.

pub mod login;
pub mod session;

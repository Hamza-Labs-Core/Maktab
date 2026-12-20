//! Regional Maktab BFF: Hamza Labs OIDC relying party, web sessions and browser guards.
//!
//! Network, time, randomness and storage are injected through traits
//! ([`http::BackChannel`], [`clock::Clock`], [`maktab_crypto::SecureRandom`] and
//! [`auth::store::AuthStore`]). The crate therefore builds natively and for
//! `wasm32-unknown-unknown` without native TLS, socket or database drivers. In-memory,
//! lock-protected implementations back the contract tests and mirror the conditional SQL in
//! `migrations/0401_identity.sql`.
//!
//! Diagnostics use static event names (`auth.start`, `oidc.keys`, `auth.callback`,
//! `session.end`, `archive.renew`, and the S04-02 `native.*` events) with allowlisted
//! outcome and reason codes only.

pub mod auth;
pub mod clock;
pub mod db;
pub mod http;
pub mod sign;

/// Regional identity schema applied by the deployment migration runner.
pub const IDENTITY_MIGRATION_SQL: &str = include_str!("../migrations/0401_identity.sql");

/// Regional native devices, grant families, refresh digests and DPoP replay (S04-02).
pub const NATIVE_MIGRATION_SQL: &str = include_str!("../migrations/0402_devices.sql");

/// Regional Maktab Sign verification report cache schema (S08-02).
pub const SIGN_REPORT_MIGRATION_SQL: &str = include_str!("../migrations/0802_sign_report.sql");

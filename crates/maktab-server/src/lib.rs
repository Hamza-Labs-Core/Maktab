//! Regional Maktab BFF: Hamza Labs OIDC relying party, web sessions and browser guards.
//!
//! Network, time, randomness and storage are injected through traits
//! ([`http::BackChannel`], [`clock::Clock`], [`maktab_crypto::SecureRandom`] and
//! [`auth::store::AuthStore`]). The crate therefore builds natively and for
//! `wasm32-unknown-unknown` without native TLS, socket or database drivers. In-memory,
//! lock-protected implementations back the contract tests and mirror the conditional SQL in
//! `migrations/0401_identity.sql`.
//!
//! S04-04 adds tenant authorization ([`authz`]), Standard envelope storage with a regional
//! KMS boundary, key broker and rotation ([`storage`]) and immutable-mode object versions
//! ([`drive::versions`], with its HTTP adapter in [`drive::version_api`]). The schema is
//! `migrations/0603_storage.sql`, which extends the Drive tables of `0601_drive.sql`;
//! [`storage::pg`] is the PostgreSQL path and the in-memory stores model it in unit tests.
//!
//! S04-05 adds upload quarantine ([`upload`]), the validation supervisor and sandbox
//! budgets ([`worker`]), regional rate limits ([`middleware`]) and the hash-chained audit
//! log with signed checkpoints ([`audit`]). Their in-memory stores model
//! `migrations/0604_quarantine_audit.sql`, which runs on the Drive tables.
//!
//! Diagnostics use static event names (`auth.start`, `oidc.keys`, `auth.callback`,
//! `session.end`, `archive.renew`, and the S04-02 `native.*` events) with allowlisted
//! outcome and reason codes only.

pub mod audit;
pub mod auth;
pub mod authz;
pub mod clock;
pub mod db;
pub mod drive;
pub mod http;
pub mod middleware;
pub mod sign;
pub mod storage;
pub mod upload;
pub mod worker;

/// Regional identity schema applied by the deployment migration runner.
pub const IDENTITY_MIGRATION_SQL: &str = include_str!("../migrations/0401_identity.sql");

/// Regional native devices, grant families, refresh digests and DPoP replay (S04-02).
pub const NATIVE_MIGRATION_SQL: &str = include_str!("../migrations/0402_devices.sql");

/// Regional Drive schema, RLS, closure table and blob store (S06-01).
pub const DRIVE_MIGRATION_SQL: &str = include_str!("../migrations/0601_drive.sql");

/// Regional Maktab Sign verification report cache schema (S08-02).
pub const SIGN_REPORT_MIGRATION_SQL: &str = include_str!("../migrations/0802_sign_report.sql");

/// Regional Standard storage schema on the Drive tables: the item encryption mode, keys,
/// write reservations, envelope columns and ACLs (S04-04). Applied after `0601_drive`.
pub const STORAGE_MIGRATION_SQL: &str = include_str!("../migrations/0603_storage.sql");

/// Regional upload quarantine, parse job, outbox and audit chain schema (S04-05).
pub const QUARANTINE_AUDIT_MIGRATION_SQL: &str =
    include_str!("../migrations/0604_quarantine_audit.sql");

/// One regional PostgreSQL schema migration in explicit application order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Migration {
    pub id: &'static str,
    pub sql: &'static str,
}

/// Explicit ordered list of regional PostgreSQL migrations.
///
/// Migrations MUST always be applied in this slice order (never by lexical filename sort);
/// ordering is governed solely by this list: `0401_identity` -> `0402_devices` ->
/// `0601_drive` -> `0603_storage` -> `0604_quarantine_audit` -> `0301_*` gateway migration
/// (#12) -> `0802_sign_report`.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "0401_identity",
        sql: IDENTITY_MIGRATION_SQL,
    },
    Migration {
        id: "0402_devices",
        sql: NATIVE_MIGRATION_SQL,
    },
    Migration {
        id: "0601_drive",
        sql: DRIVE_MIGRATION_SQL,
    },
    Migration {
        id: "0603_storage",
        sql: STORAGE_MIGRATION_SQL,
    },
    Migration {
        id: "0604_quarantine_audit",
        sql: QUARANTINE_AUDIT_MIGRATION_SQL,
    },
    // Future `0301_*` gateway migration (#12) inserts here (after `0604_quarantine_audit`).
    Migration {
        id: "0802_sign_report",
        sql: SIGN_REPORT_MIGRATION_SQL,
    },
];

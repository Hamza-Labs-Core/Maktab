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
//! `migrations/0605_storage.sql`, which extends the Drive tables of `0601_drive.sql` and
//! uses the sharing model of `0602_acl.sql`;
//! [`storage::pg`] is the PostgreSQL path and the in-memory stores model it in unit tests.
//!
//! S04-05 adds upload quarantine ([`upload`]), the validation supervisor and sandbox
//! budgets ([`worker`]), regional rate limits ([`middleware`]) and the hash-chained audit
//! log with signed checkpoints ([`audit`]). Their in-memory stores model
//! `migrations/0606_quarantine_audit.sql`, which runs on the Drive tables.
//!
//! Diagnostics use static event names (`auth.start`, `oidc.keys`, `auth.callback`,
//! `session.end`, `archive.renew`, the S04-02 `native.*` events and the S06-02 `acl.resolve`,
//! `invite.accept`, `link.redeem` and `gateway.check` events) with allowlisted outcome,
//! reason and decision codes only.
//!
//! S09-08 adds the agents that people connect to their documents ([`agents`]), over MCP and
//! REST, with `migrations/0902_agent_grants.sql`.

pub mod agents;
pub mod audit;
pub mod auth;
pub mod authz;
pub mod clock;
pub mod collab;
pub mod db;
pub mod drive;
pub mod http;
#[cfg(all(unix, not(target_arch = "wasm32")))]
mod ledger_io;
pub mod middleware;
pub mod sign;
pub mod storage;
pub mod upload;
pub mod worker;

/// Regional identity schema applied by the deployment migration runner.
pub const IDENTITY_MIGRATION_SQL: &str = include_str!("../migrations/0401_identity.sql");

/// Regional native devices, grant families, refresh digests and DPoP replay (S04-02).
pub const NATIVE_MIGRATION_SQL: &str = include_str!("../migrations/0402_devices.sql");

/// Regional immutable collaboration genesis, source artifacts, and manifests (S05-01).
pub const COLLAB_GENESIS_MIGRATION_SQL: &str =
    include_str!("../migrations/0501_collab_genesis.sql");

/// Regional Drive schema, RLS, closure table and blob store (S06-01).
pub const DRIVE_MIGRATION_SQL: &str = include_str!("../migrations/0601_drive.sql");

/// Regional ACL entries, invitations, share links and the share gateway (S06-02).
pub const ACL_MIGRATION_SQL: &str = include_str!("../migrations/0602_acl.sql");

/// Sharing idempotency receipts, pending ownership transfers, shared link failure counters
/// and the Vault insert rule (S06-02 review hardening).
pub const SHARE_HARDENING_MIGRATION_SQL: &str =
    include_str!("../migrations/0603_share_hardening.sql");

/// Regional EU/US R2 signed blob gateway grants, nonces, staged uploads and audit chain (S03-01).
pub const DRIVE_BLOB_GRANTS_MIGRATION_SQL: &str =
    include_str!("../migrations/0301_drive_blob_grants.sql");

/// Every home region, ME-KSA and AE included, appends to the tenant audit hash chain
/// (S06-02 review round 4).
pub const SHARE_AUDIT_REGIONS_MIGRATION_SQL: &str =
    include_str!("../migrations/0604_share_audit_regions.sql");

/// Regional Arabic/English ACL-filtered search chunks and bilingual Templates Gallery (S06-03).
pub const SEARCH_TEMPLATES_MIGRATION_SQL: &str =
    include_str!("../migrations/0611_search_templates.sql");

/// Regional Maktab Sign verification report cache schema (S08-02).
pub const SIGN_REPORT_MIGRATION_SQL: &str = include_str!("../migrations/0802_sign_report.sql");

/// Regional Standard storage schema on the Drive tables: the item encryption mode, keys,
/// write reservations and envelope columns (S04-04). Applied after `0602_acl`, whose
/// sharing model it uses and does not repeat.
pub const STORAGE_MIGRATION_SQL: &str = include_str!("../migrations/0605_storage.sql");

/// Regional upload quarantine, parse job, outbox and audit chain schema (S04-05).
pub const QUARANTINE_AUDIT_MIGRATION_SQL: &str =
    include_str!("../migrations/0606_quarantine_audit.sql");

/// The restore fence and the record of applied revocation-ledger entries (S06-02
/// follow-up). Applied after `0606_quarantine_audit`; it extends the epoch guards of
/// `0605_storage`.
pub const RESTORE_FENCE_MIGRATION_SQL: &str =
    include_str!("../migrations/0607_restore_reconcile_fence.sql");

/// Preview tiles are collected with their document, and the scanner's outbox entries are
/// closed to the request and purge roles (S04-05 follow-up). Applied after
/// `0607_restore_reconcile_fence`.
pub const TILE_CLEANUP_MIGRATION_SQL: &str = include_str!("../migrations/0608_tile_cleanup.sql");

/// Sign-outs, device removals and membership changes survive a restore: the applied
/// identity ledger entries, the identity restore fence and its reconcile, and the Drive
/// restore generation (S06-02 follow-up). Applied after `0608_tile_cleanup`.
pub const IDENTITY_RESTORE_MIGRATION_SQL: &str =
    include_str!("../migrations/0609_identity_restore.sql");
/// `migrations/0610_identity_restore_fence.sql`: the database sets the identity restore
/// fence itself, only the reconcile lifts it, and the ledger is read from a checkpoint.
pub const IDENTITY_RESTORE_FENCE_MIGRATION_SQL: &str =
    include_str!("../migrations/0610_identity_restore_fence.sql");

/// Regional collaboration rooms, WAL changes, receipts, checkpoints, outbox, peer
/// high-water marks, restore-fence gating, and genesis published-original gate (S05-02).
pub const COLLAB_LOG_MIGRATION_SQL: &str = include_str!("../migrations/0803_collab_log.sql");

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
/// `0501_collab_genesis` -> `0601_drive` -> `0602_acl` -> `0603_share_hardening` ->
/// `0301_drive_blob_grants` -> `0802_sign_report` -> `0604_share_audit_regions` ->
/// `0605_storage` -> `0606_quarantine_audit` -> `0607_restore_reconcile_fence` ->
/// `0608_tile_cleanup` -> `0609_identity_restore` -> `0610_identity_restore_fence` ->
/// `0611_search_templates` -> `0612_comments_mentions` -> `0803_collab_log` ->
/// `0804_sharing_limits` -> `0803_sign` -> `0804_fields` -> `0613_pdf_exports` ->
/// `0613_history` -> `0614_history_audit` -> `0805_provider` -> `0806_automation` ->
/// `0807_integrations` -> `0901_history_guard` -> `0902_agent_grants` -> `0903_regional_live` ->
/// `0904_live_history` -> `0905_member_tenure` -> `0906_regional_auth_bindings` ->
/// `0907_regional_binding_restore` -> `0908_identity_restore_scope` ->
/// `0909_regional_removal_lock` -> `0910_regional_membership` ->
/// `0911_regional_org_revocation` -> `0912_workspace_member_tenure` ->
/// `0913_signout_receipts` -> `0914_regional_drive_history`.
/// The storage migrations come last: they change the Drive and gateway tables, so they
/// run after `0301_drive_blob_grants`. `0501_collab_genesis` keeps the slot after
/// `0402_devices` it took when collab landed (it touches no Drive table); every migration
/// added from now on is appended, never inserted.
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
        id: "0501_collab_genesis",
        sql: COLLAB_GENESIS_MIGRATION_SQL,
    },
    Migration {
        id: "0601_drive",
        sql: DRIVE_MIGRATION_SQL,
    },
    Migration {
        id: "0602_acl",
        sql: ACL_MIGRATION_SQL,
    },
    Migration {
        id: "0603_share_hardening",
        sql: SHARE_HARDENING_MIGRATION_SQL,
    },
    Migration {
        id: "0301_drive_blob_grants",
        sql: DRIVE_BLOB_GRANTS_MIGRATION_SQL,
    },
    Migration {
        id: "0802_sign_report",
        sql: SIGN_REPORT_MIGRATION_SQL,
    },
    // Needs `drive_audit_events` from `0301_drive_blob_grants`.
    Migration {
        id: "0604_share_audit_regions",
        sql: SHARE_AUDIT_REGIONS_MIGRATION_SQL,
    },
    Migration {
        id: "0605_storage",
        sql: STORAGE_MIGRATION_SQL,
    },
    Migration {
        id: "0606_quarantine_audit",
        sql: QUARANTINE_AUDIT_MIGRATION_SQL,
    },
    Migration {
        id: "0607_restore_reconcile_fence",
        sql: RESTORE_FENCE_MIGRATION_SQL,
    },
    Migration {
        id: "0608_tile_cleanup",
        sql: TILE_CLEANUP_MIGRATION_SQL,
    },
    Migration {
        id: "0609_identity_restore",
        sql: IDENTITY_RESTORE_MIGRATION_SQL,
    },
    Migration {
        id: "0610_identity_restore_fence",
        sql: IDENTITY_RESTORE_FENCE_MIGRATION_SQL,
    },
    // S06-03 search chunks and bilingual templates gallery (numbered 0611 to stay after
    // 0606..0610).
    Migration {
        id: "0611_search_templates",
        sql: SEARCH_TEMPLATES_MIGRATION_SQL,
    },
    Migration {
        id: "0612_comments_mentions",
        sql: include_str!("../migrations/0612_comments_mentions.sql"),
    },
    // S05-02 collaboration rooms, WAL, receipts, checkpoints, outbox, and genesis source gate.
    Migration {
        id: "0803_collab_log",
        sql: COLLAB_LOG_MIGRATION_SQL,
    },
    Migration {
        id: "0804_sharing_limits",
        sql: include_str!("../migrations/0804_sharing_limits.sql"),
    },
    Migration {
        id: "0803_sign",
        sql: include_str!("../migrations/0803_sign.sql"),
    },
    Migration {
        id: "0804_fields",
        sql: include_str!("../migrations/0804_fields.sql"),
    },
    Migration {
        id: "0613_pdf_exports",
        sql: include_str!("../migrations/0613_pdf_exports.sql"),
    },
    Migration {
        id: "0613_history",
        sql: include_str!("../migrations/0613_history.sql"),
    },
    Migration {
        id: "0614_history_audit",
        sql: include_str!("../migrations/0614_history_audit.sql"),
    },
    Migration {
        id: "0805_provider",
        sql: include_str!("../migrations/0805_provider.sql"),
    },
    Migration {
        id: "0806_automation",
        sql: include_str!("../migrations/0806_automation.sql"),
    },
    Migration {
        id: "0807_integrations",
        sql: include_str!("../migrations/0807_integrations.sql"),
    },
    Migration {
        id: "0901_history_guard",
        sql: include_str!("../migrations/0901_history_guard.sql"),
    },
    Migration {
        id: "0902_agent_grants",
        sql: include_str!("../migrations/0902_agent_grants.sql"),
    },
    Migration {
        id: "0903_regional_live",
        sql: include_str!("../migrations/0903_regional_live.sql"),
    },
    Migration {
        id: "0904_live_history",
        sql: include_str!("../migrations/0904_live_history.sql"),
    },
    Migration {
        id: "0905_member_tenure",
        sql: include_str!("../migrations/0905_member_tenure.sql"),
    },
    Migration {
        id: "0906_regional_auth_bindings",
        sql: include_str!("../migrations/0906_regional_auth_bindings.sql"),
    },
    Migration {
        id: "0907_regional_binding_restore",
        sql: include_str!("../migrations/0907_regional_binding_restore.sql"),
    },
    Migration {
        id: "0908_identity_restore_scope",
        sql: include_str!("../migrations/0908_identity_restore_scope.sql"),
    },
    Migration {
        id: "0909_regional_removal_lock",
        sql: include_str!("../migrations/0909_regional_removal_lock.sql"),
    },
    Migration {
        id: "0910_regional_membership",
        sql: include_str!("../migrations/0910_regional_membership.sql"),
    },
    Migration {
        id: "0911_regional_org_revocation",
        sql: include_str!("../migrations/0911_regional_org_revocation.sql"),
    },
    Migration {
        id: "0912_workspace_member_tenure",
        sql: include_str!("../migrations/0912_workspace_member_tenure.sql"),
    },
    Migration {
        id: "0913_signout_receipts",
        sql: include_str!("../migrations/0913_signout_receipts.sql"),
    },
    Migration {
        id: "0914_regional_drive_history",
        sql: include_str!("../migrations/0914_regional_drive_history.sql"),
    },
];

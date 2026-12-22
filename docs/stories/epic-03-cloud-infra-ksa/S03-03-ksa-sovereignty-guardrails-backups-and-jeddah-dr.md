# S03-03 — Saudi residency enforcement, encrypted backups and Jeddah recovery

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** Backups come first and are needed before anyone can share: a database backup every night kept outside the database provider, and a monthly restore test that opens a restored document.

## Metadata

| Epic | Priority | Owner | Estimate | Dependencies |
|---|---|---|---|---|
| 3 · Cloud infrastructure | P0 | SRE, security and database operations | 6–9 engineering days plus provider qualification | S00-02/03, S03-02 synthetic stack |

**Status** Implementation plan. [Design](../../system-design/03-cloud-infra-ksa-system-design.md) · [Saudi controls](../../spec/01-ksa-me-residency-compliance.md)

## User/Ops Story

As the operator of a Saudi workspace I can prove where every copy lives and recover a complete workspace in Jeddah after losing Riyadh, without restoring obsolete access or exporting data for troubleshooting.

## Affected Files/Configs

- `crates/maktab-server/src/{config/residency.rs,storage/ksa_s3.rs,backup/{manifest,checkpoint}.rs}`
- `deploy/cranl/{policy/me.toml,Dockerfile.backup,backup/{dump.sh,base.sh,receive-wal.sh,verify.sh,restore.sh},schedules.toml}`
- `tests/residency/{inventory,drift}.rs`, `tests/dr/jeddah.sh`, `.github/workflows/residency.yml`

## Concrete Technical Design

### Admission and continuous enforcement

Maintain a signed inventory of resource IDs, service purpose, operator, physical city, account, endpoint, certificate name, approved addresses, evidence digest and expiration. Require proof of storage, TLS path, control-plane copies, support access and deletion policy. [CranL S3 documentation](https://docs.cranl.com/platform/storage.html) alone cannot establish bucket location. Require separate Riyadh and Jeddah resources. A single Pro bucket cannot satisfy both.

```rust
// Policy sketch. The validated output is the only input to the BlobStore factory.
fn admit_me(plan: &Plan, inventory: &SignedInventory) -> Result<KsaPlane, Denied> {
    inventory.verify_signature_and_expiry()?;
    plan.require_exact_host("me.maktab.hamzalabs.dev")?;
    plan.require_driver(Driver::KsaS3)?;
    plan.require_complete_purpose_set()?;
    for dependency in plan.all_dependencies() {
        let record = inventory.exact_match(dependency)?;
        record.require_country(Country::SaudiArabia)?;
        record.require_city_for(dependency.purpose, plan.active_site)?;
        record.require_private_or_approved_domestic_route()?;
    }
    KsaPlane::seal(plan, inventory)
}
```

1. Check fully rendered config, inherited environment, failover clients and IaC plans in CI. Repeat at startup, on reload and before connections. Reject unknown or duplicate fields, unapproved DNS/CNAME/IPs, redirects, credential-bearing URLs, public object domains, proxy overrides, R2 of **any** jurisdiction and foreign fallback collectors. Pin validated resolution at connect with TLS 1.3 hostname validation. Enforce default-deny network policy outside the process. Recheck every 60 s and on evidence expiry, drain stale pools and close affected paths.
2. Cover PostgreSQL, Arabic FTS, managed snapshots, WAL, S3, tiles, signed PDFs, attachments, queues, Redis, KMS, audit, logs, support, crash reports, state files, notification and signing processors. Restrict Jeddah writes to recovery identities until signed promotion. Authorize domestic-only local SSO/Nafath/SAML for full identity coverage. The separately disclosed consumer login through `auth.hamzalabs.dev` occurs in the browser outside this strict profile. Never relax the workspace allowlist for it.
3. Keep `protect_database` enabled. [Dashboard deletion](https://docs.cranl.com/platform/databases.html) and `cranl db delete` can permanently remove the source. Limit human access, require dual review, never depend on API grace or provider PITR. Use independent backup account, write-only producer, read-only verifier, separate restore identity and dual-control retention administrator.

### Automated recovery sets

Build the dedicated backup image from a pinned PostgreSQL client image with Bash, verified CA roots, a compatible database major and a small regional `backupctl` utility. Run as unprivileged UID with read-only root and memory-only scratch. Restrict backup credentials to this app. [CranL Cron](https://docs.cranl.com/platform/schedules.html) runs shell commands inside its container. Configure these UTC schedules and read them back after deployment.

| Schedule | Command | Intent |
|---|---|---|
| `15 1 * * *` | `/ops/dump.sh` | Logical dump and matching object inventory |
| `30 2 * * 0` | `/ops/base.sh` | Weekly physical base in WAL mode |
| `* * * * *` | `/ops/verify.sh --lag` | Check receiver, replication, timeline continuity and latest common checkpoint |
| `10 * * * *` | `/ops/verify.sh --catalog` | Validate signed manifests, key access, retention and object samples |

```bash
# dump.sh contract, executed under an exclusive expiring backup lease
set -euo pipefail
umask 077
run="$(backupctl begin --site riyadh-1 --target jeddah-1)"
trap 'backupctl abandon-uncommitted "$run"' EXIT
snapshot="$(backupctl snapshot-id "$run")"
pg_dump --format=custom --no-password --snapshot="$snapshot" |
  backupctl encrypt-upload --run "$run" --kind logical
backupctl copy-inventory --run "$run" --snapshot "$snapshot"
backupctl verify-remote --run "$run"
backupctl commit-manifest --run "$run"
```

`backupctl` is proposed project tooling. A long-lived coordinator holds a read-only exported PostgreSQL snapshot until both readers finish. Use a dedicated full-backup role verified against RLS row counts, a private service file and protected passfile. Sanitize subprocess diagnostics before any platform capture. Do not place DSNs in arguments. Read immutable references in the same snapshot, retain objects through backup completion and copy missing versions. Include schema, extensions, role definitions without passwords, preserved files, CRDT snapshots/tails, signing evidence and audit roots. Never spool plaintext.

Encrypt streams in authenticated chunks with fresh AES-256-GCM data keys, unique nonces and run/type/sequence context. Use KSA KMS with independent Jeddah unwrap capability for backups **and** underlying object keys. Retain key versions through holds. Keep KEKs inside their HSMs. Sign a write-once manifest including artifact digests, sizes, key versions, inventory root, timestamps, schema and restore mode. Read back and verify before marking usable. Failed uploads have no valid manifest. Retain 35 daily dumps, six weekly bases and their required WAL subject to approved holds and minimization.

**Physical recovery mode** requires demonstrated replication privileges, matching cluster system ID, timeline and base backup. Run `receive-wal.sh` continuously as a supervised stream with bounded encrypted spool and remote durability tracking. Cron checks it and schedules a verified physical base. Monitor retained WAL and slot disk growth. Never silently drop required segments. Use a durable object-copy outbox and a synthetic transaction marker every 10 s. Record the latest replayable marker with all referenced objects, keys and audit evidence present. [Physical WAL replay](https://www.postgresql.org/docs/current/continuous-archiving.html) cannot start from `pg_dump`. If unavailable, label the plane dump-only and require a qualified domestic alternative for minute-level recovery.

### Recovery procedure

1. Declare incident and start clock. Freeze ingress, fence old writers at network and credential layers, pause outbound delivery and signing. Require independent proof of fencing before promotion.
2. Choose a signed, complete restore set. In isolated `jeddah-1` validate keys and manifests. Restore a fresh database using `pg_restore --exit-on-error` plus reviewed roles or restore the matching physical base and replay contiguous WAL to the consistent target. Never combine the two strategies.
3. Verify all referenced objects and audit chains. Apply the independently replicated security ledger for revocations, erasures and holds. Invalidate sessions and grants, advance deployment fence, rebuild empty presence, reconcile outbox idempotency and in-flight provider signatures. Uncertain access or signing state remains blocked.
4. Validate tenant isolation, Arabic search, byte-identical originals, CRDT replay, revision-aware signed PDF and certificate verification, then synthetic edit/read. Switch domestic ingress only after approval. Measure through successful user-path probes. Fail back by reverse replication, fresh fence, reconciliation and controlled routing. Keep the previous site isolated until rebuilt.

## TDD & Chaos/DR Test Plan

- Start with failing fixtures for an EU R2 endpoint, hidden proxy, missing category, expired evidence, foreign backup alias, address drift and control-plane export. Expect rejection before any data-bearing connection.
- Simulate interrupted dump, overlapping Cron, corrupt tag, missing object, missing WAL segment, unavailable primary KMS and full spool. Only complete independently decryptable sets qualify. Page if newest verified logical recovery point exceeds 26 h.
- Quarterly isolate Riyadh in a synthetic drill including dashboard-loss simulation without deleting production resources. Inject a revoked share, held agreement, deleted user and duplicate notification. Verify no access resurrection, loss of hold or duplicate delivery.
- Record RPO as fault time minus latest jointly recoverable marker, RTO as fault to successful routed read and write. MVP publishes measured results only. Growth must meet ≤5 min/≤60 min and Enterprise ≤1 min/≤30 min. Alert at half the RPO budget, declare breach at the limit and suspend tier promotion until a passing drill.

### Shared release checks

Start with failing tests. Run Rust checks only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzz and CodeQL. Use synthetic fixtures and keep Saudi drill evidence domestic. Check Arabic RTL with mixed digits and harakat plus English LTR for all user-facing states.

Require all eight platform checks in the release manifest. Enforce DGA domestic trust for regulated Saudi signing, isolated single-file Shara2e7/Rosoom activation, external signing without the `cms 0.2.3` vulnerable RSA builder, no Fly GCC or unverified AWS Bahrain/UAE, native-only `tracing-appender` dependency in Wathaeq/Jadawel, Nosos `c478dc8` and Rosoom `85cd614` pins with external fonts, RFC 8252 verified links/loopback or `dev.hamzalabs.maktab:/auth/callback`, and Wathaeq bounded tiles, streaming scans and revision-aware signature checks.

## Tracing & File Logging

Record `residency.deny`, `backup.commit`, `wal.lag` and `dr.promote` with policy version, opaque run ID, durations, byte counts and reason codes. Keep an independent Jeddah alert when the scheduler stops. Use `tracing` with `request_id`, `region` and applicable regional opaque `tenant_id`, `workspace_id`, `doc_id`, `actor_id` and `op_id`. Native processes write encrypted-volume JSON files under `MAKTAB_LOG_DIR`, mode 0600, rotating daily or at 64 MiB with seven-day diagnostic retention. Keep Saudi files and alerts in KSA. Exclude PII, IPs, paths, plaintext, credentials, passwords, OTPs, tokens, capabilities and Vault keys. Test redaction with canaries, rotation and full disk. Keep mandatory audit events separately hash-chained and immutable for at least 12 months under approved retention. Block audited changes if evidence cannot be durably recorded.

## Acceptance Criteria

- [ ] CI, startup and runtime deny every foreign dependency and unverified city, including indirect routes. No R2 in the Saudi deployment.
- [ ] Cron and continuous receiver evidence distinguish logical-only and physical recovery. An independent operator restores without Riyadh credentials.
- [ ] Dated quarterly drill proves complete workspace, signature, audit and access consistency, measured objectives and safe failback.
- [ ] Domestic evidence, retention, incident alerts and shared checks pass before admitting the advertised tier.

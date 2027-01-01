<img src="assets/logo.svg" alt="Maktab logo" width="64" height="64">

# Maktab Platform (`maktab.hamzalabs.dev`)

> Unified Arabic-first, bilingual (RTL/LTR), Rust-powered productivity, collaboration, and e-signature platform across **Web (WASM)**, **Desktop (Windows/macOS/Linux)**, and **Mobile (iOS/Android)** — uniting **Wathaeq** (PDF), **Nosos** (Docs), **Jadawel** (Sheets), **Shara2e7** (Slides), **Rosoom** (Diagrams), **Maktab Sign / توقيع** (DocuSign parity), and **Bareed** email integration.

## License

Maktab's first-party source code in this repository is licensed under the [Mozilla Public License 2.0](LICENSE) (SPDX identifier `MPL-2.0`). This covers the server, shared libraries, web, desktop and mobile clients, workers and development tools. Third-party code and assets, including bundled fonts, retain their own licenses and notices.

## Documentation Structure

- [`docs/spec/`](docs/spec/) — Frozen architecture, KSA/`me.` sovereignty & compliance, and Office Collab + DocuSign parity specifications.
- [`docs/system-design/`](docs/system-design/) — Detailed system design documents across all 8 platform epics.
- [`docs/stories/`](docs/stories/) — One standalone, TDD-ready implementation plan file per user story (see [`docs/stories/INDEX.md`](docs/stories/INDEX.md)).
- [`docs/runbooks/`](docs/runbooks/) — Operational runbooks, including [`postgres-18-setup-and-migrations.md`](docs/runbooks/postgres-18-setup-and-migrations.md), [`neon-trial-branch.md`](docs/runbooks/neon-trial-branch.md) and [`r2-blob-gateway-dr-restore.md`](docs/runbooks/r2-blob-gateway-dr-restore.md), and the [guide for connecting agents](docs/runbooks/connected-agents-guide.md).
- [`crates/maktab-server/README.md`](crates/maktab-server/README.md) — Regional PostgreSQL setup, role model, and pooled (PgBouncer) vs direct connection guide.

## Locked Platform Stack (Architecture Freeze)

| Layer | Locked Choice |
|---|---|
| **Global Static Shell** | `app.maktab.hamzalabs.dev` (public preview) on **Cloudflare Workers (Static Assets)** — zero user data |
| **Regional Data Planes** | `me.maktab.hamzalabs.dev` (**100% KSA-resident**: Riyadh primary + Jeddah DR + KSA-local S3) · `eu.maktab.hamzalabs.dev` (Frankfurt + EU R2) · `us.maktab.hamzalabs.dev` (US East + R2) · future `ae.` |
| **MVP → Growth Cloud** | **CranL Pro/Enterprise** (portable Docker Rust `axum` + Managed Postgres + Redis) + **Cloudflare R2** (`eu.`/`us.`) + **KSA-local S3** (`me.`) → 1:1 portable to **OCI Riyadh/Jeddah / GCP Dammam / Azure UAE** for regulated enterprise |
| **Web Frontend** | **Leptos** native DOM UI (Arabic RTL/IME/a11y) + 5 lazy single-threaded Rust/WASM Web Workers + `OffscreenCanvas` |
| **Mobile Apps** | Unified native **SwiftUI (iOS)** + **Jetpack Compose (Android)** + **UniFFI** + dedicated C ABI / JNI RGBA pixel-lease bridge |
| **Desktop Suite** | 5 standalone **Slint 1.19.1** apps (`Wathaeq`, `Nosos`, `Jadawel`, `Shara2e7`, `Rosoom`) + optional `maktab-desktop-hub` via opt-in `cloud` Cargo feature |
| **Auth & Security** | **Hybrid Model C** (Envelope AES-256-GCM default + opt-in XChaCha20 Private Vault), Passkeys (`rpId = maktab.hamzalabs.dev`), host-only `__Host-` cookies, Native PKCE + 5m Ed25519 JWT + DPoP |
| **Real-Time Collab** | **Loro 1.21.1** behind trait (Yrs fallback), binary `maktab.collab.v1` WS, 4-part preservation manifest, Jadawel stable `RowId`/`ColId`, Nosos Suggesting/Track Changes |
| **Drive & Search** | **PostgreSQL** (RLS + `item_ancestors` closure table + Wathaeq Arabic normalizer + `pg_trgm`) + workspace-HMAC content-addressed blobs |
| **Maktab Sign (توقيع)** | `wathaeq-core` incremental **PAdES-B-T/B-LT**, GlobalSign DSS / SSL.com AATL (`eu.`/`us.`), **Saudi DGA + Nafath** (`me.`), **UAE TDRA + UAE Pass** (`ae.`), Bareed hash-bound badges |

## Rust workspace

Run Rust builds, tests, Clippy and dependency checks in GitHub Actions only. Format changed Rust sources with `rustfmt --edition 2021`.

1. Set `MAKTAB_LOG_DIR` to a region-local directory on native hosts. Call `maktab_telemetry::init_telemetry(maktab_telemetry::TelemetryConfig::from_env()?)?` once per process or browser worker. Native logs rotate daily as `maktab.YYYY-MM-DD.json`. WASM writes sanitized JSON to the browser console.
2. Deserialize `maktab_protocol::RegionConfig` at startup and propagate any error. For `me-ksa`, the scaffold pins `storage_url`, `backup_url` and `telemetry_url` to the exact paths `/storage`, `/backup` and `/telemetry` on `https://me.maktab.hamzalabs.dev`. These are provisional ingress routes. Deployment still needs to verify domestic infrastructure and reject redirects. The guard currently enforces Saudi residency only.
3. Attach `RequestContext::span()` to each request. Use static event names such as `tracing::info!(name: "document.open", "opened")`. The subscriber retains event names, levels, timestamps, correlation IDs, region and service. It discards free-form messages and other fields. Keep sensitive values in `SecretString` and never place plaintext in event names.

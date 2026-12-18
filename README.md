# Maktab Platform (`maktab.hamzalabs.dev`)

> Unified Arabic-first, bilingual (RTL/LTR), Rust-powered productivity, collaboration, and e-signature platform across **Web (WASM)**, **Desktop (Windows/macOS/Linux)**, and **Mobile (iOS/Android)** — uniting **Wathaeq** (PDF), **Nosos** (Docs), **Jadawel** (Sheets), **Shara2e7** (Slides), **Rosoom** (Diagrams), **Maktab Sign / توقيع** (DocuSign parity), and **Bareed** email integration.

## Documentation Structure

- [`docs/spec/`](docs/spec/) — Frozen architecture, KSA/`me.` sovereignty & compliance, and Office Collab + DocuSign parity specifications.
- [`docs/system-design/`](docs/system-design/) — Detailed system design documents across all 8 platform epics.
- [`docs/stories/`](docs/stories/) — One standalone, TDD-ready implementation plan file per user story (see [`docs/stories/INDEX.md`](docs/stories/INDEX.md)).

## Locked Platform Stack (Architecture Freeze)

| Layer | Locked Choice |
|---|---|
| **Global Static Shell** | `maktab.hamzalabs.dev` on **Cloudflare Workers (Static Assets)** — zero user data |
| **Regional Data Planes** | `me.maktab.hamzalabs.dev` (**100% KSA-resident**: Riyadh primary + Jeddah DR + KSA-local S3) · `eu.maktab.hamzalabs.dev` (Frankfurt + EU R2) · `us.maktab.hamzalabs.dev` (US East + R2) · future `ae.` |
| **MVP → Growth Cloud** | **CranL Pro/Enterprise** (portable Docker Rust `axum` + Managed Postgres + Redis) + **Cloudflare R2** (`eu.`/`us.`) + **KSA-local S3** (`me.`) → 1:1 portable to **OCI Riyadh/Jeddah / GCP Dammam / Azure UAE** for regulated enterprise |
| **Web Frontend** | **Leptos** native DOM UI (Arabic RTL/IME/a11y) + 5 lazy single-threaded Rust/WASM Web Workers + `OffscreenCanvas` |
| **Mobile Apps** | Unified native **SwiftUI (iOS)** + **Jetpack Compose (Android)** + **UniFFI** + dedicated C ABI / JNI RGBA pixel-lease bridge |
| **Desktop Suite** | 5 standalone **Slint 1.19.1** apps (`Wathaeq`, `Nosos`, `Jadawel`, `Shara2e7`, `Rosoom`) + optional `maktab-desktop-hub` via opt-in `cloud` Cargo feature |
| **Auth & Security** | **Hybrid Model C** (Envelope AES-256-GCM default + opt-in XChaCha20 Private Vault), Passkeys (`rpId = maktab.hamzalabs.dev`), host-only `__Host-` cookies, Native PKCE + 5m Ed25519 JWT + DPoP |
| **Real-Time Collab** | **Loro 1.21.1** behind trait (Yrs fallback), binary `maktab.collab.v1` WS, 4-part preservation manifest, Jadawel stable `RowId`/`ColId`, Nosos Suggesting/Track Changes |
| **Drive & Search** | **PostgreSQL** (RLS + `item_ancestors` closure table + Wathaeq Arabic normalizer + `pg_trgm`) + workspace-HMAC content-addressed blobs |
| **Maktab Sign (توقيع)** | `wathaeq-core` incremental **PAdES-B-T/B-LT**, GlobalSign DSS / SSL.com AATL (`eu.`/`us.`), **Saudi DGA + Nafath** (`me.`), **UAE TDRA + UAE Pass** (`ae.`), Bareed hash-bound badges |

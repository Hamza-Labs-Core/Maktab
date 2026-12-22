# 00 — Master Platform Specification (`maktab.hamzalabs.dev`)

> **Changed 2026-12-22.** Maktab offers document sharing, not a cloud drive. [Sharing only](03-sharing-only.md) wins wherever this page promises storage or file syncing.

**Status:** Architecture Freeze (Validated across 8 parallel Research Epics — Dec 2026)  
**Scope:** Unified Rust platform repository `Hamza-Labs-Core/Maktab` pulling the 5 verified Phase-2 desktop engines (`Wathaeq @ 8c2936d`, `Nosos @ c478dc8`, `Jadawel @ 12c0e94`, `Shara2e7 @ 2053a6d`, `Rosoom @ 85cd614`) + `Bareed @ 8d1dbb3` integration.

---

## 1. Repository & Crate Workspace Topology

```text
Maktab/
├── crates/
│   ├── maktab-protocol/      # Shared DTOs, CRDT wire framing (maktab.collab.v1), ACLs, Sign schemas (no_std/WASM-ready)
│   ├── maktab-crypto/        # Envelope AES-256-GCM, Private Vault XChaCha20/HPKE/Ed25519, JWT/DPoP, PAdES CMS/ASN.1
│   ├── maktab-collab/        # Local-first CRDT engine (Loro 1.21.1 behind trait; Yrs fallback) + 5-app format adapters
│   ├── maktab-sdk/           # Cross-platform Rust client SDK (Auth, Drive, Sharing, Collab, Sign, SQLite/IDB outbox)
│   ├── maktab-wasm/          # 5 lazily loaded WASM worker entrypoints + externalized font loader + canvas bridge
│   ├── maktab-server/        # Modular Rust axum server (API/Auth, WS Room Actors, Outbox, Sign Service, Sandboxed Worker)
│   ├── maktab-web/           # Leptos bilingual RTL/LTR DOM UI deployed to Cloudflare Workers (Static Assets)
│   ├── maktab-mobile-core/   # UniFFI mobile façade + dedicated C ABI / JNI premultiplied RGBA8 pixel-lease bridge
│   ├── maktab-desktop/       # OS keyring-core 4.2, RFC 8252 OAuth loopback/deep-link router, safe multi-file activation
│   ├── maktab-slint/         # Shared Slint 1.19.1 cloud UI components embedded behind `cloud` Cargo feature in 5 desktop apps
│   └── maktab-desktop-hub/   # Optional unified desktop launcher, account switcher, sync monitor & recent cloud drive
├── apps/
│   ├── ios/                  # Native SwiftUI + UIKit (Apple Pencil, VisionKit, CGImage/Metal, Keychain/Secure Enclave)
│   └── android/              # Native Jetpack Compose (Stylus, ML Kit, Bitmap/HardwareBuffer, BiometricPrompt/Keystore)
├── workers/
│   └── edge-gateway/         # Cloudflare Worker: Static Assets (maktab.hamzalabs.dev) + Signed R2 Blob Gateway (eu/us)
├── deploy/
│   ├── cranl/                # Dockerfiles + region configs (me. riyadh-1/jeddah-1, eu. germany-1, us. us-east-1)
│   └── enterprise-gcc/       # Terraform/Helm equivalents for OCI Riyadh+Jeddah, GCP Dammam, Azure UAE North
└── docs/
    ├── spec/                 # Frozen specifications (00–02)
    ├── system-design/        # 8 Epic System Design documents (01–08)
    └── stories/              # Standalone TDD implementation plan files per story
```

---

## 2. Regional Subdomain & Cloud Topology

| Subdomain | Hosting | Data Boundary & Storage |
|---|---|---|
| `maktab.hamzalabs.dev` | Cloudflare Workers (Static Assets) | Anonymous WASM/CSS/UI-font assets + region login router only — **zero user data** |
| `me.maktab.hamzalabs.dev` | **100% KSA**: CranL `riyadh-1`/`jeddah-1` → OCI Riyadh+Jeddah / GCP Dammam | **100% KSA-resident**: Postgres (Riyadh) + DR (Jeddah) + **KSA-local S3** (NEVER EU R2) + KSA KMS/logs + DGA/Nafath Sign |
| `eu.maktab.hamzalabs.dev` | CranL `germany-1` (Frankfurt) + EU Cloudflare R2 | EU Postgres + EU R2 ($0 egress via CF Worker R2 Gateway) + GlobalSign/SSL.com AATL Sign |
| `us.maktab.hamzalabs.dev` | CranL `us-east-1` + US Cloudflare R2 | US Postgres + US R2 + AATL Sign |
| `ae.maktab.hamzalabs.dev` *(Phase GCC)* | Azure UAE North / OCI Dubai+Abu Dhabi | 100% UAE-resident + TDRA / UAE Pass SOP2/SOP3 |

- **Primary SSO (`auth.hamzalabs.dev` — ALREADY LIVE):** Maktab integrates directly as an OIDC/OAuth 2.0 Relying Party with existing **`Hamza-Labs-Core/hamza-labs-auth`** (`issuer: https://auth.hamzalabs.dev`, `ES256` P-256 JWKS at `/.well-known/jwks.json`, Passkeys with `rpId = hamzalabs.dev`, Email+Password, Email OTP, PKCE `S256`, Device Code `/device_authorization` + `/activate`, `/token/introspect`, `/token/revoke`, claims `sub/iss/aud/exp/iat/auth_time/amr/sid`). Do NOT rebuild an IdP!
- **Multi-Issuer Enterprise / KSA Sovereign Override:** `maktab-server` supports per-organization OIDC / SAML / **Nafath** IdP bindings so regulated KSA enterprise/government workspaces on `me.maktab.hamzalabs.dev` can keep even identity assertions 100% KSA-resident without touching Cloudflare D1.
- **Host-Only Session Cookies:** `__Host-maktab_session` strictly scoped per regional host (never `.maktab.hamzalabs.dev` wildcard).
- **Immutable `home_region`:** Every workspace binds an immutable `home_region` at creation; share & sign links encode the regional subdomain directly (`me.maktab.hamzalabs.dev/sign/:id`).

---

## 3. Eight Mandatory Pre-Build Catches (Hard Invariants)

Every System Design & Story Plan MUST enforce all 8 catches validated during Phase 0 research:

1. **Saudi E-Sign Regulator is DGA (Not CST) + Domestic Infra:** 2024 Saudi implementing regulations (Art. 10/17) require domestic KSA infrastructure and DGA-licensed providers; foreign AATL alone does NOT satisfy Saudi statutory equivalence.
2. **Shara2e7 & Rosoom CLI 2nd Positional Arg Overwrites Files:** OS file-association integration MUST dispatch each file through an isolated activation path — never pass multiple selected files into a single CLI invocation.
3. **Avoid `cms 0.2.3`'s Vulnerable `rsa ^0.9.6` (`RUSTSEC-2023-0071`):** Construct PAdES CMS structures without the `rsa <0.10` private-key builder; production signing keys remain in external AATL/DGA HSM/CSC providers.
4. **Cloud Provider Advisories:** Do not depend on Fly.io GCC (consolidating to 6 non-GCC regions by Mar 2027) or AWS Bahrain/UAE until independently re-verified; use CranL `riyadh-1`/`jeddah-1`/`germany-1` for MVP and OCI/GCP/Azure for regulated enterprise GCC.
5. **`tracing-appender 0.2.6` → `symlink 0.1.0` WASM Compile Blocker:** Target-gate the `tracing-appender` dependency itself (`#[cfg(not(target_arch = "wasm32"))]`) in `wathaeq-core` and `jadawel-core`.
6. **Cross-Repo Pin Convergence & Font Externalization:** Align `nosos-text` (`c478dc8`) and `rosoom-render` (`85cd614`) across all 5 repos and externalize the 10.44 MiB (4.33 MiB Brotli-9) embedded TTF bundle into versioned on-demand font packs so WASM doesn't duplicate 4.13 MiB per engine.
7. **RFC 8252 Native OAuth Redirects:** Use Verified Universal Links (iOS), Verified App Links (Android), `http://127.0.0.1:<ephemeral>/oauth/callback` (Desktop), and `dev.hamzalabs.maktab:/auth/callback` fallback — never bare `maktab://` for OAuth tokens.
8. **Wathaeq Mobile RAM & Signature Verification:** Add bounded region-tile rendering (fixing 244 MiB 32 MP peaks), streaming multi-page scan assembly (fixing 458 MiB 10-page scans), and real revision-aware cryptographic verification (replacing `SignatureSummary.verified = false`).

---

## 4. Engineering Standards (Non-Negotiable Across All Epics)

- **TDD First:** Every story ships failing unit/integration/golden/security tests before implementation.
- **Trace Everywhere & Log to File:** Structured `tracing` spans (`request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region`, `op_id`) with file-backed rotating JSON logs on native/server (gated cleanly off `wasm32`) — strictly excluding plaintext content, passwords, OTPs, tokens, share capabilities, and Vault keys.
- **No Local `cargo`/`rustc` Enforcement Rule:** All CI verification runs in GitHub Actions (Linux/macOS/Windows + `wasm32` + `aarch64-apple-ios` + `aarch64-linux-android` + Clippy + `cargo-deny` + fuzz + CodeQL).
- **Arabic-First Bilingual Parity:** Every screen, email, error, PDF certificate, and keyboard shortcut supports Arabic (`dir="rtl"`, harakat, Arabic-Indic/ASCII digits, mixed bidi) and English (`dir="ltr"`) as first-class equals.
- **Unified PostgreSQL RLS GUC Namespace (`maktab.*`):** All regional PostgreSQL schemas and services share the single `maktab.*` transaction-local GUC namespace (`maktab.tenant_id`, `maktab.workspace_id`, `maktab.region`, bound via parameterized `pg_catalog.set_config(..., true)` alongside `search_path = 'pg_catalog, public'`). Platform-wide, runtime login roles are `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS` non-owners granted ONLY their single scoped service role (`WITH INHERIT FALSE, SET TRUE`) — any service or gateway requiring multiple service roles uses separate connection pools — and migrations are applied in the explicit ordered `MIGRATIONS` list in `maktab-server` (never lexical filename order).

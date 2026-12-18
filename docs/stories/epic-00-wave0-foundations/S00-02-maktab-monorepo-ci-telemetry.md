# S00-02 — Maktab Monorepo Scaffold, CI Matrix & Structured File Logging

- **Epic:** Epic 0 — Wave 0 Foundations & Feasibility Gates
- **Wave:** Wave 0
- **Priority:** P0
- **Estimated Effort:** 2–3 engineering days
- **Dependencies:** S00-01

## 1. Story Goal & User Value
Create the `Hamza-Labs-Core/Maktab` Rust workspace with shared `maktab-protocol`, `maktab-telemetry` (structured `tracing` + rotating file logging with PII/secret scrubbing), strict Clippy/deny/fmt/CodeQL GitHub Actions CI, and region-residency lint checks so all 8 epics can build in parallel safely.

## 2. Affected Repos & Files
- `F:\Code\Repos\Maktab\Cargo.toml` (workspace root)
- `crates/maktab-protocol/` (WASM-compatible DTOs, region enums, error codes)
- `crates/maktab-telemetry/` (tracing subscriber, file rotation on native/server, console bridge on WASM, secret/PII redaction layer)
- `.github/workflows/ci.yml` (Linux/macOS/Windows, `wasm32-unknown-unknown`, `cargo-deny`, `clippy -D warnings`, CodeQL)

## 3. Technical Design
- **`HomeRegion` enum (`maktab-protocol`):** `MeKsa` (`me.maktab.hamzalabs.dev`), `Eu` (`eu.maktab.hamzalabs.dev`), `Us` (`us.maktab.hamzalabs.dev`), `Ae` (`ae.maktab.hamzalabs.dev`).
- **Telemetry Contract (`maktab-telemetry`):**
  - Mandatory span fields: `request_id`, `region`, `tenant_id`, `workspace_id`, `doc_id`, `actor_id`.
  - Redaction filter guaranteeing tokens, cookies, passwords, OTPs, share capabilities, Vault keys, and document plaintext are NEVER emitted to logs or traces.
  - Native/server builds write daily-rotated JSON logs to `MAKTAB_LOG_DIR`; WASM targets compile with zero filesystem dependencies.

## 4. TDD Test Plan (Write First)
- Unit tests asserting `SecretString` / redacted fields never appear in serialized log output.
- Unit tests asserting `HomeRegion::MeKsa` config validator rejects any Cloudflare R2 or non-KSA endpoint URL at startup (fail-closed!).
- CI check verifying workspace compiles for native + `wasm32-unknown-unknown` with zero warnings.

## 5. Acceptance Criteria
- [ ] Workspace CI green across Linux, macOS, Windows, `wasm32`, `cargo-deny`, and CodeQL.
- [ ] Residency startup guard rejects misconfigured non-KSA storage/backup/telemetry URLs for `MeKsa`.
- [ ] All crates share one unified `tracing` + file-logging initialization contract.

# Wave 0 Validation Spikes — Results & Go/No-Go Decisions (`S00-03`)

- **Story:** [S00-03 — Validation Spikes](../stories/epic-00-wave0-foundations/S00-03-wave0-validation-spikes.md)
- **Workflow:** `.github/workflows/spikes.yml`
- **Measured CI Run:** GitHub Actions run `50261775044` on commit `f0331c4` (`ubuntu-latest` + `macos-latest`, Rust stable, Apple Swift `6.3.3`, Android NDK `aarch64-linux-android`).

---

## Spike 1 — CRDT 500k-Cell Jadawel Benchmark (`Loro 1.21.1` vs `Yrs 0.28.2`)

- **Harness:** `spikes/crdt-bench/`
- **Workload:** 5,000 rows × 100 columns = 500,000 sparse cells (mixed numbers, formulas, Arabic RTL strings, English strings), cold snapshot load, isolated-process Linux `VmHWM` peak native RSS, `wasm32-wasip1` Node WASI linear memory (`core::arch::wasm32::memory_size::<0>() * 64 KiB`), `wasm32-unknown-unknown` browser-target check (`--cfg getrandom_backend="wasm_js"`), and 1,000 concurrent row-insert + cell-edit replica convergence check.

| Metric | Loro `1.21.1` | Yrs `0.28.2` | Observation |
|---|---|---|---|
| Native build (500k cells) | 1,719 ms | **1,229 ms** | Yrs ~28% faster initial bulk insert |
| Snapshot size (native / WASM) | **15,249,830 B (14.54 MiB)** / **15,059,498 B (14.36 MiB)** | 21,898,566 B (20.88 MiB) | **Loro ~31% smaller** |
| Native cold load (500k cells) | **642 ms** | 720 ms | **Loro ~11% faster** |
| Peak Native RSS (`VmHWM`) | 341,084 KiB (333.1 MiB) | **334,052 KiB (326.2 MiB)** | Virtual tie (~2.1% delta) |
| WASM binary (raw / gzip) | 4,512,359 B (4.30 MiB) / 1,312,861 B (**1.25 MiB gz**) | **724,071 B (0.69 MiB)** / **210,550 B (205.6 KiB gz)** | **Yrs 6.2× smaller `.wasm`** |
| WASM build (500k cells) | 2,715 ms | **1,267 ms** | Yrs ~53% faster |
| WASM cold load (500k cells) | **599 ms** | 730 ms | **Loro ~18% faster** |
| WASM linear memory (`memory.size`) | 280,896 KiB (274.3 MiB) | **257,920 KiB (251.9 MiB)** | Within ~8.9% |
| `wasm32-unknown-unknown` check | **PASS** | **PASS** | Both compile cleanly for browser |
| 1,000 concurrent ops convergence | **PASS** (`665e20eafe5a37b7`, 8 ms native / 39 ms WASM) | **PASS** (`665e20eafe5a37b7`, 2 ms native / 5 ms WASM) | Exact identical canonical hash across both engines |

### Explicit Go/No-Go Decision (Spike 1)
- **GO with `Loro 1.21.1` behind the `CollabEngine` trait** as the primary Wave 1/2 engine: Loro delivers ~31% smaller snapshots, 11–18% faster cold loads on 500k-cell workbooks, virtually identical native RSS (333 vs 326 MiB) and WASM linear memory (274 vs 252 MiB), and provides native `MovableList`, `Tree`, and rich-text/time-travel primitives required by Nosos Track Changes, Shara2e7, and Rosoom.
- **Mandatory Wave 1 Guardrail discovered by this spike:** Because unstripped `loro.wasm.gz` is **1.25 MiB** (vs 205.6 KiB for Yrs), `maktab-collab` **MUST** remain lazy-loaded inside the dedicated collaboration worker (never bundled into the `≤750 KiB` anonymous launcher) and compiled with `opt-level = "z"`, `lto = true`, `strip = true`, and `wasm-opt -Oz` so every app's total cold-document transfer stays comfortably inside the `≤4 MiB` budget. Retaining `CollabEngine` keeps Yrs `0.28.2` available as an explicit fallback if WASM transfer budgets ever regress.

---

## Spike 2 — Swift 6 Strict Concurrency UniFFI & Android 16 KiB Alignment

- **Harness:** `spikes/uniffi-swift6/` (`uniffi v0.31.2`, Apple Swift `6.3.3`, Android NDK `aarch64-linux-android` clang).
- **Surface:** `MobileDocumentHandle` (`#[derive(uniffi::Object)]`), `TileRect`/`TileLease` (`#[derive(uniffi::Record)]`), `MobileSpikeError` (`#[derive(uniffi::Error)]`), `ProgressObserver` (`#[uniffi::export(with_foreign)]`), sync `lease_tile`, and `async fn render_tile_async`.

| Gate | Measured Result | Notes |
|---|---|---|
| Rust unit tests & `clippy -D warnings` | **PASS** (1/1) | Enforces 4 MP tile budget and closed-handle rejection |
| macOS Path A: Direct `-swift-version 6 -strict-concurrency=complete` | **PASS** (`DIRECT_SWIFT6_EXIT_CODE=0`) | Generated `maktab_mobile_spike.swift` (41,628 B) + `Swift6Consumer.swift` compiled cleanly with zero errors under Swift 6.3.3 |
| macOS Path B: Swift 5 UniFFI bridge + Swift 6 `actor` façade | **PASS** (`SWIFT6_ACTOR_FACADE_STATUS=PASS`) | `@preconcurrency import MaktabMobileSpikeFFI` + `actor MaktabSwift6ActorFacade` compiled cleanly |
| Android `aarch64-linux-android` ELF `LOAD` alignment (`readelf -lW`) | **PASS** (4/4 `LOAD` segments = `0x4000` / 16,384 B) | Built with `-C link-arg=-Wl,-z,max-page-size=16384` |

### Explicit Go/No-Go Decision (Spike 2)
- **GO with `uniffi >= 0.31.2` under Swift 6 strict concurrency** (no post-codegen patching needed for sync objects, async methods, or foreign sync observers). Still wrap FFI calls inside a thin Swift `actor` façade in `S02-03` for lifecycle/cancellation isolation and to insulate against future `async` foreign-trait regressions.
- **GO on Android 16 KiB page-size compliance:** pin `-C link-arg=-Wl,-z,max-page-size=16384` and enforce the `readelf -lW` `0x4000` assertion in `S02-04` CI.

---

## Spike 3 — CranL `riyadh-1` & `germany-1` Operational Spike

- **Harness:** `spikes/cranl-ops/`
- **CI Loopback Verification (`cranl-ops-drill`):** **PASS** (2/2 tests, `clippy -D warnings` clean):
  - `loopback_binary_ws_idle_ping_and_burst_drops_zero_frames`: 3 idle `Ping`/`Pong` cycles + 250 sequenced `maktab.collab.v1` 36-byte framed binary messages -> `0` dropped frames, 100% byte-identical echo.
  - `encrypted_backup_roundtrip_and_tamper_or_region_mismatch_fails_closed`: fresh CSPRNG 96-bit nonces via `OsRng`, region-bound AAD (`region=me-ksa;target=jeddah-1`), exact round-trip, cross-region AAD rejection, and single-bit ciphertext tamper rejection.
- **Live Cluster Gate Status:** **Harness Ready — Pending Live CranL Staging Provisioning (`riyadh-1`, `germany-1`, `jeddah-1`).**
- **Live Runbook (execute before Wave 3 `S03-02` production cutover):**
  1. Deploy echo/collab WS target behind CranL proxy in `riyadh-1` and `germany-1` (4 GB DDR5 RAM tier).
  2. Run 10-minute idle + 10s heartbeat + 1,000-frame burst gate:
     ```bash
     cargo run --manifest-path spikes/cranl-ops/Cargo.toml --release -- \
       --url wss://<region-staging-host>/ws --idle-cycles 60 --ping-secs 10 --burst-frames 1000
     ```
     Require `dropped_frames == 0` and `pongs_received == 60`.
  3. Enable `protect_database`, run `pg_dump` -> `seal_backup` (region AAD `region=me-ksa;target=jeddah-1`) -> upload to `jeddah-1` domestic S3 -> restore into disposable Postgres and verify row hashes.

---

## Spike 4 — AATL & KSA Regulated Signing Procurement Discovery

- **Status:** **Tracking Open — External Commercial Vendor Accounts Required (Non-blocking for `S08-01` / `S08-02` core PAdES engineering).**
- **Engineering Decoupling:** Pure-Rust incremental PAdES writer & bilingual appearances (`S08-01`, tracked in `Hamza-Labs-Core/Wathaeq`) uses external DER CMS embedding and synthetic trust roots so Wave 1/2 PDF signing development proceeds without waiting on commercial vendor onboarding.
- **Vendor Validation Checklist (required before `S08-05` production enablement):**
  - [ ] **GlobalSign DSS** trial: obtain sample PAdES-B-T / PAdES-B-LT PDF, verify green checkmark in Adobe Acrobat + clean pass in EU DSS baseline validator.
  - [ ] **SSL.com eSigner (CSC v2)** trial: obtain sample PAdES-B-T / PAdES-B-LT PDF, verify in Adobe Acrobat + EU DSS.
  - [ ] **Saudi DGA-licensed TSP & Nafath partner discovery:** confirm domestic KSA HSM/TSA custody and Nafath Level-of-Assurance binding for `me.maktab.hamzalabs.dev` regulated tier (AATL alone does NOT satisfy Saudi regulated e-signature requirements).

# Wave 0 Validation Spikes — Results & Go/No-Go Decisions (`S00-03`)

- **Story:** [S00-03 — Validation Spikes](../stories/epic-00-wave0-foundations/S00-03-wave0-validation-spikes.md)
- **Workflow:** `.github/workflows/spikes.yml`
- **Status:** Pending initial CI run measurements (to be populated from `.github/workflows/spikes.yml` before merge).

---

## Spike 1 — CRDT 500k-Cell Jadawel Benchmark (`Loro` vs `Yrs`)

- **Harness:** `spikes/crdt-bench/`
- **Workload:** 5,000 rows × 100 columns = 500,000 sparse cells (mixed numbers, formulas, Arabic RTL strings, English strings), cold snapshot load, isolated-process Linux `VmHWM` peak native RSS, `wasm32-wasip1` Node WASI linear memory (`memory_size::<0>() * 64 KiB`), `wasm32-unknown-unknown` browser-target check, and 1,000 concurrent row-insert + cell-edit replica convergence check.

| Metric | Loro (`1.x`) | Yrs (`0.28.x`) | Notes |
|---|---|---|---|
| Native build (500k cells) | _TBD from CI_ | _TBD from CI_ | |
| Snapshot size (bytes) | _TBD from CI_ | _TBD from CI_ | |
| Native cold load (ms) | _TBD from CI_ | _TBD from CI_ | |
| Peak Native RSS (`VmHWM`) | _TBD from CI_ | _TBD from CI_ | Isolated subprocess per engine |
| WASM binary (raw / gzip) | _TBD from CI_ | _TBD from CI_ | Single-engine `wasm32-wasip1` release |
| WASM cold load (ms) | _TBD from CI_ | _TBD from CI_ | Node `node:wasi` |
| WASM linear memory (`memory.size`) | _TBD from CI_ | _TBD from CI_ | After 500k-cell build + cold load |
| 1,000 concurrent ops convergence | _TBD from CI_ | _TBD from CI_ | Exact canonical FNV-1a hash equality |

- **Decision:** _TBD from CI measurements (default `Loro` behind `CollabEngine` trait unless Yrs outperforms on both RSS and WASM linear memory)._

---

## Spike 2 — Swift 6 Strict Concurrency UniFFI & Android 16 KiB Alignment

- **Harness:** `spikes/uniffi-swift6/`
- **Surface:** `MobileDocumentHandle` (`#[derive(uniffi::Object)]`), `TileRect`/`TileLease` (`#[derive(uniffi::Record)]`), `MobileSpikeError` (`#[derive(uniffi::Error)]`), `ProgressObserver` (`#[uniffi::export(with_foreign)]`), sync `lease_tile`, and `async fn render_tile_async`.

| Gate | Outcome | Notes |
|---|---|---|
| macOS Path A: Direct `-swift-version 6 -strict-concurrency=complete` | _TBD from CI_ | Records whether raw UniFFI 0.31 generated Swift compiles directly under Swift 6 |
| macOS Path B: Swift 5 UniFFI bridge + Swift 6 `actor` façade | _TBD from CI_ | Required fallback gate (`@preconcurrency import` + `actor MaktabSwift6ActorFacade`) |
| Android `aarch64-linux-android` ELF `LOAD` alignment (`readelf -l`) | _TBD from CI_ | Must report `0x4000` (16,384 bytes) for every `LOAD` segment |

- **Decision:** _TBD from CI measurements._

---

## Spike 3 — CranL `riyadh-1` & `germany-1` Operational Spike

- **Harness:** `spikes/cranl-ops/`
- **CI Loopback Verification:** Local binary WebSocket idle + `Ping`/`Pong` heartbeat + 250-frame `maktab.collab.v1` 36-byte header burst (0 dropped frames) and AES-256-GCM region-AAD-bound backup seal/restore + tamper & cross-region AAD rejection tests.
- **Live Cluster Status:** **Harness Ready — Pending Live CranL Credentials (`riyadh-1`, `germany-1`, `jeddah-1`).**
- **Live Runbook (execute once CranL staging apps are provisioned):**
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

- **Status:** **Tracking Open — External Commercial Vendor Accounts Required.**
- **Engineering Prerequisite:** Pure-Rust incremental PAdES writer + bilingual appearances (`S08-01`) is decoupled from live vendor credentials via external DER CMS embedding and synthetic trust roots.
- **Vendor Validation Checklist (before Wave 4 / `S08-05` production enablement):**
  - [ ] **GlobalSign DSS** trial: obtain sample PAdES-B-T / PAdES-B-LT PDF, verify green checkmark in Adobe Acrobat + clean pass in EU DSS baseline validator.
  - [ ] **SSL.com eSigner (CSC v2)** trial: obtain sample PAdES-B-T / PAdES-B-LT PDF, verify in Adobe Acrobat + EU DSS.
  - [ ] **Saudi DGA-licensed TSP & Nafath partner discovery:** confirm domestic KSA HSM/TSA custody and Nafath Level-of-Assurance binding for `me.maktab.hamzalabs.dev` regulated tier (AATL alone does NOT satisfy Saudi regulated e-signature requirements).

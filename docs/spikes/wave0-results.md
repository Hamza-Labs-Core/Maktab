# Wave 0 Validation Spikes — Results & Go/No-Go Decisions (`S00-03`)

- **Story:** [S00-03 — Validation Spikes](../stories/epic-00-wave0-foundations/S00-03-wave0-validation-spikes.md)
- **Workflow:** `.github/workflows/spikes.yml`
- **Status:** Sparse-grid CRDT benchmark (50,000 × 200 @ 5% density), strict Swift 6 gate, and `maktab.collab.v1` pipelined WS + `OsRng` AES-GCM drill measurements pending fresh CI run (will be populated with exact commit SHA and GitHub Actions run ID before merge).

---

## Spike 1 — CRDT 500k-Cell Sparse Jadawel Benchmark (`Loro =1.21.1` vs `Yrs =0.28.2`)

- **Harness:** `spikes/crdt-bench/` (pinned exact versions `loro = "=1.21.1"`, `yrs = "=0.28.2"`).
- **Workload:** 50,000 logical rows × 200 logical columns (10,000,000 logical grid coordinates) with 10 occupied sparse cells per row = **500,000 occupied cells (5.0% density)** covering numbers, formulas, Arabic RTL strings, and English strings; cold snapshot load; isolated-process Linux `VmHWM` peak native RSS; `wasm32-wasip1` Node WASI linear memory (`core::arch::wasm32::memory_size::<0>() * 64 KiB`); `wasm32-unknown-unknown` browser-target check; and 1,000 concurrent row-insert + cell-edit cross-engine convergence check (`550` rows, `600` cells, identical FNV-1a hash across both replicas AND across both engines).

| Metric (50,000×200 @ 5% sparse = 500k occupied cells) | Loro `=1.21.1` | Yrs `=0.28.2` | Observation |
|---|---|---|---|
| Native build (500k sparse cells) | _Pending fresh CI run_ | _Pending fresh CI run_ | |
| Snapshot size (native / WASM) | _Pending fresh CI run_ | _Pending fresh CI run_ | |
| Native cold load (500k sparse cells) | _Pending fresh CI run_ | _Pending fresh CI run_ | |
| Peak Native RSS (`VmHWM`) | _Pending fresh CI run_ | _Pending fresh CI run_ | Isolated subprocess per engine |
| WASM binary (raw / gzip) | _Pending fresh CI run_ | _Pending fresh CI run_ | Single-engine `wasm32-wasip1` release |
| WASM build (500k sparse cells) | _Pending fresh CI run_ | _Pending fresh CI run_ | Node `node:wasi` |
| WASM cold load (500k sparse cells) | _Pending fresh CI run_ | _Pending fresh CI run_ | Node `node:wasi` |
| WASM linear memory (`memory.size`) | _Pending fresh CI run_ | _Pending fresh CI run_ | After 500k-cell sparse build + cold load |
| `wasm32-unknown-unknown` check | _Pending fresh CI run_ | _Pending fresh CI run_ | |
| 1,000 concurrent ops cross-engine convergence | _Pending fresh CI run_ | _Pending fresh CI run_ | Asserts `550` rows, `600` cells, and equal Loro/Yrs hash |

### Preliminary Historical Reference (Dense 5,000×100 Run `50261775044` on `f0331c4`)
- On the earlier 100%-dense 5,000×100 workload (`f0331c4`), Loro `1.21.1` produced ~31% smaller snapshots (14.54 MiB vs 20.88 MiB) and faster cold loads (642 ms native / 599 ms WASM vs 720 ms / 730 ms), while `.wasm.gz` was 1.25 MiB vs 205.6 KiB for Yrs — confirming `maktab-collab` must stay lazy-loaded off the `≤750 KiB` anonymous launcher and compiled with `opt-level = "z"` + `wasm-opt -Oz`. Final Go/No-Go verdict will be finalized from the sparse 50,000×200 CI run above.

---

## Spike 2 — Swift 6 Strict Concurrency UniFFI (`=0.31.2`) & Android 16 KiB Alignment

- **Harness:** `spikes/uniffi-swift6/` (pinned `uniffi = "=0.31.2"`, Apple Swift `6.3.3`, Android NDK `aarch64-linux-android` clang).
- **Surface:** `MobileDocumentHandle` (`#[derive(uniffi::Object)]`), `TileRect`/`TileLease` (`#[derive(uniffi::Record)]`), `MobileSpikeError` (`#[derive(uniffi::Error)]`), `ProgressObserver` (`#[uniffi::export(with_foreign)]`), sync `lease_tile`, and `async fn render_tile_async`.

| Gate | Status | Notes |
|---|---|---|
| Rust unit tests & `clippy -D warnings` | _Pending fresh CI run_ | Enforces 4 MP tile budget and closed-handle rejection |
| macOS Path A: Direct `-swift-version 6 -strict-concurrency=complete` | _Pending fresh CI run_ | Hard CI gate (non-zero exit fails the job) |
| macOS Path B: Swift 5 UniFFI bridge + Swift 6 `actor` façade | _Pending fresh CI run_ | Verified alongside Path A |
| Android Rust `libmaktab_mobile_spike.so` ELF `LOAD` alignment (`readelf -lW`) | _Pending fresh CI run_ | Built with `-C link-arg=-Wl,-z,max-page-size=16384`; asserts `0x4000` for every `LOAD` segment |
| Android JNA `libjnidispatch.so` (`arm64-v8a`) 16 KiB alignment | **PENDING (`S02-04`)** | Combined Android 16 KiB sign-off remains **PENDING** until `S02-04` Gradle/NDK build pins JNA ≥ 5.15.0 and verifies `libjnidispatch.so` with `readelf -lW` alongside `libmaktab_mobile.so` |

---

## Spike 3 — CranL `riyadh-1` & `germany-1` Operational Spike

- **Harness:** `spikes/cranl-ops/`
- **CI Loopback Verification (`cranl-ops-drill`):** _Pending fresh CI run_ (tests `S05-02` 36-byte `maktab.collab.v1` wire fixture, subprotocol negotiation, pipelined 32-in-flight burst with intervening server pings, dropped-frame detection, and `OsRng` AES-256-GCM round-trip + ciphertext/tag/AAD tamper rejection).
- **Live Cluster Acceptance Status:** **OPEN / PENDING — Live CranL Staging Credentials Required (`riyadh-1`, `germany-1`, `jeddah-1`).**
- **Live Runbook & Required Measurements (must be completed and recorded before Wave 3 `S03-02` production cutover):**

| Measurement | `riyadh-1` (`me-ksa`) | `germany-1` (`eu`) | Pass Gate |
|---|---|---|---|
| Per-app 4 GB DDR5 RAM peak under 500k-cell load (`VmHWM` / cgroup `memory.peak`) | _Pending live deploy_ | _Pending live deploy_ | No OOM kill; headroom ≥ 1.5 GiB |
| 10-min idle + 10s heartbeat + 1,000-frame pipelined `maktab.collab.v1` WS burst | _Pending live deploy_ | _Pending live deploy_ | `dropped_frames == 0`, `pongs_received == 60` |
| Object storage p50 / p95 PUT & GET latency (1 MiB & 4 MiB chunks) | _Pending (`jeddah-1` domestic S3)_ | _Pending (`germany-1` S3 / EU R2)_ | Recorded p50/p95 ms; zero cross-region hops for `me-ksa` |
| `protect_database` + AES-256-GCM `pg_dump` backup & disposable restore drill | _Pending (`riyadh-1` -> `jeddah-1`)_ | _Pending (`germany-1`)_ | Exact restored row-hash match; tamper & wrong-AAD rejected |

1. Deploy `maktab-server` / echo WS target behind CranL proxy in `riyadh-1` and `germany-1` (4 GB DDR5 RAM tier) and capture cgroup `memory.peak` + `/proc/<pid>/status` `VmHWM` during 500k-cell workbook load.
2. Run the 10-minute idle + 10s heartbeat + 1,000-frame pipelined burst gate (`max_in_flight = 32`, subprotocol `maktab.collab.v1`):
   ```bash
   cargo run --manifest-path spikes/cranl-ops/Cargo.toml --release -- \
     --url wss://<region-staging-host>/ws --idle-cycles 60 --ping-secs 10 --burst-frames 1000 --max-in-flight 32
   ```
3. Benchmark 1 MiB and 4 MiB encrypted chunk PUT/GET p50/p95 latency from `riyadh-1` -> `jeddah-1` domestic S3 and `germany-1` -> EU storage.
4. Enable `protect_database`, run `pg_dump` -> `seal_backup` (region AAD `region=me-ksa;target=jeddah-1`) -> upload to `jeddah-1` domestic S3 -> restore into disposable Postgres and verify exact row hashes.

---

## Spike 4 — AATL & KSA Regulated Signing Procurement Discovery

- **Acceptance Status:** **OPEN / PENDING — External Commercial Vendor Accounts Required (Non-blocking for `S08-01` / `S08-02` core PAdES engineering).**
- **Engineering Decoupling:** Pure-Rust incremental PAdES writer & bilingual appearances (`S08-01`, tracked in `Hamza-Labs-Core/Wathaeq`) uses external DER CMS embedding and synthetic trust roots so Wave 1/2 PDF signing development proceeds without waiting on commercial vendor onboarding.
- **Vendor Validation Checklist (required before `S08-05` production enablement):**
  - [ ] **GlobalSign DSS** trial: obtain sample PAdES-B-T / PAdES-B-LT PDF, verify green checkmark in Adobe Acrobat + clean pass in EU DSS baseline validator.
  - [ ] **SSL.com eSigner (CSC v2)** trial: obtain sample PAdES-B-T / PAdES-B-LT PDF, verify in Adobe Acrobat + EU DSS.
  - [ ] **Saudi DGA-licensed TSP & Nafath partner discovery:** confirm domestic KSA HSM/TSA custody and Nafath Level-of-Assurance binding for `me.maktab.hamzalabs.dev` regulated tier (AATL alone does NOT satisfy Saudi regulated e-signature requirements).

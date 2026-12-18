# Wave 0 Validation Spikes — Results & Go/No-Go Decisions (`S00-03`)

- **Story:** [S00-03 — Validation Spikes](../stories/epic-00-wave0-foundations/S00-03-wave0-validation-spikes.md)
- **Workflow:** `.github/workflows/spikes.yml`
- **Measured CI Runs:**
  - Spikes 1 & 2 (`spikes/crdt-bench/`, `spikes/uniffi-swift6/`): GitHub Actions run `50265211015` (`CI` `50265211038`, `CodeQL` `50265211101`) on commit `2562d0bc413acdb32df4be378b8c36e7f5337bdd` (`13/13` checks green across `ubuntu-latest`, `macos-latest`, `windows-latest`, Rust stable, Apple Swift `6.3.3`, Android NDK `aarch64-linux-android`).
  - Spike 3 (`spikes/cranl-ops/` loopback drill): GitHub Actions run `50268782535` (`CI` `50268782556`, `CodeQL` `50268782785`) on commit `e75704406f1cd345c8df06953a8461afa0127e4b` (`13/13` checks green; `8/8` `cranl-ops-drill` tests passed).

---

## Spike 1 — CRDT 500k-Cell Sparse Jadawel Benchmark (`Loro =1.21.1` vs `Yrs =0.28.2`)

- **Harness:** `spikes/crdt-bench/` (exact pins `loro = "=1.21.1"`, `yrs = "=0.28.2"`; `5/5` unit & cross-engine convergence tests passed).
- **Workload:** 50,000 logical rows × 200 logical columns (10,000,000 logical grid coordinates) with 10 deterministic occupied sparse cells per row = **500,000 occupied cells (5.0% density)** covering numbers, formulas, Arabic RTL strings, and English strings; cold snapshot load; isolated-process Linux `VmHWM` peak native RSS; `wasm32-wasip1` Node WASI linear memory (`core::arch::wasm32::memory_size::<0>() * 64 KiB`, with strict `returnOnExit: true` exit-code propagation); `wasm32-unknown-unknown` browser-target check; and 1,000 concurrent row-insert + cell-edit cross-engine convergence check (`550` rows, `600` cells, identical FNV-1a hash across both replicas AND across both engines).

| Metric (50,000×200 @ 5.0% sparse = 500k occupied cells) | Loro `=1.21.1` | Yrs `=0.28.2` | Observation |
|---|---|---|---|
| Native build (500k sparse cells) | **1,518 ms** | 22,989 ms | **Loro 15.1× faster** on 50k-row sparse axis insertions |
| Snapshot size (native / WASM) | **18,674,673 B (17.81 MiB)** / **18,578,619 B (17.72 MiB)** | 22,811,581 B (21.75 MiB) | **Loro ~18% smaller** |
| Native cold load (500k sparse cells) | **582 ms** | 768 ms | **Loro ~24% faster** |
| Peak Native RSS (`VmHWM`) | 366,864 KiB (358.3 MiB) | **363,444 KiB (354.9 MiB)** | Virtual tie (<1.0% delta) |
| WASM binary (raw / gzip) | 4,533,034 B (4.32 MiB) / 1,326,390 B (**1.26 MiB gz**) | **727,447 B (0.69 MiB)** / **211,737 B (206.8 KiB gz)** | **Yrs 6.3× smaller `.wasm`** |
| WASM build (500k sparse cells) | **2,469 ms** | 14,120 ms | **Loro 5.7× faster** |
| WASM cold load (500k sparse cells) | **625 ms** | 754 ms | **Loro ~17% faster** |
| WASM linear memory (`memory.size`) | **291,712 KiB (284.9 MiB)** | 298,816 KiB (291.8 MiB) | **Loro ~2.4% lower WASM RAM** |
| `wasm32-unknown-unknown` browser check | **PASS** | **PASS** | Both compile cleanly with `--cfg getrandom_backend="wasm_js"` |
| 1,000 concurrent ops cross-engine convergence | **PASS** (`665e20eafe5a37b7`, 550 rows / 600 cells, 7 ms native / 28 ms WASM) | **PASS** (`665e20eafe5a37b7`, 550 rows / 600 cells, 2 ms native / 4 ms WASM) | Exact identical canonical hash asserted across both engines |

### Explicit Go/No-Go Decision (Spike 1)
- **GO with `Loro =1.21.1` behind the `CollabEngine` trait** as the primary Wave 1/2 collaboration engine: on a true 50,000-row 5%-sparse workbook, Loro beats Yrs on build speed (15.1× native / 5.7× WASM), cold load (24% faster native / 17% faster WASM), snapshot size (18% smaller), and WASM linear memory (284.9 vs 291.8 MiB), while matching native RSS within 1% and providing native `MovableList`, `Tree`, and rich-text/time-travel primitives for Nosos, Shara2e7, and Rosoom.
- **Mandatory Wave 1 Guardrail:** Because unstripped `loro.wasm.gz` is **1.26 MiB** (vs 206.8 KiB for Yrs), `maktab-collab` **MUST** remain lazy-loaded inside the dedicated collaboration Web Worker (never bundled into the `≤750 KiB` anonymous launcher) and compiled with `opt-level = "z"`, `lto = true`, `strip = true`, and `wasm-opt -Oz` so every app's total cold-document transfer stays within the `≤4 MiB` budget. Retaining `CollabEngine` preserves Yrs `=0.28.2` as a clean trait-level fallback if WASM transfer budgets ever regress.

---

## Spike 2 — Swift 6 Strict Concurrency UniFFI (`=0.31.2`) & Android 16 KiB Alignment

- **Harness:** `spikes/uniffi-swift6/` (pinned `uniffi = "=0.31.2"`, Apple Swift `6.3.3`, Android NDK `aarch64-linux-android` clang).
- **Surface:** `MobileDocumentHandle` (`#[derive(uniffi::Object)]`), `TileRect`/`TileLease` (`#[derive(uniffi::Record)]`), `MobileSpikeError` (`#[derive(uniffi::Error)]`), `ProgressObserver` (`#[uniffi::export(with_foreign)]`), sync `lease_tile`, and `async fn render_tile_async`.

| Gate | Measured Result (`2562d0b`, Run `50265211015`) | Notes |
|---|---|---|
| Rust unit tests & `clippy -D warnings` | **PASS** (1/1) | Enforces 4 MP tile budget and closed-handle rejection |
| macOS Path A: Direct `-swift-version 6 -strict-concurrency=complete` | **PASS** (`DIRECT_SWIFT6_EXIT_CODE=0`) | Generated `maktab_mobile_spike.swift` (41,628 B) + `Swift6Consumer.swift` compiled with zero errors under Swift 6.3.3; non-zero exit fails the CI job |
| macOS Path B: Swift 5 UniFFI bridge + Swift 6 `actor` façade | **PASS** (`SWIFT6_ACTOR_FACADE_STATUS=PASS`) | `@preconcurrency import MaktabMobileSpikeFFI` + `actor MaktabSwift6ActorFacade` compiled cleanly |
| Android Rust `libmaktab_mobile_spike.so` ELF `LOAD` alignment (`readelf -lW`) | **PASS** (4/4 `LOAD` segments = `0x4000` / 16,384 B) | Built with `-C link-arg=-Wl,-z,max-page-size=16384` |
| Android JNA `libjnidispatch.so` (`arm64-v8a`) 16 KiB alignment | **PENDING (`S02-04`)** | Combined Android 16 KiB sign-off remains **PENDING** until `S02-04` Gradle/NDK assembly pins JNA ≥ 5.15.0 and verifies `libjnidispatch.so` with `readelf -lW` alongside `libmaktab_mobile.so` |

### Explicit Go/No-Go Decision (Spike 2)
- **iOS Swift 6:** **GO with `uniffi = "=0.31.2"` directly under Swift 6 strict concurrency** (no post-codegen patching needed for sync objects, async methods, or foreign sync observers). Still wrap FFI calls inside a thin Swift `actor` façade in `S02-03` for lifecycle/cancellation isolation.
- **Android 16 KiB:** **PARTIAL GO (Rust `.so` verified; JNA pending `S02-04`).** Pin `-C link-arg=-Wl,-z,max-page-size=16384` and require both `libmaktab_mobile.so` and `libjnidispatch.so` to pass `readelf -lW` `0x4000` alignment in `S02-04` CI.

---

## Spike 3 — CranL `riyadh-1` & `germany-1` Operational Spike

- **Harness:** `spikes/cranl-ops/`
- **CI Loopback Verification (`cranl-ops-drill` on `e757044`, Run `50268782535`):** **PASS** (`8/8` tests, `clippy -D warnings`, and `CodeQL` `50268782785` clean):
  - `collab_v1_header_matches_independent_s05_02_byte_fixture`: verifies exact 36-byte `S05-02` wire layout (`MK`, v1, kind `0x04`, flags `0`, header_len `36`, `doc_id`, `epoch`, `seq`, `payload_len`) and rejects invalid magic/version.
  - `pipelined_ws_probe_negotiates_subprotocol_handles_server_pings_and_drops_zero`: negotiates `Sec-WebSocket-Protocol: maktab.collab.v1`, runs idle ping/pong + 250-frame pipelined burst (`max_in_flight = 32`) with intervening server `Ping` frames -> `0` dropped frames, 100% byte-identical payloads.
  - `pipelined_ws_probe_detects_dropped_frame`: proves dropping a single pipelined frame (`seq = 17`) fails the probe loudly.
  - `pipelined_ws_probe_times_out_despite_unsolicited_pongs_when_final_frame_dropped`: proves continuous unsolicited `Pong` control frames cannot postpone the absolute binary-progress deadline when the final frame is dropped.
  - `idle_phase_answers_server_ping_between_client_heartbeats`: proves a server `Ping` arriving mid-idle-sleep is answered immediately without resetting the client heartbeat timer.
  - `burst_mode_with_zero_idle_cycles_reports_delayed_binary_rtt`: proves per-sequence burst send timestamps report delayed binary echo RTTs in `max_rtt_ms` even when `idle_cycles == 0`.
  - `pipelined_ws_probe_rejects_premature_unsent_echo`: proves an echo for an unsent sequence fails immediately before updating `received`, releasing a semaphore permit, or advancing `progress_deadline`.
  - `encrypted_backup_roundtrip_and_ciphertext_tag_and_region_tamper_fail_closed`: verifies fresh `OsRng` 96-bit nonces across seals, region-bound AAD (`region=me-ksa;target=jeddah-1`), round-trip restore, cross-region AAD rejection, ciphertext body bit-flip (`sealed[12]`) rejection, and GCM authentication tag bit-flip (`sealed[last]`) rejection.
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

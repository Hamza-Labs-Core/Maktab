# S00-03 — Validation Spikes (Loro 500k-Cell Bench, Swift 6 UniFFI, CranL KSA + AATL Trial)

- **Epic:** Epic 0 — Wave 0 Foundations & Feasibility Gates
- **Wave:** Wave 0 (De-Risking Gate Before Wave 1/2 Production Commits)
- **Priority:** P0
- **Estimated Effort:** 4–5 engineering days (parallelizable)
- **Dependencies:** S00-02

## 1. Story Goal & User Value
Execute the four concrete P0 feasibility spikes identified during Phase 0 research so no irreversible architecture lock-in happens without measured data:
1. **CRDT 500k-cell Jadawel benchmark** (`Loro 1.21.1` vs `Yrs 0.28.2` native RSS, WASM linear memory, snapshot size, cold load).
2. **Swift 6 strict concurrency UniFFI spike** + Android 16 KiB page-size check for `libmaktab_mobile.so` + JNA.
3. **CranL `riyadh-1` & `germany-1` operational spike** (verify per-app 4 GB DDR5 RAM behavior, binary WebSocket idle/ping behavior behind CranL proxy, S3 bucket latency, and `protect_database` + encrypted backup job to `jeddah-1`).
4. **AATL & KSA Sign procurement spike** (obtain sample PAdES-B-T/B-LT signed PDFs from GlobalSign DSS & SSL.com eSigner, verify in Adobe Acrobat + EU DSS, and initiate Saudi DGA-licensed provider & Nafath partner discovery).

## 2. Affected Files
- `F:\Code\Repos\Maktab\spikes\crdt-bench\` (criterion/bench harness — CI-run)
- `F:\Code\Repos\Maktab\spikes\uniffi-swift6\`
- `F:\Code\Repos\Maktab\docs\spikes\wave0-results.md` (recorded measurements & go/no-go verdicts)

## 3. TDD & Benchmark Gates
- **CRDT Gate:** 500k-cell sparse workbook cold load, peak native RSS, WASM linear memory, and 1,000 concurrent row-insert/cell-edit convergence hash equality across Loro & Yrs; confirm Loro wins or cleanly switch trait impl to Yrs.
- **Mobile Gate:** Generated Swift bindings compile under Swift 6 strict concurrency checking (`-strict-concurrency=complete`); Android `.so` passes `readelf -l` 16 KiB `LOAD` alignment check.
- **CranL Gate:** 10-minute idle + burst binary WebSocket test across CranL proxy with 10s ping/pong heartbeats drops 0 frames; encrypted `pg_dump` restore drill passes.
- **Sign Gate:** Sample PAdES PDF passes Adobe Acrobat green-checkmark check and EU DSS baseline validation.

## 4. Acceptance Criteria
- [ ] All 4 spike verdicts documented with raw numbers in `docs/spikes/wave0-results.md`.
- [ ] Any fallback trigger (e.g., Yrs over Loro, Swift actor façade over async UniFFI) decided explicitly before Wave 1.

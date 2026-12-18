# S02-02 — Bounded region rendering and mobile memory budgets

## Metadata

- Epic 2 · Native Mobile · M1 · Proposed · P0
- Dependencies include S02-01 lease registry and S00-01 font convergence.
- [Mobile system design](../../system-design/02-mobile-native-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md)
- All paths and interfaces are planned work unless identified as existing evidence. Run builds and tests only in GitHub Actions and its attached device labs.

## User Story

**EN** — As a reader on a phone with limited memory, I want to zoom into a large Arabic document without losing my place or crashing.

**AR** — <span lang="ar" dir="rtl">بصفتي قارئًا أستخدم هاتفًا محدود الذاكرة، أريد تكبير مستند عربي كبير من دون أن أفقد موضعي أو يتوقف التطبيق.</span>

## Affected Crates/Files

- `crates/maktab-mobile-core/src/{budget,tiles,scheduler,pressure}.rs` and `src/adapters/{wathaeq,nosos,jadawel,shara2e7,rosoom}.rs`
- Planned upstream Wathaeq `wathaeq-render/src/{lib,region}.rs` and `wathaeq-core/src/limits.rs` plus upstream viewport adapters in `nosos-render`, `jadawel-render`, `shara2e7-render` and `rosoom-render`
- `apps/ios/Maktab/Viewer/TileViewport.swift` and `apps/android/app/src/main/java/dev/hamzalabs/maktab/viewer/TileViewport.kt`
- `crates/maktab-mobile-core/tests/{region_goldens,budget_stress}.rs` and device memory harnesses

## Concrete Technical Design

### 1. Reproduce the allocation problem

At Wathaeq 8c2936d, `wathaeq-core/src/limits.rs:99` permits 32 MP. `wathaeq-render/src/lib.rs:372–560` creates a full target, then copies the pixmap and may unpremultiply it. Two 32 MP RGBA buffers need 244.14 MiB. Use an allocation spy and a synthetic request to fail before allocating those buffers. Keep the existing desktop output contract intact.

### 2. Introduce region-aware dispatch

Rust `render_region_checked(doc, page, view, rect, cancel, budget, cache) -> Result<RegionReport>` returns a charged immutable premultiplied RGBA8 sRGB slab, visible rect and partial reasons. Validate scale, rotation, crop, finite extents and checked integer products. Compute full page geometry without a page-sized raster. Intersect half-open device rectangles with the page, expand by two charged pixels per side and translate by the negative expanded origin after applying page, scale and full-page rotation transforms. Clip, render locally and trim bleed. Preserve annotation, transparency, inversion and grayscale semantics. Do not run the straight-alpha encoder path.

Keep Wathaeq preflight for decoded bytes, Forms, masks, op count, nesting and inherited resources. Include off-tile reachable images and scratch in estimates. Bound before entering the interpreter because cancellation inside `render_into` is unavailable. Check cancellation before preflight, after interpretation, after rasterization and before publishing. Unsafe work yields explicit partial reasons or BudgetExceeded. Block incomplete review from Sign and never retry with a full raster.

Clip Nosos positioned runs after paragraph shaping. Build Jadawel display lists for visible cells plus merged and overflow neighbors. Preserve Shara2e7 preflight while translating into Rosoom `viewport_report`. Bound all intermediate effects and propagate partial reports consistently.

### 3. Schedule by visibility with a single governor

Swift `@MainActor TileViewport.update(rect:scale:rotation:)` and Kotlin `fun updateViewport(view: Viewport)` submit coalesced generations to serialized sessions. Prefer the visible center, edges, then one prefetch ring. Two render jobs maximum process-wide, one per thread-confined engine. Cache by scope, permission generation, immutable revision, surface ID, quantized zoom, rotation, device scale, theme, layers, font hash, tile edge and grid position. View generation prevents stale delivery. Invalidate affected tiles on dirty bounds and whole surfaces on uncertain layout. Reuse only equivalent keys.

| Whole-process allocation | Viewer MiB | Scanner MiB |
|---|---:|---:|
| Runtime and UI | 44 | 44 |
| Model, source, SDK and fonts | 36 | 12 |
| Rust tiles, including pinned and ready | 32 | 0 |
| Native copies and GPU | 24 | 8 |
| Decode and scratch | 24 | 88 |
| Queues, log and I/O | 4 | 4 |
| Reserve | 16 | 24 |
| Total | 180 | 180 |

`Budget.try_reserve(kind, actualBytes) -> Permit` precedes every allocation. Measure OS baseline and reduce new admissions on unexpected growth. One 512×512 tight tile is 1 MiB and 256×256 is 0.25 MiB, giving theoretical Rust maxima of 32 and 128. Charge padding, bleed, transient copies and texture lifetime. LRU eviction cannot refund a still-leased backing. iOS retains until provider callback. Android releases Rust after JNI unlock but retains bitmap budget until retirement. Drain the previous mode before changing budgets.

On memory warning or trim, stop prefetch, discard queued tickets, trim idle native pools, evict unpinned entries, switch to 256, lower zoom and serialize requests. If pressure persists return a retryable localized refusal. Backgrounding drops all display references and invalidates pending generations. Extension has no tile budget.

### Platform constraints for this story

- Bind every open to one source and one immutable account/workspace/region scope. Never invoke a multi-file CLI, including Shara2e7 and Rosoom. Enforce generation and role on every result. Restricted views use only transient regional watermarked tiles with no offline, print or export.
- Use existing public mobile PKCE S256 with state and nonce in the system browser. Accept only registered verified Universal Links / App Links or the policy-approved `dev.hamzalabs.maktab:/auth/callback` fallback. Reject bare `maktab://`. Keep tokens out of URLs. Use the domestic identity override for regulated KSA.
- For me-ksa use direct KSA ingress, Riyadh primary and Jeddah DR with domestic storage, KMS and logs. No R2, global user data, third-party analytics or cross-region fallback. Use approved CranL or qualified domestic infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
- Regulated Saudi signing requires Nafath and a domestic DGA-licensed provider. AATL alone is insufficient. Keep signing keys in external HSM/CSC. Exclude the `cms 0.2.3` private-key builder and `rsa <0.10` signing path. Require revision-aware verification, never infer trust from `SignatureSummary.verified`.
- Pin `nosos-text c478dc8` and `rosoom-render 85cd614` with versioned, hash-checked external font packs. Preserve Wathaeq region-only mobile rendering and streaming scan assembly. Gate the `tracing-appender` dependency itself off wasm32 in Wathaeq, Jadawel and shared telemetry.

## TDD Test Plan

Write each failing fixture before the corresponding implementation. Keep the failure evidence and passing rerun against the same fixture in CI.

1. **Unit and goldens** — Stitch tiled and small whole-page references for four rotations, crop offsets, fractional zoom, transparent masks, Arabic marks and boundary strokes. Require byte equality on deterministic fixtures. Fuzz huge geometry and nested resources. A 32 MP request must never allocate a page raster.
2. **Swift 6/Kotlin bridge** — Race viewport replacement with cancellation, memory warnings, Activity recreation and delayed CGDataProvider release. Verify only latest-generation tiles display and bitmap charges survive JNI release. Confirm partial status appears on both platforms.
3. **3–4 GB RAM stress** — On both device classes pan and zoom ten minutes through 32 MP pages, wide sheets and mixed-format reopen cycles. Pin cache entries, trigger pressure and switch to scanner and back. Record OS high-water, allocation and GPU ledgers. Require ≤180 MiB with no OOM, jetsam or negative permits.
4. **Arabic RTL/IME** — Compare harakat across seams, Latin IDs and Arabic-Indic values at both tile sizes. Toggle layout direction and marked-text overlay while panning. Assert logical selection and page positions remain stable.
5. **Extension jetsam** — Share a huge synthetic PDF while the host cache is full. Verify ≤20 MiB extension, zero renderer calls and no ready manifest on forced termination.

## Tracing & File Logging

Emit `region.preflight`, `tile.render`, `tile.evict`, `budget.reserve` and `budget.trim` with byte counts, pressure class, hit/miss and enumerated partial reasons. Exclude page content, viewport coordinates and document titles.

Use typed `tracing` spans with `skip_all` and an allowlist for opaque request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id, enums and bounded counters. Drop arbitrary strings and error payloads. No plaintext content, paths, credentials, OTPs, tokens, links, capabilities or Vault keys. Encrypt JSON records with authenticated per-file keys and unique nonces before writing to private, backup-excluded storage. Rotate daily or at 1 MiB, keep three files under quota. Extension uses an independent 64 KiB cap. Drop on key or disk failure without console fallback. Respect local persistence policy and keep me-ksa diagnostics domestic. Test raw files and decrypted records with seeded leaks, forced rotation, disk full and unavailable keys.

## Acceptance Criteria

- [ ] All five adapters render only bounded regions or report a visible, safe refusal. No whole-page fallback runs.
- [ ] Seam, alpha, rotation and cancellation goldens pass with both tile sizes. Stale generations never reappear.
- [ ] Measured peak remains ≤180 MiB foreground and ≤20 MiB extension. All committed memory is accounted through last lease.
- [ ] Pressure tests prove a pinned cache stalls safely and resumes after release. Incomplete output cannot authorize Sign.
- [ ] CI passes bilingual accessibility, residency, dependency and encrypted-log checks. Attach sanitized device peaks, build identifiers and failure-path evidence.

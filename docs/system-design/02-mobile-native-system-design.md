# Epic 2 — Maktab Mobile system design

**Status** — Proposed implementation plan for one native app per platform. M1 delivers bounded viewing across five engines, import, scanning, annotation and guided signing. M2 adds hardware presentation, editing and offline collaboration. All interface names below are proposals. Peak figures describe regression inputs or release limits, never measured results from this plan.

**Authority** — [Platform `1–4](../spec/00-master-platform-spec.md), [KSA residency `1–3](../spec/01-ksa-me-residency-compliance.md) and [collaboration and Sign parity](../spec/02-collab-and-docusign-parity.md). Wave 0 must settle pins and packs, telemetry, Swift bindings and JNA feasibility, and public client registration (S00-01 through S00-04). A failed feasibility gate blocks the affected release lane.

## 1. Execution and trust boundaries

| Owner | Responsibilities | Boundary |
|---|---|---|
| SwiftUI scenes with UIKit surfaces / Compose destinations with native Android views | Home, Drive, recent files, account and region, viewer, local overlay, comments, Sign, privacy and recovery | Main thread owns presentation, platform permissions, IME, biometric prompts and OS grants. Only immutable state snapshots return to the UI. |
| Native session coordinator | Bind region, lifecycle, display generation and cancellation to a window or activity | One process-wide memory governor across windows. New foreground session evicts inactive documents or denies admission. |
| `crates/maktab-mobile-core` | UniFFI object façade, capability registry, engine dispatcher, admission, scheduling and pixel export | iOS staticlib in XCFramework, Android cdylib `libmaktab_mobile.so`. No Slint, WebView document renderer or native widget references in Rust. |
| Engine workers | Wathaeq PDFs, Nosos documents, Jadawel workbooks, Shara2e7 slides, Rosoom diagrams | Dedicated owner per open engine, bounded queues, no network callbacks, macros, external resource fetch or arbitrary output paths. Jobs borrow only the selected document. |
| `maktab-sdk` with `maktab-protocol`, `maktab-crypto` and `maktab-collab` | Typed regional requests, eligibility, encrypted store, durable changes, provider and verification results | No SDK credentials in render workers or extension. Server enforces ACL, signature custody and regulated processing. |
| iOS Share Extension | Receive and stage bytes in an App Group inbox | Separate minimal target. No engine, SDK session, font registry, thumbnails, PDF generation or network. |

**Open sequence.** Files, SAF and share inputs each produce one read-only source capability. Copy under a byte quota into a protected, backup-excluded staging area, preserving the original. Verify type by bounded sniff plus parser validation. Reject unsupported, conflicting, oversized or truncated inputs with localized recovery. Never pass multiple paths to a CLI, especially Shara2e7 or Rosoom where argument two can overwrite a file. Rust owns a duplicated file descriptor or an opaque staged reader until close. A memory-only parser must reserve its entire input and working set before reading. A file descriptor alone cannot bound parser allocation. Derive an immutable revision, load the page index and visible tiles, then offer permitted actions.

**Isolation.** Keep untrusted bytes out of networking and logging APIs. An in-process Rust worker is a scheduling boundary only. For policies requiring process isolation use an isolated no-network service where available or an authorized home-region sandbox for eligible content. When unavailable, refuse that mode, including offline or Private Vault documents that cannot be uploaded. Never upload to bypass a local budget.

**Sharing.** Resolve `/s/:token` and `/sign/:env` directly at the bound region. Redeem single-use authority on user confirmation. Honor restricted/workspace/anyone, expiry, OTP, passcode and generation through the SDK. Owner, Editor, Commenter and Viewer are separate from Signer. A restricted view receives only ephemeral server-watermarked tiles. Block original fetch, print, export, local persistence, offline reuse and OS sharing. On permission loss, background lock or logout blank surfaces first, invalidate the session generation, cancel work, forget keys and release buffers when safe. Reauthorize before redisplay.

## 2. Commands, concurrency and failure model

```text
Mobile.open(SourceId, Scope, LimitsProfile) -> Session
Session.request(TileKey, generation, priority) -> JobId
Session.poll(maxEvents) -> [Ready(JobId, Ticket, TileMeta) | Partial | Error | Changed]
Session.cancel(JobId) / trim(level) / close()
Session.apply(EditBatch, baseRevision) -> Commit | Conflict
```

Only control records, bounded text windows, progress and typed error codes cross UniFFI. No pixel vectors, whole PDFs, native pointers or raw OS URLs. Register descriptor ownership on the platform bridge before `open`. Pin generator and runtime together. Check UniFFI checksums and a separate pixel ABI version before first open. Reject mismatches before exchanging data.

* iOS uses Swift 6 with complete checking. A dedicated actor with a serial background executor owns generated, possibly non-Sendable objects. Wrap synchronous generated calls inside isolation, adapt asynchronous results by polling a bounded Rust event queue and yielding only Sendable records. `@MainActor` owns view state. No broad concurrency suppression or foreign object crossing an await. Validate generation after suspension. Cancellation handlers enqueue cancellation by ID and discard late tickets.
* Android uses a lifecycle-bound ViewModel, a serialized session dispatcher, supervised workers and immutable StateFlow. UI collection stops offscreen. Close and release in finally blocks even on coroutine cancellation. Never cache `JNIEnv*` across threads. No engine lock held during a foreign call.
* Proposed bounds per session are 32 queued jobs and 16 completion records, with at most two active render jobs process-wide and one per non-thread-safe engine. Coalesce equal tile keys, prefer visible center, then edges, then one neighboring ring. Drop speculative requests first. Backpressure reliable changes without dropping commits. Apply cancellation before dispatch, between bounded stages and before publication. An uncancellable interpreter retains its permit until return.
* Translate errors to `Unsupported`, `PermissionLost`, `BudgetExceeded`, `Partial`, `Stale`, `Cancelled`, `KeyLocked`, `Offline` or `Internal`. Keep detailed foreign exceptions out of diagnostics. Prevent unwinding over FFI. Contain unwind-capable panics at entry and invalidate the affected session. Validate sizes before allocation even in abort builds. Release resources on every error edge.

## 3. Pixel ABI v1

```c
typedef struct {
    uint32_t version, struct_size, width, height, stride_bytes, format;
    uint64_t byte_len, lease_id;
    const uint8_t *data;
} MkPixelsV1;
int32_t mk_acquire_v1(uint64_t session, uint64_t ticket, MkPixelsV1 *out);
int32_t mk_discard_v1(uint64_t session, uint64_t ticket);
int32_t mk_release_v1(uint64_t lease_id);
```

The native shim validates ABI layout and supplies valid writable output storage. On failure clear the descriptor. Format 1 is top-left, row-major, **premultiplied RGBA8 sRGB** with bytes R,G,B,A and zero RGB when alpha is zero. Width and height are positive and at most the negotiated edge. Check `stride_bytes >= 4 × width`, checked `stride_bytes × height == byte_len`, allocation capacity, pointer validity on the producer side and zero padding. Convert straight alpha exactly once using `(c × a + 127) / 255` with wide intermediates. Native premultiplied output bypasses that conversion.

1. A permit covers the allocation. Rendering seals a stable immutable slab, then issues an opaque single-use ticket bound to session, revision, generation and tile. Unconsumed tickets expire or are discarded on queue drop, stale reply or close.
2. Atomic acquire consumes the ticket and registers a unique nonreused lease ID holding an independent strong reference. Reject wrong session, stale or duplicate acquire. Eviction drops cache ownership only. Account each backing once until every reader and cache reference is gone.
3. Release from any thread removes only that ID. Duplicate or unknown release returns a status. Closing revokes future acquisitions but leaves outstanding leases valid. Never recycle by timeout. A stalled consumer causes backpressure. Scrub reclaimed storage before cross-session reuse.

| Consumer | Transfer and final owner |
|---|---|
| iOS M1 | Provider retains a tiny lease box with ID and immutable bytes. Build `CGDataProvider` and `CGImage` using stride, sRGB, 8/32 bits, `byteOrder32Big` and `premultipliedLast`. Release directly on provider creation failure. After adoption only the provider release callback drops the box, including image failure, arbitrary-thread destruction and delayed layer disposal. |
| Android M1 | `nativeCopyTile(session,ticket,bitmap)` acquires inside JNI. Check mutable software sRGB premultiplied `ARGB_8888` and NDK `RGBA_8888`, dimensions, destination stride and capacity. Lock, copy visible row bytes, clear padding, unlock on every successful lock and release Rust lease in a scope guard. No Java byte array or integer-channel reinterpretation. Publish only after success. Retire the pooled bitmap after the last consumer. Where GPU lifetime cannot be proven, use a synchronous software surface blit or let the runtime reclaim it. |
| M2 | Metal uploads via bounded staging into an explicitly color-managed texture. Keep the source or staging owner until command completion. Android uses capability-checked `AHardwareBuffer` RGBA with supported CPU-write and GPU-sample usage. Respect actual stride, unlock with fence, wait before sampling and retire after consumer fence. Release native references on all paths. Charge GPU resources separately. Unsupported formats, lost devices or allocation denial fall back to M1 after safe retirement. |

## 4. Region rendering and memory admission

Evidence in the frozen Wathaeq tree at `8c2936d` — `wathaeq-core/src/limits.rs:99` allows 32,000,000 pixels. `wathaeq-render/src/lib.rs:372–560` builds a page-sized context, preflights, rasterizes and copies the pixmap before straight-alpha export. Two such RGBA buffers cost 244.14 MiB before scratch. Cropping afterwards fails the budget.

**Proposed** `render_region_checked(doc, page, view, deviceRect, cancel, budget, cache) -> RegionReport`. Compute the full rotated page geometry in checked wide coordinates independent of tile dimensions. Bound zoom, reject nonfinite or empty geometry and intersect half-open rectangles with the page. Use one shared device grid at each quantized zoom. For a gutter-expanded tile starting at (x,y), use `T(-x,-y) × R(full extent) × S × initial_transform`. Allocate only the local clipped raster plus a charged two-pixel bleed on each side, then trim to the exact visible size. Preserve crop boxes, rotation, annotation order, paper, inversion, grayscale, partial reasons and transparency. Reject effects requiring unbounded intermediate surfaces. Compare stitched output against small whole-page references including seams.

Retain preflight for inherited resources, decoded images, recursive Forms, masks, operation count, depth and decompression. Cache validated reports only by immutable revision, page and limit profile. The existing interpreter cannot be interrupted inside `render_into`. Bound reachable work and peak decode before entry, including off-tile images. If unsafe, return partial with explicit omitted-content state or refuse. Never authorize signing from an incomplete review. Use a worker-local cache with byte accounting and discard on document change.

| Other pinned source | Adapter to add |
|---|---|
| Nosos `c478dc8`, `nosos-render/src/lib.rs:224` | Clip positioned page runs to tile bounds, preserving whole-paragraph shaping and hit testing. |
| Jadawel `12c0e94`, `crates/jadawel-render/src/lib.rs:115` | Build visible display lists with frozen panes, merged spans and overflow neighbors, then translate and clip. |
| Shara2e7 `2053a6d`, `render/src/lib.rs:14` | Preserve slide preflight and pass tile-local translation with full slide scale into the Rosoom viewport. |
| Rosoom `85cd614`, `rosoom-render/src/lib.rs:299` | Wrap `viewport_report` with bounded transforms and propagate partial diagnostics. |

Key each tile by account/workspace scope, permission generation, document revision, surface ID, zoom bucket, rotation, device scale, tile edge and coordinates, theme, layer flags and font-pack hash. A viewport generation governs delivery separately so equivalent cached tiles survive a pan. Dirty rectangles invalidate affected intersections. Unknown geometry, font or layout changes invalidate the whole affected surface. Ink and remote cursors are transient overlays.

### Proposed accounting in MiB

| Charge | Viewer | Scanner |
|---|---:|---:|
| OS runtime, native UI and loaded code | 44 | 44 |
| Input, engine model, fonts, SDK and WAL | 36 | 12 |
| Unique Rust tiles, including pinned and ready | 32 | 0 |
| Platform surfaces, including GPU and copies | 24 | 8 |
| Active decode, render or scan scratch | 24 | 88 |
| I/O, logs and queues | 4 | 4 |
| Uncommitted headroom | 16 | 24 |
| **Whole foreground ceiling** | **180** | **180** |

512×512 costs 1 MiB, 256×256 costs 0.25 MiB at tight stride. A 32 MiB cache holds at most 32 or 128 such slabs respectively. Actual row padding, masks, scratch, allocator overhead and platform copies reduce those counts. Charge permits before allocation. Count live allocations after LRU eviction. Start with 256 on low-memory profiles, otherwise 512. Under pressure discard prefetch, evict unpinned LRU entries and native pools, reduce zoom or tile size, serialize work, then refuse or pause with retry. Do not switch modes until prior owners drain. Measure whole-process peaks alongside permits and reduce admission when baseline exceeds its allocation. M2 uses the same ceiling.

The iOS Share Extension has a separate **20 MiB** ceiling. Target 12 MiB runtime, 2 MiB provider overhead, 1 MiB streaming and encryption, 1 MiB metadata and logging, 4 MiB reserve. One attachment at a time in 64 KiB chunks. Stop cleanly on pressure. These are product limits, not OS guarantees.

## 5. Native shells and protected import

**iOS.** Use SwiftUI navigation and localized accessibility actions, a UIKit scroll/zoom host with tiled layers, a text-input adapter and Pencil overlay. Keep layer mutation on MainActor. Coordinate Files reads under balanced security-scoped access. Copy during the coordinator's access window and close resources promptly. Use document export UI only for authorized explicit new copies. Save restoration IDs without URLs or tokens. Mask app-switcher snapshots and clear visible references at lock.

**Extension.** Request a file representation inside the provider callback. If only a whole in-memory attachment is offered, direct the user to Files. Stream to a random App Group `.part` file protected while locked, excluded from backup and encrypted in chunks with a provisioned inbox key. Enforce file count, per-file and aggregate disk quotas. Only after sync and close atomically publish a versioned ready manifest containing opaque IDs, ordered lengths and authenticated integrity data. Complete the extension request after publication. The main app claims by atomic rename, authenticates the batch and binds each item to an explicit account and destination under current policy. Deduplicate crash replay by batch/item ID. Sweep abandoned parts after a grace interval without touching active writers. Missing key, lock, source loss or disk failure publishes nothing.

**Android.** Compose hosts a lifecycle-aware viewport with native draw and stylus surfaces. Accept `ACTION_OPEN_DOCUMENT`, `ACTION_VIEW` and single or multiple send intents via ContentResolver. Validate each grant and URI, take persistable access only when offered and needed, release on removal. Duplicate the descriptor or stage sequential streams including pipes. Never resolve a filesystem path from a content URI. Use `ACTION_CREATE_DOCUMENT` for a separate, authorized export and report partial provider writes. Persist only opaque restoration handles. Cancel obsolete jobs on recreation and rerender the latest viewport.

**Bilingual interaction.** Mirror chrome and reading order using semantic start/end and native RTL layout. Keep page coordinates, canvas transforms and signature geometry physical. Localize all errors, consent, badges, privacy notices and accessibility actions. Use bidi isolation for mixed IDs and amounts. Support Arabic-Indic and ASCII digit entry without rewriting document text. Exercise VoiceOver, TalkBack, Dynamic Type, font scaling and hardware keyboards.

## 6. Capture, PDF creation and Sign

### Ink

Collect Pencil coalesced real touches, pressure, altitude and azimuth or Android stylus historical and current samples, pressure, tilt and tool type. Snapshot the inverse viewport transform at sample time, map to normalized unrotated page/field coordinates, reject nonfinite samples and cancel on target replacement. Suppress palm contacts and support eraser and undo. Draw a local overlay immediately. Fit bounded cubic Bézier segments incrementally, replacing predictions with real samples. Commit only actual points and final geometry once per stroke through a bounded UniFFI command. Persist approved appearance separately from signer authorization. Measure from actual hardware sample timestamp to first presented matching ink, including display wait. Require **p95 <25 ms** per supported Pencil and Android stylus reference device with scrolling/render pressure, verified by presentation traces and optical sampling.

### Camera to PDF

`wathaeq-core/src/pages.rs:2021–2052` decodes and retains inserted images. `writer.rs:232,425,511` models retained objects and compact output as a vector. Ten 12 MP RGBA frames alone cost about 458 MiB. Add a Wathaeq streaming writer using shared checked object numbering and PDF serialization, separate from the undoable page editor.

1. Enter scanner mode after viewer eviction. Check camera permission, capacity, image policy and scanner availability. Use [VisionKit page access](https://developer.apple.com/documentation/visionkit/vndocumentcamerascan/imageofpage(at:)) in per-page autorelease scopes and [ML Kit JPEG page URIs](https://developers.google.com/ml-kit/vision/doc-scanner/android) sequentially. Do not request a second complete PDF. SDK capture sessions may retain images. Profile capture too, limit Android batches and use controlled single-frame capture or file import if scanner retention cannot satisfy the ceiling. Disable unapproved third-party processing under regional policy.
2. Validate compressed length, pixel dimensions, orientation and color before decode. Stream compatible sanitized JPEG segments as DCTDecode XObjects with orientation in the page matrix. Strip identifying metadata. For other inputs use bounded subsampling, banded conversion and a single encoder. Reject inputs requiring a second unbudgeted frame. Keep only protected compressed spool files for reorder or retake.
3. Append one image, content stream and page dictionary at a time to a protected temporary sink. Reserve parent IDs up front, record checked byte offsets and page IDs under page and disk caps, drop all page resources, then acknowledge the next input. Compute offsets in logical PDF bytes. End with page tree, catalog, xref and trailer. Flush, validate bounded structure and page count, sync and atomically publish in app storage. Export separately. Cancellation, corrupt page or ENOSPC leaves no final artifact. Sweep orphaned staging on restart.

### Identity and authorization

Use [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252.html) external browser sessions, public `maktab-mobile`, PKCE S256, state, nonce and one-time code exchange. Match the S00-04 verified Universal Link and App Link `https://maktab.hamzalabs.dev/app/auth/callback` exactly with association files and signed app identities. The global host serves static association data only. Require on-device interception and no logging or forwarding of callback data. Where that cannot be guaranteed, use the separately registered `dev.hamzalabs.maktab:/auth/callback` only if policy permits or block login until a compliant redirect is registered. No bare `maktab://`, embedded browser, URL tokens or desktop loopback. Keep share and Sign routes separate.

Use existing `https://auth.hamzalabs.dev` with `hamzalabs.dev` passkey RP for default accounts. Validate issuer, ES256 JWKS, audience, expiry, nonce, session and assurance through the SDK. Regulated KSA uses only pinned domestic enterprise identity and approved callbacks. Distinguish issuer assertions from five-minute regional Ed25519 access JWTs bound to device DPoP. Keep access in memory, rotate refresh material in protected storage, revoke on logout. Bind API calls to the selected region and account. Never reuse a key across workspaces by accident.

Use [Face ID / Keychain access controls](https://developer.apple.com/documentation/localauthentication/accessing-keychain-items-with-face-id-or-touch-id) with device-only, current-enrollment protection and Secure Enclave P-256 proof keys. Use [BiometricPrompt with CryptoObject](https://developer.android.com/identity/sign-in/biometric-auth) and authentication-bound Android Keystore keys. Require hardware backing where policy mandates it. Separate session proof, data wrapping and explicit per-sign approval keys. On enrollment change, lockout, cancellation or missing hardware require recovery or reauthentication. Never accept a cached UI boolean as proof.

### Guided signing and verification

* Support no-account redemption, access code or OTP, approved IDV or national eID, bilingual consent, Start/Next/required-field validation, draw/type/upload PNG with alpha, Arabic stamp, decline, signed copy and separately sealed bilingual certificate. Render server field dependencies and payment or witness gates. Unsupported required steps block completion. Field placement belongs to web and desktop.
* Obtain current envelope, recipient, revision, SHA-256, intent, nonce and expiry from the regional service. Check complete review and current MFA. Bind the explicit biometric proof to that challenge. Submit once with idempotency ID. On timeout reconcile status before retry. Changed bytes, field locks, expiry or reassignment require a fresh review. Show server states Draft → Sent → Delivered → Finalizing → Completed and terminal Declined, Voided or Expired. Never finalize offline.
* Label ordinary authenticated OTP acceptance and organizational seals accurately. Regulated Saudi use requires Nafath, hash-bound consent, DGA-licensed domestic provider, domestic timestamping and PAdES-B-LT. EU/US use approved AATL and TSA, B-T advancing to B-LT and archival B-LTA. Future UAE requires TDRA and UAE Pass. Provider HSM/CSC retains document signing keys. Exclude `cms 0.2.3` private-key builder and `rsa <0.10` from that path.
* Replace reliance on `wathaeq-core/src/security.rs:4028` (`verified: false`) with shared PKI results per revision. Validate xref ancestry, exact ByteRange coverage excluding only signature contents, CMS digest/signature, chain, timestamp, revocation evidence and permitted incremental changes under DocMDP and FieldMDP. Bind results to bytes, revision and trust-policy version. Preserve earlier valid signatures while flagging later violations. Map trusted valid to Verified / موثّق, intact signature with unestablished trust to Signed / موقّع, integrity or forbidden change to Modified / تم التعديل, missing verification capability or evidence to Unavailable / تعذر التحقق. Distinguish unsigned explicitly. Never infer trust from appearance.

## 7. M2 editing and collaboration

**Text bridge.** Keep a bounded paragraph window keyed by revision, stable anchor, UTF-16 origin and UTF-8 byte origin. Native UIKit marked text and Compose composing ranges remain provisional. Build scalar boundary pairs in one pass and store extended grapheme stops separately. For `بَ😀A` the scalar pairs are `(0,0), (1,2), (2,4), (4,8), (5,9)`. Offset 3 splits a surrogate and must be rejected. Offset 1 splits the base and fatha and cannot be a committed caret. Maintain directional selection endpoints and bidi affinity. Resolve visual hit testing from shaped runs. Reject malformed ranges, resync stale windows and preserve exact code points. Commit one anchored transaction at composition end. Rebase remote changes outside the composition, pause overlapping ones and offer recovery on target deletion. Never send intermediate IME text to peers.

**Durability.** Use the SDK's per-account, region and workspace encrypted SQLite WAL store, including encrypted journal and temporary storage. Make committed mutation, peer sequence, operation ID, epoch, prior frontier, undo metadata and outbox row atomic before reporting Saved locally. Partition by document and immutable base. Keep locally pending status distinct from server acknowledgment. Replay same IDs after crash or lost ACK. Reconnect with fresh authorization, exchange frontiers on `maktab.collab.v1` using the shared 36-byte header codec, validate sizes and epoch, merge remote changes and prune acknowledged rows transactionally. Bound retries with jitter, stop on revocation. Stale epoch creates an authorized recovery branch retaining local data and original base. No forced overwrite or silent replay into a new epoch. Loro 1.21.1 sits behind CollabEngine with Yrs 0.28.2 gated by Wave 0, no mixing encoded updates. Resume on foreground without assuming guaranteed background execution.

**Preservation and parity.** Retain immutable original, CRDT, preservation manifest and native projection. Return original bytes when unchanged. Block destructive serialization and offer an explicit derivative when unsupported. Use per-peer selective undo. Enforce permission checks locally and at server apply.

| Surface | Stable anchor and operation |
|---|---|
| Nosos | StickyIndex, Editing / Suggesting / Viewing, attributed insert/delete/format suggestions, threaded replies and Editor/Owner individual or bulk decisions. Gate tracked OOXML saves on round-trip tests. |
| Jadawel | SheetId + RowId + ColId, bound references, merges, locks, filter views and concurrent formula candidates. Preserve both until resolved. |
| Shara2e7 / Rosoom | SlideId + ShapeId or PageId + NodeId/EdgeId. Separate committed transforms from 15–20 Hz transient ghosts. |
| Wathaeq | PageSlotId and normalized bounding box for annotation, pointer and selection. Lock signed fields and preserve revision bytes. |

Expose live avatars, platform, viewport and selection. Local pan exits Follow immediately. Presence expires and never enters WAL. Orphan removed anchors for manual reattachment. Mentions grant no access. Include resolve/reopen, mute, in-app events, named history, inline or side-by-side comparison and restore as a new head. Share through regional generation-checked policy. Authorized cross-app PDF export freezes a version via Wathaeq PdfBuilder under the same admission limits for Drive, viewer or Sign.

## 8. Residency, privacy and file logging

Pin immutable home_region before any data operation. Use TLS 1.3 and direct regional HTTPS/WSS with private, no-store authenticated responses. Reject cross-host redirects, regional fallback and authenticated edge caching. EU and US may use their own regional gateways. For me-ksa use only `me.maktab.hamzalabs.dev`, Riyadh primary, Jeddah DR, domestic S3, KMS, audit, telemetry, queues, previews, provider and backups. Keep global assets anonymous. No R2, foreign analytics, remote diagnostic SDK, non-KSA AI or cross-region fan-out for KSA. Use approved CranL regions or qualified OCI/GCP domestic deployments, future UAE on approved regional infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.

Default workspace data uses envelope AES-256-GCM. Private Vault uses client-held XChaCha20 wrapping per platform crypto contract and disallows incompatible server operations. Disable cloud backup and sensitive notification previews. Gate local caching, export, scanner, keyboard and sharing by organization policy. Where local persistence is prohibited, disable offline and persistent diagnostics for that scope and use approved domestic service-side logs only. Provide bilingual notice, consent receipts, correction, export and deletion subject to legal holds. Treat regulated rollout as dependent on the spec's counsel, residency and provider gates.

**Diagnostic pipeline.** Native events go through typed `maktab-telemetry` spans to `tracing` with `skip_all` and an allowlist. Emit request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id as scoped opaque aliases or absent markers, enum outcome, duration bucket, bytes and queue counts. Drop unregistered events, free-form messages, formatted errors, URLs, paths, names, content, pixel data, ink, identifiers in the clear, tokens, OTPs, passwords, capabilities and keys before serialization. No console fallback, sensitive exception reports or crash attachments.

Use bounded in-memory JSON serialization followed by authenticated encryption **before file writes**. Frame records with version, per-file key identifier and unique nonce counter. Generate a new wrapped data key per file, rotate daily or at 1 MiB, retain three files per active scope under a global quota. Extension uses a separate capped 64 KiB file and no persistent log if locked. Exclude backups, clear on authorized wipe and never export automatically. Drop on key loss, queue saturation or disk failure with a bounded volatile count. Hash-chained compliance events belong to the domestic service independently. Target-gate `tracing-appender` itself and native modules off wasm32 in telemetry, Wathaeq and Jadawel. Pin nosos-text c478dc8 and rosoom-render 85cd614, disable duplicate embedded fonts, verify versioned base Carlito and Noto Naskh Arabic packs and fetch hashed extended packs on demand.

## 9. CI, release evidence and delivery

GitHub Actions only. Preserve Linux, macOS, Windows, wasm32, Clippy, deny, fuzz and CodeQL gates. Pin tools and bindings in lockfiles. Publish sanitized measurements and ABI manifests with commit, device, OS, cold/warm state and fixture versions. No real user data in artifacts.

* macOS Xcode 26 builds device `aarch64-apple-ios` and simulator slices separately, packages XCFramework and checks generated Swift, app and extension under Swift 6 complete concurrency. Run XCTest, UI, ABI layout, sanitizer and archive/entitlement checks. Verify no renderer symbols in extension.
* Android compile/target API 36, pinned compatible Gradle toolchain, AGP ≥8.5.1 and NDK r28+ as alignment baselines. Build `aarch64-linux-android` plus supported simulator ABIs. Follow [Android page-size checks](https://developer.android.com/guide/practices/page-sizes) for every shipped native dependency including JNA. Inspect ELF LOAD alignment ≥0x4000 and offset congruence, bundle configuration PAGE_ALIGNMENT_16K and `zipalign -c -P 16 -v 4` on generated APKs. Exercise install, load, control calls and [bitmap locking](https://developer.android.com/ndk/reference/group/bitmap) on confirmed 16384 and 4096 byte page systems. No hardcoded 4096 in mmap logic.
* Release gates use physical 3 and 4 GB RAM devices and real extension hosts. Record iOS physical footprint and memory high-water, Android RSS/PSS, native and graphics usage, allocation peaks and OS termination reports. Correlate dirty/shared accounting without double counting. Fail above 180 MiB foreground or 20 MiB extension, on jetsam, OOM, leaks, stale pixels, untrusted verified badges, missing bilingual parity or plaintext leakage. Test tiny and 32 MP pages, ten-page scans, low disk, revocation, malformed inputs, IME replay and reconnect. Check ≤45 MiB stripped mobile binary and ≤80 MiB initial download per delivered variant per S00-01.
* Roll out behind independent region-render, capture, Sign, M2 editing and GPU flags. Disable unsafe functionality on regression. Retain read-only safe viewing and protected pending edits. Never fall back to unbounded raster, unverified signing or a downgraded store.

### Story sequence

1. [S02-01 — Control and pixel ownership](../stories/epic-02-mobile/S02-01-mobile-core-uniffi-and-pixel-lease-bridge.md)
2. [S02-02 — Region rendering and budgets](../stories/epic-02-mobile/S02-02-bounded-region-tiling-and-mobile-budgets.md)
3. [S02-03 — iOS and Share Extension](../stories/epic-02-mobile/S02-03-ios-swiftui-viewer-files-and-share-extension.md)
4. [S02-04 — Android and packaging](../stories/epic-02-mobile/S02-04-android-compose-viewer-saf-and-16kb-ci.md)
5. [S02-05 — Ink, scan and Sign](../stories/epic-02-mobile/S02-05-stylus-ink-camera-scanner-and-biometric-sign.md)
6. [S02-06 — M2 editing and collaboration](../stories/epic-02-mobile/S02-06-mobile-m2-arabic-editing-and-offline-collab.md)

The two shell stories can proceed together after the core and budget contracts. Capture and M2 consume both shells. M2 signing interactions depend on the reviewed Sign states. Each story specifies tests to write before implementation.

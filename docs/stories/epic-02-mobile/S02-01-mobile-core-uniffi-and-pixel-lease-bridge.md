# S02-01 — UniFFI control and pixel leases

## Metadata

- Epic 2 · Native Mobile · M1 · Proposed · P0
- Dependencies include S00-01 pins, S00-02 telemetry, S00-03 Swift 6 and JNA decisions, and S00-04 mobile client registration.
- [Mobile system design](../../system-design/02-mobile-native-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md)
- All paths and interfaces are planned work unless identified as existing evidence. Run builds and tests only in GitHub Actions and its attached device labs.

## User Story

**EN** — As a reader, I want the same page colors on iOS and Android and safe cancellation when I switch files quickly.

**AR** — <span lang="ar" dir="rtl">بصفتي قارئًا، أريد أن تظهر ألوان الصفحة نفسها على آيفون وأندرويد وأن يتوقف عرض الملف السابق بأمان عند التنقل السريع بين الملفات.</span>

## Affected Crates/Files

- `crates/maktab-mobile-core/{Cargo.toml,uniffi.toml,src/lib.rs,src/session.rs,src/pixels.rs,src/jni.rs,include/mk_pixels.h}`
- `crates/maktab-protocol/src/mobile.rs` and `crates/maktab-mobile-core/tests/{abi,lease_races}.rs`
- `apps/ios/Maktab/Bridge/{CoreActor,TileProvider}.swift` and `apps/android/app/src/main/java/dev/hamzalabs/maktab/bridge/{MobileSession,TileBitmap}.kt`
- `.github/workflows/mobile.yml`, generated-binding checksums and native color fixtures

## Concrete Technical Design

### 1. Separate the control path from image ownership

Build `maktab-mobile-core` with library name `maktab_mobile` as iOS staticlib and Android cdylib. Produce an XCFramework for device and simulator, plus ABI-specific `libmaktab_mobile.so`. Pin UniFFI generator/runtime, check generated binding checksums and compare pixel ABI version, field offsets, sizes and alignment at startup. Fail closed on skew.

Rust exposes `open(SourceId, Scope, Profile) -> Session`, `request(TileKey, generation) -> JobId`, `poll(limit) -> Vec<Event>`, `cancel(job)`, `trim(level)` and idempotent `close()`. Source IDs denote bounded reader capabilities. Return Ready with a one-use ticket and metadata, Partial with reasons, or a typed error. Limit pending jobs to 32 and completions to 16 per session. Coalesce duplicate keys and shed speculative jobs. Never pass pixels or PDFs in UniFFI bytes. No blocking render on either UI thread.

### 2. Specify the ABI and test ownership before rendering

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

Format 1 is immutable top-left premultiplied RGBA8 sRGB. Enforce positive dimensions ≤ negotiated 256 or 512 edge, checked width × 4 ≤ stride and stride × height = byte_len within allocation. Zero row padding and transparent RGB. Use a stable slab and charge its actual allocation once. The native shim provides valid output storage. Clear it on failure and translate errors to fixed status codes. No Rust unwind across C/JNI.

Ticket issuance pins the slab until discard, expiry or acquire. Atomically check session, revision and generation before moving ownership to a nonreused lease ID. Cache eviction drops only cache ownership. Close denies new acquires and drains unclaimed tickets. Outstanding leases survive close. Release may run on any thread and drops exactly one reference. Stale duplicate release is harmless. Never forcibly reuse leased bytes. Reject work when all slabs are pinned.

### 3. Native consumers

Swift 6 `actor CoreActor` on a serial background executor wraps synchronous generated objects. `nextTiles() async throws -> [TileNotice]` returns Sendable values only. Recheck session generation after each await. A MainActor image factory acquires once and transfers a retained lease box into CGDataProvider. Use sRGB, byteOrder32Big and premultipliedLast for CGImage. On provider failure release directly. After adoption only its release callback may release, including on image failure. The callback must not touch actor state.

Kotlin `suspend fun requestTile(key: TileKey): TileNotice` uses serialized control dispatch. `external fun nativeCopyTile(session: Long, ticket: Long, target: Bitmap): Int` runs off-main. Acquire in JNI, validate mutable software sRGB ARGB_8888 and NDK RGBA_8888, copy row-wise into locked pixels, unlock and release in guards even on exceptions. Keep the native bitmap charged through display. Dispose a cancelled queued notice via discard. Do not cache JNIEnv or publish partial copies.

### Platform constraints for this story

- Bind every open to one source and one immutable account/workspace/region scope. Never invoke a multi-file CLI, including Shara2e7 and Rosoom. Enforce generation and role on every result. Restricted views use only transient regional watermarked tiles with no offline, print or export.
- Use existing public mobile PKCE S256 with state and nonce in the system browser. Accept only registered verified Universal Links / App Links or the policy-approved `dev.hamzalabs.maktab:/auth/callback` fallback. Reject bare `maktab://`. Keep tokens out of URLs. Use the domestic identity override for regulated KSA.
- For me-ksa use direct KSA ingress, Riyadh primary and Jeddah DR with domestic storage, KMS and logs. No R2, global user data, third-party analytics or cross-region fallback. Use approved CranL or qualified domestic infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
- Regulated Saudi signing requires Nafath and a domestic DGA-licensed provider. AATL alone is insufficient. Keep signing keys in external HSM/CSC. Exclude the `cms 0.2.3` private-key builder and `rsa <0.10` signing path. Require revision-aware verification, never infer trust from `SignatureSummary.verified`.
- Pin `nosos-text c478dc8` and `rosoom-render 85cd614` with versioned, hash-checked external font packs. Preserve Wathaeq region-only mobile rendering and streaming scan assembly. Gate the `tracing-appender` dependency itself off wasm32 in Wathaeq, Jadawel and shared telemetry.

## TDD Test Plan

Write each failing fixture before the corresponding implementation. Keep the failure evidence and passing rerun against the same fixture in CI.

1. **Rust unit and race tests** — Start with a fake padded 3×2 slab. Race acquire against cancel/close/evict and duplicate release. Assert exactly one successful acquire, readable retained bytes, no ID reuse and zero live charges after final release. Fuzz dimensions, overflow, version mismatches and foreign tickets.
2. **Swift 6/Kotlin bridge** — Compile under Xcode 26 complete concurrency and Android API 36. Round-trip transparent, half-red, opaque blue and padded rows to the same sRGB golden. Force provider failure, delayed callback, JNI lock failure, cancellation and stale UI delivery. Verify no double free with sanitizers and JNI checks.
3. **3–4 GB RAM stress** — On 3 and 4 GB devices run 10,000 pan/cancel/close cycles with delayed readers. Verify bounded queues and backpressure, ≤180 MiB foreground, no OOM and baseline live allocations after drain.
4. **Arabic RTL/IME** — Pass mixed `بَ😀١2` in bounded control text, preserve exact code points and directional labels, reject surrogate-split ranges and ensure a delayed previous Arabic document tile never reaches a new session.
5. **Extension jetsam** — Verify the minimal extension link map omits the bridge. Stage ten synthetic attachments while readers are pinned in the host. Extension stays ≤20 MiB with zero lease calls. Kill before publish and check no ready item.

## Tracing & File Logging

Trace `mobile.open`, `tile.request`, `lease.acquire`, `lease.discard` and `lease.release` with live byte counts, queue depth and outcome. Compare allocation and final-release counts. Do not log addresses, raw handles, text or pixel samples.

Use typed `tracing` spans with `skip_all` and an allowlist for opaque request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id, enums and bounded counters. Drop arbitrary strings and error payloads. No plaintext content, paths, credentials, OTPs, tokens, links, capabilities or Vault keys. Encrypt JSON records with authenticated per-file keys and unique nonces before writing to private, backup-excluded storage. Rotate daily or at 1 MiB, keep three files under quota. Extension uses an independent 64 KiB cap. Drop on key or disk failure without console fallback. Respect local persistence policy and keep me-ksa diagnostics domestic. Test raw files and decrypted records with seeded leaks, forced rotation, disk full and unavailable keys.

## Acceptance Criteria

- [ ] Both release artifacts load matching bindings and reject a deliberately skewed ABI before first use.
- [ ] No pixel byte vector crosses UniFFI. Both platforms pass byte-order, premultiplication, stride and delayed destruction goldens.
- [ ] Every successful acquire has one effective release under cancellation, close and failure. Pinned allocations remain readable and counted.
- [ ] CI demonstrates the 180 MiB host and 20 MiB extension limits and detects leaked tickets.
- [ ] CI passes bilingual accessibility, residency, dependency and encrypted-log checks. Attach sanitized device peaks, build identifiers and failure-path evidence.

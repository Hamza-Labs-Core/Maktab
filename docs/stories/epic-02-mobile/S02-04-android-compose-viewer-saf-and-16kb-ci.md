# S02-04 — Compose viewer, SAF and Android 16 KiB CI

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** The Drive screens become a list of documents I share and documents shared with me. Files opened from the device stay there unless the person shares them.

## Metadata

- Epic 2 · Native Mobile · M1 · Proposed · P0
- Dependencies include S02-01, S02-02, the S00-03 JNA alignment decision and S00-04 verified App Links.
- [Mobile system design](../../system-design/02-mobile-native-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md)
- All paths and interfaces are planned work unless identified as existing evidence. Run builds and tests only in GitHub Actions and its attached device labs.

## User Story

**EN** — As an Android user, I want to open and share documents from my storage provider and keep reviewing them after rotation or a process restart.

**AR** — <span lang="ar" dir="rtl">بصفتي مستخدمًا لأندرويد، أريد فتح المستندات ومشاركتها من مزوّد التخزين ومتابعة مراجعتها بعد تدوير الشاشة أو إعادة تشغيل التطبيق.</span>

## Affected Crates/Files

- `apps/android/{settings.gradle.kts,gradle/libs.versions.toml,app/build.gradle.kts,app/src/main/AndroidManifest.xml}`
- Under `apps/android/app/src/main/java/dev/hamzalabs/maktab/` add `MainActivity.kt`, `viewer/{ViewerScreen,ViewerModel,BitmapPool}.kt`, `bridge/NativeTiles.kt` and `storage/SafSource.kt`
- `apps/android/app/src/main/res/{values,values-ar}/strings.xml` and `apps/android/app/src/androidTest/`
- `crates/maktab-mobile-core/src/{jni,source,pixels}.rs`, `.github/workflows/mobile-android.yml` and `scripts/ci/check-android-alignment.sh`

## Concrete Technical Design

### 1. Resolve user-granted sources

Route Storage Access Framework (SAF) ACTION_OPEN_DOCUMENT, ACTION_VIEW, ACTION_SEND and ACTION_SEND_MULTIPLE through `suspend fun stage(uri: Uri, flags: Int): SourceId`. Validate content scheme, grant, type hints, actual bytes, count and aggregate cap. Deduplicate ClipData and stream extras within one intent. Reject file paths and untrusted deep-link extras. Accept persistent grants only where offered and needed for reopening. Release on removal and prompt for reselection on revocation.

Open with ContentResolver on an I/O dispatcher. Rust `adopt_source(dupFd, offset, length, cap) -> SourceId` owns an independent descriptor on success. Respect provider subranges and current permissions. Stage pipes and unknown lengths in bounded chunks in backup-excluded encrypted storage. Close both original and rejected duplicate correctly. Export allowed new copies through ACTION_CREATE_DOCUMENT with explicit error reporting for partial writes. Never overwrite the source. Resolve the registered verified App Link `https://maktab.hamzalabs.dev/app/auth/callback` via assetlinks association and state checks. Keep Sign and share intents region-bound.

### 2. Coordinate Compose, graphics and lifecycle

A ViewModel owns an immutable StateFlow of loading, ready, partial, denied and recoverable errors. Serialize UniFFI session operations outside Main. Compose collects with lifecycle awareness and hosts a native drawable viewport with pan, zoom, stylus routing and accessibility semantics. Keep only opaque restoration ID and viewport in saved state. Recheck access on process restore. Cancel stale requests on rotation, drop offscreen events, blank restricted content on background and close on final disposal.

Kotlin `external fun nativeCopyTile(session: Long, ticket: Long, bitmap: Bitmap): Int` borrows a pool entry exclusively. In Rust JNI validate session, generation and one-use ticket, acquire immutable RGBA8 premultiplied sRGB bytes, check dimensions, actual stride and bitmap mutability. Require software ARGB_8888 with [NDK RGBA_8888](https://developer.android.com/ndk/reference/group/bitmap). Copy active bytes row-wise, clear padding, unlock on every successful lock, then release Rust even when cancellation races the copy. Do not retain JNI locals or use Java pixel arrays. Return errors without presentation. Swift `TileProvider.image(ticket:)` uses the same source goldens with provider-retained leases.

Use a charged pool keyed by size, config and color space. Enforce exclusive filling → visible → retired → reusable. For M1 use synchronous software Canvas blits into a surface when recycling immediately after draw. A hardware display list may retain the bitmap. Never overwrite it without completion evidence. Charge real allocationByteCount, trim idle entries first and refuse when pinned. Use 256 on low-memory devices or 512 otherwise.

### 3. Make alignment a release gate

Compile and target API 36. Pin compatible Gradle, Kotlin and AGP versions with AGP ≥8.5.1 and NDK r28+ as [16 KiB baselines](https://developer.android.com/guide/practices/page-sizes). Cross-build `aarch64-linux-android` and each shipped ABI, package JNI and UniFFI runtime including JNA. Derive page size at runtime for mmap and offset math. If a dependency fails alignment replace it with a compatible pinned build and repeat all gates.

1. Enumerate merged native libraries and final split APK entries from the release AAB. Fail on missing expected libraries. Inspect every ELF including `libmaktab_mobile.so`, JNA dispatch and transitive SDKs via `llvm-readelf -lW`. Require each LOAD p_align ≥0x4000 and compatible file/virtual offsets.
2. Inspect bundletool dump config for PAGE_ALIGNMENT_16K. Generate device APK sets and run `zipalign -c -P 16 -v 4` on each APK with uncompressed libraries. Archive the per-library and per-split reports.
3. Install release-equivalent splits in API 36 test jobs reporting actual page sizes 16384 and 4096. Fail mismatched runners. Exercise cold start, JNA load, UniFFI open, JNI draw, SAF pipe import, cancellation and reopen. Do not rely on compatibility mode.

### Platform constraints for this story

- Bind every open to one source and one immutable account/workspace/region scope. Never invoke a multi-file CLI, including Shara2e7 and Rosoom. Enforce generation and role on every result. Restricted views use only transient regional watermarked tiles with no offline, print or export.
- Use existing public mobile PKCE S256 with state and nonce in the system browser. Accept only registered verified Universal Links / App Links or the policy-approved `dev.hamzalabs.maktab:/auth/callback` fallback. Reject bare `maktab://`. Keep tokens out of URLs. Use the domestic identity override for regulated KSA.
- For me-ksa use direct KSA ingress, Riyadh primary and Jeddah DR with domestic storage, KMS and logs. No R2, global user data, third-party analytics or cross-region fallback. Use approved CranL or qualified domestic infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
- Regulated Saudi signing requires Nafath and a domestic DGA-licensed provider. AATL alone is insufficient. Keep signing keys in external HSM/CSC. Exclude the `cms 0.2.3` private-key builder and `rsa <0.10` signing path. Require revision-aware verification, never infer trust from `SignatureSummary.verified`.
- Pin `nosos-text c478dc8` and `rosoom-render 85cd614` with versioned, hash-checked external font packs. Preserve Wathaeq region-only mobile rendering and streaming scan assembly. Gate the `tracing-appender` dependency itself off wasm32 in Wathaeq, Jadawel and shared telemetry.

## TDD Test Plan

Write each failing fixture before the corresponding implementation. Keep the failure evidence and passing rerun against the same fixture in CI.

1. **Unit** — Feed revoked grants, duplicate extras, offset descriptors, nonseekable pipes, length mismatches, disk-full and provider exceptions. Count open descriptors before and after every error. Pool tests reject visible reuse and invalid stride.
2. **Swift 6/Kotlin bridge** — Run JNI instrumentation under checked JNI with cancelled coroutines and lock failure. Compare padded translucent sRGB goldens with Swift 6 CGImage references. Add negative CI fixtures for a 4 KiB-aligned transitive library and misaligned APK.
3. **3–4 GB RAM stress** — Rotate, background, restore and trim during ten minutes of rapid zoom on 32 MP pages across both RAM classes. Require ≤180 MiB including native, graphics and JVM costs. Verify bounded pool, no ANR, no leaked fd and no stale display.
4. **Arabic RTL/IME** — Test TalkBack navigation, mirrored controls, composing Arabic search with mixed digits and emoji, hardware arrows and unchanged physical hit tests after rotation.
5. **Extension jetsam** — Replay the same ten-file fixture through Android intents and the iOS streaming extension regression lane. Force iOS termination mid-batch. Require ≤20 MiB on the extension, no partial publication and independent Android item activation.

## Tracing & File Logging

Trace `saf.grant`, `saf.stage`, `bitmap.fill`, `bitmap.retire` and `viewer.restore` with duration buckets, pool bytes and enumerated provider failure classes. Exclude URIs, intent contents and exception messages. CI alignment artifacts contain build metadata only.

Use typed `tracing` spans with `skip_all` and an allowlist for opaque request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id, enums and bounded counters. Drop arbitrary strings and error payloads. No plaintext content, paths, credentials, OTPs, tokens, links, capabilities or Vault keys. Encrypt JSON records with authenticated per-file keys and unique nonces before writing to private, backup-excluded storage. Rotate daily or at 1 MiB, keep three files under quota. Extension uses an independent 64 KiB cap. Drop on key or disk failure without console fallback. Respect local persistence policy and keep me-ksa diagnostics domestic. Test raw files and decrypted records with seeded leaks, forced rotation, disk full and unavailable keys.

## Acceptance Criteria

- [ ] Release builds target API 36. All native libraries and split packages satisfy ELF and ZIP checks, with proven smoke runs on both page sizes.
- [ ] SAF opens seekable files and streams, recovers lost access and preserves the original on failed export.
- [ ] No JNI lease, bitmap or descriptor leak survives cancel or process restoration. Both platforms match pixel goldens.
- [ ] Android stays ≤180 MiB during stress and the shared iOS extension regression remains ≤20 MiB.
- [ ] CI passes bilingual accessibility, residency, dependency and encrypted-log checks. Attach sanitized device peaks, build identifiers and failure-path evidence.

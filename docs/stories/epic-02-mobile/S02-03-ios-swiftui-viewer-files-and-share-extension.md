# S02-03 — SwiftUI viewer, Files and Share Extension

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** The Drive screens become a list of documents I share and documents shared with me. Files opened from Files or another app stay on the device unless the person shares them.

## Metadata

- Epic 2 · Native Mobile · M1 · Proposed · P0
- Dependencies include S02-01, S02-02, S00-04 verified mobile redirects and the shared SDK access policy.
- [Mobile system design](../../system-design/02-mobile-native-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md)
- All paths and interfaces are planned work unless identified as existing evidence. Run builds and tests only in GitHub Actions and its attached device labs.

## User Story

**EN** — As an iPhone or iPad user, I want to open files from Files or another app and review them in Arabic or English without changing the originals.

**AR** — <span lang="ar" dir="rtl">بصفتي مستخدمًا لآيفون أو آيباد، أريد فتح الملفات من تطبيق «الملفات» أو من تطبيق آخر ومراجعتها بالعربية أو الإنجليزية مع الحفاظ على النسخ الأصلية.</span>

## Affected Crates/Files

- `apps/ios/Maktab.xcodeproj`, `Maktab/{MaktabApp,Router}.swift` and app and extension entitlements under `apps/ios/`
- `apps/ios/Maktab/{Viewer/DocumentScene,Viewer/TileSurface,Import/FilesCoordinator,Import/InboxConsumer,Bridge/CoreActor}.swift`
- `apps/ios/{ShareExtension/ShareController,InboxKit/InboxWriter}.swift`, `Localizable.xcstrings`, `MaktabTests/InboxTests.swift` and `MaktabUITests/ViewerTests.swift`
- `crates/maktab-mobile-core/src/{source,session,pixels}.rs` and `.github/workflows/mobile-ios.yml`

## Concrete Technical Design

### 1. Open under scoped access

Build a SwiftUI home, account and Drive navigation stack with per-scene document IDs. Resolve verified Universal Links for the S00-04 callback `https://maktab.hamzalabs.dev/app/auth/callback` against pending state. Keep regional share and Sign routes separate. Reject unrecognized hosts and expired state. Use the system authentication session and device-only Keychain. Recheck policy on restore, lock and region changes.

`FilesCoordinator.stage(url:) async throws -> SourceID` uses the document picker, balanced security-scoped access where required and NSFileCoordinator. Stream the coordinated read to a private protected staging file within the access window. Check actual bytes against caps, validate the type and release access on every exit. Rust `register_source(ownedFd, limit) -> SourceId` owns a duplicated descriptor after explicit transfer. Reject directories and invalid types. Keep the original immutable. Export only an authorized new copy through the picker. Kotlin `suspend fun stage(uri: Uri): SourceId` shares the source and error fixtures for Android parity.

### 2. Present and cancel safely

Bridge a UIKit zoom/scroll host with UIViewRepresentable. Use UIKit coordinates independent of toolbar mirroring. `@MainActor DocumentScene` owns state and layers. `actor CoreActor` on a background executor owns generated objects and emits Sendable progress and ticket notices. Reject stale replies after suspension. No unchecked Sendable retrofits. On disappearance cancel jobs and discard unused tickets. Blank views on revocation, lock or snapshot capture. Provide localized loading, partial, password, offline, revoked and retry states. Include VoiceOver page actions, adjustable zoom, accessible annotation metadata and Dynamic Type.

Acquire the versioned Rust lease only for a visible matching ticket. Check stride and premultiplied RGBA8 sRGB. Construct CGDataProvider with an owned release box and CGImage with 8 bits/component, 32 bits/pixel, byteOrder32Big and premultipliedLast. On provider failure drop the lease directly. On later failures drop the provider reference. Only its callback releases a transferred lease, including after scene teardown. Keep the cache charged while Core Animation retains the image. Android parity uses JNI copy and a separate bitmap permit.

### 3. Implement a streaming-only extension

Use extension-safe APIs, a minimal InboxKit and tightly scoped App Group and key access. Exclude the Rust renderer, networking, account session and font packs from the extension link. Provision an inbox-only key in the host. If unavailable, instruct the user to unlock or open Maktab. Never accept whole Data or UIImage fallbacks.

1. Enumerate provider attachments serially. Request a file representation, coordinate and finish the copy inside its temporary URL lifetime. Enforce item count, total and per-item disk limits while reading, even if metadata lies.
2. Stream 64 KiB chunks to randomized protected, backup-excluded `.part` files. Use a fresh batch key wrapped for the inbox, unique per-item/chunk nonces and authenticated order and lengths. Budget 12 MiB runtime, 2 MiB provider, 1 MiB buffers, 1 MiB metadata/logging and 4 MiB reserve. Cancel under pressure.
3. After all items close and sync, atomically rename an authenticated manifest to ready on the same volume. Only then complete the extension request. Never rely on launching the main app. On cancellation publish nothing.
4. Host claims by rename, verifies manifest version, safe IDs, quotas, authenticated bytes and type. Prompt for destination and current policy. Import one source per item with durable batch/item deduplication. Remove completed data, resume interrupted claims and sweep expired unclaimed parts only after excluding active writers.

### Platform constraints for this story

- Bind every open to one source and one immutable account/workspace/region scope. Never invoke a multi-file CLI, including Shara2e7 and Rosoom. Enforce generation and role on every result. Restricted views use only transient regional watermarked tiles with no offline, print or export.
- Use existing public mobile PKCE S256 with state and nonce in the system browser. Accept only registered verified Universal Links / App Links or the policy-approved `dev.hamzalabs.maktab:/auth/callback` fallback. Reject bare `maktab://`. Keep tokens out of URLs. Use the domestic identity override for regulated KSA.
- For me-ksa use direct KSA ingress, Riyadh primary and Jeddah DR with domestic storage, KMS and logs. No R2, global user data, third-party analytics or cross-region fallback. Use approved CranL or qualified domestic infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
- Regulated Saudi signing requires Nafath and a domestic DGA-licensed provider. AATL alone is insufficient. Keep signing keys in external HSM/CSC. Exclude the `cms 0.2.3` private-key builder and `rsa <0.10` signing path. Require revision-aware verification, never infer trust from `SignatureSummary.verified`.
- Pin `nosos-text c478dc8` and `rosoom-render 85cd614` with versioned, hash-checked external font packs. Preserve Wathaeq region-only mobile rendering and streaming scan assembly. Gate the `tracing-appender` dependency itself off wasm32 in Wathaeq, Jadawel and shared telemetry.

## TDD Test Plan

Write each failing fixture before the corresponding implementation. Keep the failure evidence and passing rerun against the same fixture in CI.

1. **Unit** — Fake short reads, revoked security scope, lying file length, tampered chunk, cancellation, duplicate claims, low disk and crash between final copy and manifest rename. Assert balanced access and no partial imports or modified originals.
2. **Swift 6/Kotlin bridge** — Xcode 26 device and simulator archives with complete concurrency, strict extension-safe linking and association/entitlement checks. Force delayed callback after scene close. Compare SourceId, typed cancellation and unsupported-source behavior with Kotlin instrumentation.
3. **3–4 GB RAM stress** — Open all five types, rotate, split-view, zoom 32 MP pages and repeatedly background on 3 and 4 GB hardware. Require ≤180 MiB whole-app peak and no stale or leaked grants.
4. **Arabic RTL/IME** — Exercise VoiceOver and hardware keyboard, mirrored navigation, mixed filenames, marked Arabic search, combining marks, emoji and digits. Check unchanged page-space hit targets and correct cancellation announcements.
5. **Extension jetsam** — On physical hosts share ten files and a large synthetic file larger than RAM allowance, inject termination before and after publish, lock the key and simulate unavailable providers. Measure extension footprint ≤20 MiB, no spontaneous jetsam and exactly-once recovery of complete batches only.

## Tracing & File Logging

Emit `files.stage`, `scene.generation`, `inbox.copy`, `inbox.publish` and `inbox.claim` with counts and outcomes. Forward the same typed schema through a tiny InboxKit sink without linking the renderer. Forbid filenames, bookmark data, provider URLs and extension payloads.

Use typed `tracing` spans with `skip_all` and an allowlist for opaque request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id, enums and bounded counters. Drop arbitrary strings and error payloads. No plaintext content, paths, credentials, OTPs, tokens, links, capabilities or Vault keys. Encrypt JSON records with authenticated per-file keys and unique nonces before writing to private, backup-excluded storage. Rotate daily or at 1 MiB, keep three files under quota. Extension uses an independent 64 KiB cap. Drop on key or disk failure without console fallback. Respect local persistence policy and keep me-ksa diagnostics domestic. Test raw files and decrypted records with seeded leaks, forced rotation, disk full and unavailable keys.

## Acceptance Criteria

- [ ] Xcode 26 app and extension archives pass Swift 6 strict concurrency and independent entitlement checks.
- [ ] Files and multi-attachment imports preserve originals and publish each complete item once across process death.
- [ ] The extension streams under 20 MiB without engine symbols or whole-object loading. The host stays ≤180 MiB.
- [ ] The viewer presents correct alpha and orientation in both languages. Delayed providers release safely and restricted exports are blocked.
- [ ] CI passes bilingual accessibility, residency, dependency and encrypted-log checks. Attach sanitized device peaks, build identifiers and failure-path evidence.

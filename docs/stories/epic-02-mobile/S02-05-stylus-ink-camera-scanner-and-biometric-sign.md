# S02-05 — Stylus ink, streaming scanner and biometric Sign

## Metadata

- Epic 2 · Native Mobile · M1 · Proposed · P0
- Dependencies include S02-01 through S02-04, the regional Sign challenge and verification services, and approved identity/provider test fixtures.
- [Mobile system design](../../system-design/02-mobile-native-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md)
- All paths and interfaces are planned work unless identified as existing evidence. Run builds and tests only in GitHub Actions and its attached device labs.

## User Story

**EN** — As a signer, I want to scan a multipage agreement, review every page, draw my signature and approve the exact document in my language.

**AR** — <span lang="ar" dir="rtl">بصفتي موقّعًا، أريد مسح اتفاقية متعددة الصفحات ضوئيًا ومراجعة كل صفحة ورسم توقيعي والموافقة على النسخة التي راجعتها بلغتي.</span>

## Affected Crates/Files

- `crates/maktab-mobile-core/src/{ink,scanner,sign}.rs`, `crates/maktab-sdk/src/sign.rs`, `crates/maktab-crypto/src/pades/` and the shared `maktab-sign-pki` verification contract
- Planned Wathaeq `wathaeq-core/src/{scan_writer,writer,security}.rs` and revision/scan fixtures
- `apps/ios/Maktab/{Ink/PencilSurface,Scan/CameraCoordinator,Sign/ApprovalKey,Sign/SignerFlow}.swift`
- `apps/android/app/src/main/java/dev/hamzalabs/maktab/{ink/StylusSurface,scan/Scanner,sign/ApprovalKey,sign/SignerFlow}.kt`
- `apps/ios/MaktabUITests/` and `apps/android/app/src/androidTest/` latency, camera, PKI and consent suites

## Concrete Technical Design

### 1. Keep ink on the frame path

Swift `PencilSurface.touchesMoved` consumes coalesced Apple Pencil samples. Kotlin `StylusSurface.onTouchEvent(event: MotionEvent)` processes historical then current stylus or eraser points by pointer ID. Record monotonic timestamp, pressure, tilt and tool. Reject nonfinite values, suppress palms, distinguish finger navigation and snapshot the transform per sample. Map into normalized unrotated page or field coordinates. Cancel when target revision changes.

Draw locally before crossing FFI. Fit rolling cubic Bézier segments with shared endpoints and pressure-based width. Use dot handling for taps and bounded simplification for long strokes. Predicted points occupy a separate disposable layer. Rust `commit_stroke(target, revision, segments, op_id) -> StrokeId` validates bounds and role, then commits real geometry exactly once. Undo by stable stroke ID. Keep ink separate from cached raster and approval credentials. A visible tile retains its CGDataProvider lease or charged Android bitmap until safe retirement. Never mutate leased pixels in place.

### 2. Replace retained images with a streaming writer

Wathaeq 8c2936d `pages.rs:2021–2052` stores decoded images in the editing session. `writer.rs:425,511` embeds objects and returns complete compact bytes. Ten 12 MP RGBA frames cost about 458 MiB. Test that baseline by allocation accounting, then introduce `ScanWriter.begin(sink, limits)`, `append_page(source, transform) -> PageReceipt`, `finish() -> ArtifactId` and idempotent `abort()`.

- Evict viewer slabs and wait for platform releases before scan admission. Reserve 44 MiB UI/runtime, 12 MiB model, 8 MiB surfaces, 88 MiB scan scratch and 4 MiB I/O, leaving 24 MiB spare within 180. Pause if camera or codec overhead breaks the allowance.
- Swift `CameraCoordinator.nextPage()` accesses one [VisionKit page](https://developer.apple.com/documentation/visionkit/vndocumentcamerascan/imageofpage(at:)) in an autorelease scope. Kotlin `suspend fun appendPage(uri: Uri)` opens one [ML Kit JPEG result](https://developers.google.com/ml-kit/vision/doc-scanner/android) at a time. Cap capture batches and measure scanner UI retention. Use controlled single-frame capture or Files import if unavailable, disallowed or above budget. Never create a second scanner PDF, preload images or send scans to an unapproved processor.
- Validate dimensions, compressed size, orientation and image limits. Keep encrypted compressed staging for retake and reorder. Stream sanitized baseline JPEG through DCTDecode when eligible, using a placement matrix for rotation. Otherwise subsample or transcode in strips. Remove location and camera metadata. Do not hold two full frames.
- Allocate checked object IDs, reserve page-tree parent, append image XObject, contents and page to a protected temporary sink. Track only bounded IDs and logical byte offsets. Drop each reader and buffer before returning its receipt. Finalize Pages, Catalog, xref, trailer and EOF. Validate structure and ordered count under a bounded reader, sync and atomically publish. Abort on cancellation, quota, corrupt image or ENOSPC. Clean uncommitted artifacts after crash.

### 3. Authorize exactly the reviewed revision

Provide no-account redemption on intentional action, configured OTP/IDV/eID, bilingual consent, guided required fields, draw/type/upload transparent PNG, Arabic company stamp, conditional and payment gates, decline with reason and completed copy plus bilingual certificate. Require complete rendering before approval. Display routed recipient and current envelope state. Disable submission after void, decline, expiry or while finalizing.

Rust `prepare_approval(envelope, recipient, revision) -> Challenge` binds region, SHA-256, intent, nonce and expiry. Compare the reviewed immutable bytes, recipient and current MFA. Sign the canonical challenge with an authorization-only device key. Swift `ApprovalKey.prove(challenge:)` uses Face ID through LocalAuthentication and a Secure Enclave P-256 key with device-only Keychain and current enrollment access controls. Kotlin `suspend fun prove(challenge: Challenge)` uses [BiometricPrompt.CryptoObject](https://developer.android.com/identity/sign-in/biometric-auth) with a per-use Android Keystore signature operation. Enforce hardware policy. Cancel, enrollment changes, lockout and stale challenges require fresh authentication. Never log biometric data or transport private keys.

`submit_approval(challengeId, proof, idempotencyId)` runs online through the home-region SDK. Reconcile uncertain responses by ID before retrying. Require new consent on any revision change. Standard authenticated acceptance requires OTP, hash and audit certificate. Label organizational seals separately. Regulated KSA requires Nafath, explicit hash authorization and domestic DGA PAdES-B-LT with timestamps. EU/US use approved AATL B-T with LT/LTA progression. The provider signs the PDF.

Replace `security.rs:4028` placeholder reliance with `verify_revisions(source, trustPolicy) -> [RevisionVerdict]`. Validate prior bytes, ByteRange coverage excluding only Contents, CMS digest/signature, chain, timestamp, revocation and DocMDP/FieldMDP changes. Preserve independent prior verdicts. Map trusted to Verified / موثّق, intact with unestablished trust to Signed / موقّع, forbidden change or integrity failure to Modified / تم التعديل, missing evidence or unsupported verification to Unavailable / تعذر التحقق. Display unsigned separately.

### Platform constraints for this story

- Bind every open to one source and one immutable account/workspace/region scope. Never invoke a multi-file CLI, including Shara2e7 and Rosoom. Enforce generation and role on every result. Restricted views use only transient regional watermarked tiles with no offline, print or export.
- Use existing public mobile PKCE S256 with state and nonce in the system browser. Accept only registered verified Universal Links / App Links or the policy-approved `dev.hamzalabs.maktab:/auth/callback` fallback. Reject bare `maktab://`. Keep tokens out of URLs. Use the domestic identity override for regulated KSA.
- For me-ksa use direct KSA ingress, Riyadh primary and Jeddah DR with domestic storage, KMS and logs. No R2, global user data, third-party analytics or cross-region fallback. Use approved CranL or qualified domestic infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
- Regulated Saudi signing requires Nafath and a domestic DGA-licensed provider. AATL alone is insufficient. Keep signing keys in external HSM/CSC. Exclude the `cms 0.2.3` private-key builder and `rsa <0.10` signing path. Require revision-aware verification, never infer trust from `SignatureSummary.verified`.
- Pin `nosos-text c478dc8` and `rosoom-render 85cd614` with versioned, hash-checked external font packs. Preserve Wathaeq region-only mobile rendering and streaming scan assembly. Gate the `tracing-appender` dependency itself off wasm32 in Wathaeq, Jadawel and shared telemetry.

## TDD Test Plan

Write each failing fixture before the corresponding implementation. Keep the failure evidence and passing rerun against the same fixture in CI.

1. **Unit** — Golden Bézier taps, corners, pressure, eraser, predicted-point removal, rotated fields and replay. Parse the streamed PDF independently and assert ten ordered pages, valid xref and no metadata. Inject corruption, quota and crash at each object boundary. Verify multi-signer revisions, allowed additions, tampered ranges, locked fields and unavailable trust.
2. **Swift 6/Kotlin bridge** — Test native camera cancellation, permission denial, duplicate callbacks, biometric cancellation, missing hardware, changed enrollment, nonce replay, revised hash and timeout reconciliation. Require no provider dispatch on invalid proof and one finalization on retry.
3. **3–4 GB RAM stress** — On both RAM classes capture ten 12 MP pages including camera UI, retake and reorder, then reopen under ≤180 MiB. Sample at least 1,000 real points per supported reference stylus device under tile load. Correlate event clock to presented frame, validate optically and require p95 <25 ms separately on Pencil and Android. Exclude predictions from matching.
4. **Arabic RTL/IME** — Compose an Arabic name with harakat, mixed numbers and Latin text, test stamp alpha and field geometry, screen-reader consent and all bilingual badges. Ensure editing a name invalidates old approval.
5. **Extension jetsam** — Share ten JPEGs under ≤20 MiB with camera, ink and Sign modules absent from extension. Kill mid-copy. Assert no PDF or pending signature appears and the host processes only committed imports.

## Tracing & File Logging

Trace `ink.present`, `scan.append`, `scan.finish`, `approval.outcome` and `verify.revision` with latency buckets, bytes, counts and verdict enums. Keep raw timing samples only in the synthetic performance harness. Never log points, signatures, images, document digests, identity evidence, challenge bytes or consent text. Send authoritative audit receipts through the regional service separately.

Use typed `tracing` spans with `skip_all` and an allowlist for opaque request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id, enums and bounded counters. Drop arbitrary strings and error payloads. No plaintext content, paths, credentials, OTPs, tokens, links, capabilities or Vault keys. Encrypt JSON records with authenticated per-file keys and unique nonces before writing to private, backup-excluded storage. Rotate daily or at 1 MiB, keep three files under quota. Extension uses an independent 64 KiB cap. Drop on key or disk failure without console fallback. Respect local persistence policy and keep me-ksa diagnostics domestic. Test raw files and decrypted records with seeded leaks, forced rotation, disk full and unavailable keys.

## Acceptance Criteria

- [ ] Pencil and Android each meet <25 ms p95 from real sample to displayed ink. Final paths exclude predictions.
- [ ] Ten 12 MP pages produce a valid ordered PDF at ≤180 MiB total peak. Extension stays ≤20 MiB. Failures publish no partial file.
- [ ] Biometric approval binds one reviewed hash and one recipient. No offline finalization, downgrade or duplicate signature is possible in the test matrix.
- [ ] Revision-aware fixtures distinguish all four bilingual badges and unsigned files. Saudi regulated fixtures require Nafath and a DGA domestic provider.
- [ ] CI passes bilingual accessibility, residency, dependency and encrypted-log checks. Attach sanitized device peaks, build identifiers and failure-path evidence.

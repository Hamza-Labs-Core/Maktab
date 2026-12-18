# S02-06 — M2 Arabic editing, offline collaboration and hardware presentation

## Metadata

- Epic 2 · Native Mobile · M2 · Proposed · P1
- Dependencies include S02-01 through S02-05, Wave 0 CRDT selection, SDK encrypted WAL and the five shared preservation adapters.
- [Mobile system design](../../system-design/02-mobile-native-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md)
- All paths and interfaces are planned work unless identified as existing evidence. Run builds and tests only in GitHub Actions and its attached device labs.

## User Story

**EN** — As an Arabic-speaking editor, I want to type offline with full vowel marks, reconnect without losing anyone’s edits and undo only my own work.

**AR** — <span lang="ar" dir="rtl">بصفتي محرّرًا أكتب بالعربية، أريد الكتابة بالتشكيل دون اتصال ثم مزامنة التعديلات من دون فقدان عمل أي شخص والتراجع عن تعديلاتي وحدها.</span>

## Affected Crates/Files

- `crates/maktab-mobile-core/src/{text_window,composition,collab,hardware_tiles}.rs` and `crates/maktab-protocol/src/collab.rs`
- `crates/maktab-sdk/src/{store,outbox,sync}.rs` and `crates/maktab-collab/src/{engine,preservation,adapters/}`
- `apps/ios/Maktab/{Editing/TextInputHost,Collab/SessionModel,Viewer/MetalTiles}.swift`
- `apps/android/app/src/main/java/dev/hamzalabs/maktab/{editing/CompositionHost,collab/SessionModel,viewer/HardwareTiles}.kt`
- `crates/maktab-mobile-core/tests/{ime_vectors,offline_replay,gpu_lifetime}.rs` plus native keyboard, convergence and graphics fixtures

## Concrete Technical Design

### 1. Bridge logical text without changing spelling

Return `TextWindow { revision, anchor, origin16, origin8, text, selection, affinity }` for a bounded window around the caret. Keep paragraph-wide grapheme context as in Nosos c478dc8 `nosos-core/src/edit.rs:1316,1493`. Build a monotone table by accumulating each Unicode scalar's UTF-16 units and UTF-8 bytes and a separate extended-grapheme boundary bitmap. Exchange anchor and focus independently. Preserve logical order, bidi affinity and exact code points. Use shaped runs for visual movement. Never reverse the text to implement RTL.

| Boundary in `بَ😀A` | UTF-16 | UTF-8 bytes | Committed caret |
|---|---:|---:|---|
| Beginning | 0 | 0 | Yes |
| Between beh and fatha | 1 | 2 | No |
| Before emoji | 2 | 4 | Yes |
| After emoji | 4 | 8 | Yes |
| End | 5 | 9 | Yes |

Reject offset 3 in UTF-16, interior UTF-8 bytes, overflow, unpaired surrogates and stale revisions. Binary-search boundary pairs in either direction. Keep transient marked ranges at valid scalar boundaries. For committed edits inside a grapheme, rebuild the affected whole cluster with unchanged surrounding scalars and commit that replacement. Do not delete neighboring marks by snapping a range outward. Refresh the window if context is incomplete.

Swift `@MainActor TextInputHost: UIView, UITextInput` implements marked text, unmark, replacement, selected range, directional movement and caret rects. Kotlin `CompositionHost.onValueChange(TextFieldValue)` tracks selection and composition, using InputConnection where needed. Keep provisional text local in a view overlay. Avoid recomposition resetting the keyboard. On completion submit one `commit_edit(anchor, revision, utf8Range, replacement, op_id)` to the Rust actor. Cancel restores the last stable window. Rebase disjoint remote changes using stable anchors. For overlap retain the draft, pause commit and re-resolve. Deleted targets require explicit recovery. Never broadcast intermediate IME text.

### 2. Persist before claiming success

Use `CollabEngine` with Loro 1.21.1 or the approved Yrs 0.28.2 fallback selected for the deployment. Check codec and epoch compatibility before merge. No mixed update formats. Scope encrypted SQLite WAL, temp data, keys and attachments by account, home region and workspace. Disable persistence for restricted views or disallowed offline policies.

1. Verify cached authority and protected ranges. In one durable transaction store operation ID, peer sequence, epoch, frontier, edit, selective undo metadata and outbox entry. Publish Saved locally only after commit. Roll back optimistic state and preserve an unsaved draft on failure. Never mark queued changes as synced.
2. On resume reacquire authorization and connect to the immutable regional WSS endpoint. Use the shared `maktab.collab.v1` 36-byte header codec. Bound payloads, reject wrong scope, codec, epoch and malformed lengths. Exchange frontiers, recover missing updates or snapshot, deduplicate by stable ID and apply in a durable transaction.
3. Resend outstanding entries with original IDs and bounded jittered backoff. Remove only acknowledged rows after durable ACK processing. Cancel on logout and quarantine revoked changes under policy. A stale epoch keeps local work on a recoverable branch with original base. Obtain fresh authority before explicit reconciliation. Never overwrite the new head or depend on continuous background execution.

### 3. Preserve five native formats and collaboration semantics

Store immutable original, CRDT document, preservation manifest and native projection. Export the original byte-for-byte if unchanged. If unsupported parts would be lost, block native save and offer an explicitly labeled derivative. Keep signed PDF revisions immutable. Undo is selective per peer. Remote role checks remain authoritative.

- **Nosos** — StickyIndex caret and comment anchors. Editing / تحرير, Suggesting / اقتراح and Viewing / عرض. Attributed insert, delete and formatting nodes, threaded replies and Editor/Owner single or bulk decisions. Keep tracked-change export blocked until ins/del/rPrChange round-trip passes.
- **Jadawel** — SheetId + RowId + ColId, bound references and merges, role-protected ranges, local and shareable filter views and concurrent formula candidates without silent replacement.
- **Shara2e7 and Rosoom** — SlideId + ShapeId or PageId + NodeId/EdgeId. Publish ephemeral drag ghosts at 15–20 Hz and commit the final transform once.
- **Wathaeq** — PageSlotId and normalized bounds for pointers and annotations. Honor signed field locks. Orphan deleted targets for manual reattachment across formats.

Show avatars with platform and location, selections, Follow with immediate local-pan exit, mentions without access grants, resolve/reopen, mute and notification settings. Keep presence transient. Include named versions, inline and side-by-side diff, restore as a new head and authorized frozen-version PDF export to Drive, Wathaeq or Sign. Respect caps when comparing two versions.

### 4. Gate hardware acceleration independently

Swift `MetalTiles.submit(ticket:generation:)` validates the immutable premultiplied RGBA8 sRGB lease and copies rows to charged aligned staging. Release the source after synchronous copy or command completion if referenced directly. Retain staging and textures through completion and final presentation use. Kotlin `HardwareTiles.submit(ticket: Long, generation: Long)` calls JNI for a supported RGBA AHardwareBuffer with CPU write and GPU sample usage. Validate actual pixel stride converted to bytes. Copy, unlock, release the Rust reader and pass the producer fence to the consumer. Retain buffer references through final consumer fence, including cancellation and surface destruction. Close fence descriptors under explicit ownership.

Match M1 sRGB and premultiplication goldens without double conversion. Keep overlays separate. Count staging and GPU allocations in the 24 MiB presentation allowance, plus 32 MiB Rust tiles within the whole 180 MiB ceiling. Do not double-allocate during fallback. Drain or defer safely, then use CGImage or pooled ARGB_8888 on unsupported hardware, device loss or pressure. Disable M2 features independently without erasing unsynced work.

### Platform constraints for this story

- Bind every open to one source and one immutable account/workspace/region scope. Never invoke a multi-file CLI, including Shara2e7 and Rosoom. Enforce generation and role on every result. Restricted views use only transient regional watermarked tiles with no offline, print or export.
- Use existing public mobile PKCE S256 with state and nonce in the system browser. Accept only registered verified Universal Links / App Links or the policy-approved `dev.hamzalabs.maktab:/auth/callback` fallback. Reject bare `maktab://`. Keep tokens out of URLs. Use the domestic identity override for regulated KSA.
- For me-ksa use direct KSA ingress, Riyadh primary and Jeddah DR with domestic storage, KMS and logs. No R2, global user data, third-party analytics or cross-region fallback. Use approved CranL or qualified domestic infrastructure. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
- Regulated Saudi signing requires Nafath and a domestic DGA-licensed provider. AATL alone is insufficient. Keep signing keys in external HSM/CSC. Exclude the `cms 0.2.3` private-key builder and `rsa <0.10` signing path. Require revision-aware verification, never infer trust from `SignatureSummary.verified`.
- Pin `nosos-text c478dc8` and `rosoom-render 85cd614` with versioned, hash-checked external font packs. Preserve Wathaeq region-only mobile rendering and streaming scan assembly. Gate the `tracing-appender` dependency itself off wasm32 in Wathaeq, Jadawel and shared telemetry.

## TDD Test Plan

Write each failing fixture before the corresponding implementation. Keep the failure evidence and passing rerun against the same fixture in CI.

1. **Unit and property tests** — Round-trip every valid offset and reject every interior byte or surrogate. Replay reordered and duplicate edits, lost ACKs, crashes on both sides of commit, full disk, epoch change and ACL revocation. Require equal converged hashes across peers, byte-identical unchanged exports and selective undo preserving remote inserts.
2. **Swift 6/Kotlin bridge** — Record native marked/composing events against shared vectors including cancellation, focus loss and remote edits. Require one durable operation per completed composition and none for cancellation. Inject delayed Metal completion, Android fence errors and fallback. Assert no premature reuse or leaked reference.
3. **3–4 GB RAM stress** — On both device classes edit a large sparse sheet and Arabic document offline, reconnect with 1,000 queued operations, compare versions and switch GPU paths. Bound working windows, outbox batches and tiles. Require ≤180 MiB, no OOM and no lost edits.
4. **Arabic RTL/IME** — Exercise harakat, lam-alef, tatweel, ZWJ emoji, bidi punctuation, Arabic-Indic and ASCII digits, reversed selection, hardware delete and remote deletion during composition. Compare native caret geometry and exact exported text. Verify VoiceOver and TalkBack.
5. **Extension jetsam** — Stage imports while the host replays an offline queue. Force extension termination before publication. Require ≤20 MiB, no WAL, editor or GPU linkage in the extension and an intact host outbox.

## Tracing & File Logging

Emit `ime.commit`, `sync.enqueue`, `sync.ack`, `sync.recover` and `gpu.retire` with queue depth, retry count, operation class, latency and fallback reason. Exclude keystrokes, ranges, candidate text, peer names, CRDT frames, hashes and undo payloads.

Use typed `tracing` spans with `skip_all` and an allowlist for opaque request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id, enums and bounded counters. Drop arbitrary strings and error payloads. No plaintext content, paths, credentials, OTPs, tokens, links, capabilities or Vault keys. Encrypt JSON records with authenticated per-file keys and unique nonces before writing to private, backup-excluded storage. Rotate daily or at 1 MiB, keep three files under quota. Extension uses an independent 64 KiB cap. Drop on key or disk failure without console fallback. Respect local persistence policy and keep me-ksa diagnostics domestic. Test raw files and decrypted records with seeded leaks, forced rotation, disk full and unavailable keys.

## Acceptance Criteria

- [ ] Arabic and mixed-script composition produces one lossless transaction per commit, with no provisional broadcast or stale-range overwrite.
- [ ] Reordered reconnect, crash, selective undo, revocation and stale-epoch fixtures pass across the five preservation adapters.
- [ ] Unchanged originals remain byte-identical. Unsafe projections are blocked. Presence, Follow, suggestion and protection tests pass.
- [ ] Metal and AHardwareBuffer match CPU presentation and retire safely on failure. Device peaks stay ≤180 MiB foreground and ≤20 MiB extension.
- [ ] CI passes bilingual accessibility, residency, dependency and encrypted-log checks. Attach sanitized device peaks, build identifiers and failure-path evidence.

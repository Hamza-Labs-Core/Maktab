# S05-04 · Nosos rich text, live Suggesting and OOXML Track Changes

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S05-01 through S05-03, thread permissions and native preservation fixtures |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a bilingual contract reviewer, I can propose insertions, deletions and formatting live, discuss them, and reopen a DOCX with its pending changes intact.

**AR** <span lang="ar" dir="rtl">بصفتي مراجعًا لعقود باللغتين العربية والإنجليزية، أريد اقتراح الإضافات والحذف والتنسيق ومناقشتها مباشرةً، ثم إعادة فتح ملف وورد مع بقاء التغييرات المعلّقة.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-collab/src/nosos/{blocks,text,suggestions,decisions,docx}.rs`, `crates/maktab-protocol/src/collab/revisions.rs` and `crates/maktab-server/src/collab/review.rs`.
- `crates/maktab-sdk/src/collab/review.rs`, `crates/maktab-web/src/nosos/review.rs`, `crates/maktab-slint/ui/review.slint` and `crates/maktab-mobile-core/src/review.rs`.
- `crates/maktab-collab/tests/{nosos_merge,docx_redlines}.rs`, `tests/fixtures/docx/` and `fuzz/fuzz_targets/revisions.rs`.
- Nosos `c478dc8` [run model](../../../../Nosos/nosos-core/src/lib.rs#L72), [revision recognition](../../../../Nosos/nosos-core/src/parse.rs#L380), [save refusal](../../../../Nosos/nosos-core/src/write.rs#L191) and [structural revision tests](../../../../Nosos/nosos-core/src/write.rs#L1906). Preserve these guards until the new path is proven.

## Concrete Technical Design

### 1. Capture authored structure and selections

```rust
struct Block { id: BlockId, kind: BlockKind, attrs: ParagraphAttrs, native: NativeRef }
struct Marks { lang: Lang, rtl: bool, bidi: Bidi, cs: bool, cs_font: FontId,
    sz_cs: Option<u16>, bold_cs: Option<bool>, italic_cs: Option<bool>, style: StyleId }
struct Anchor { block: BlockId, start: StickyIndex, end: StickyIndex, observed: Vec<RunSpan> }
struct Suggestion { suggestion_id: Uuid, author_id: UserId, timestamp: InstantUtc,
    base: Stamp, target: Anchor, proposal: Proposal, thread: ThreadId, native: Option<RevisionRef> }
enum Proposal { Insert { gap: StickyIndex, runs: Vec<RichRun> },
    Delete { before: Vec<RichRun> }, Format { old: RunProps, proposed: RunProps } }
enum Review { Accept, Reject }
struct Decide { id: Uuid, reviewed: Vec<(SuggestionId, Digest)>, action: Review }
```

Represent paragraphs, sections, lists, tables, rows and cells in a logical MovableTree backed by LoroTree. Enforce legal parents and references. Store per-block rich text and marks, including Latin and complex-script font, size, weight and emphasis, language, paragraph bidi, run RTL, links and style. Preserve unspecified versus explicit false via source property metadata. Never persist naively reversed visual text or normalize harakat. Convert UTF-16 selections to engine positions explicitly. Snap edit boundaries to graphemes and commit one IME composition once.

Use per-account/peer UndoManager with explicit capture breaks at mode switches, remote operations and IME end. A proposed deletion targets observed character IDs within runs, never a later numeric interval. StickyIndex wraps an engine cursor plus affinity. Deleted whole targets orphan the suggestion and thread. Keep unaffected proposals addressable across block moves.

### 2. Model proposal and review transitions

- **Editing / تحرير** mutates accepted text. **Suggesting / اقتراح** appends a first-class immutable proposal node keyed by suggestion_id with authenticated attribution and original timestamp. **Viewing / عرض** disallows document writes. Owner/Editor may propose and decide. Commenters may reply. Viewer and independent Signer gain no editing rights. Imported author strings remain native provenance.
- Paint pending insertions as inline additions, deletions as struck originals and formatting with before/after cues. Include non-color indicators, direction-aware margin cards, keyboard traversal and threaded replies. Display stable order by anchored location then ID. Preserve mention access checks and explicit orphan reattachment.
- Encode `Propose`, `Reply` or `Decide` in `maktab.collab.v1` CBOR OFFER plus raw UPDATE. Validate all primitive effects in a staging fork. Decisions use server-serialized conditional pending→accepted/rejected writes. Offline decisions are provisional until authorized. A duplicate decision ID returns its existing receipt. A competing terminal decision yields `AlreadyReviewed` and reprojects from committed state.
- Accept inserts at the retained gap, deletes only observed characters, or patches only reviewed properties whose before values still match. Reject removes the overlay without modifying accepted content. Preserve audit and thread links. A missing target, incompatible property edit or ambiguous overlap yields `NeedsReview`. Never absorb unseen concurrent text. Undo cannot reverse a teammate's review.
- Accept All / قبول الكل and Reject All / رفض الكل capture explicit pending IDs and reviewed digests. Validate every entry on one staged head and commit all-or-none. Exclude later arrivals. If too large, stage a bounded server transaction before activation or request a smaller reviewed selection. Never partially accept an ambiguous set.

### 3. Support lossless tracked DOCX round-trip

| Native form | Import into accepted base and proposal | Pending export |
|---|---|---|
| `<w:ins>` | retain proposed runs at a sticky gap | emit attributed insertion with ordinary `w:t` |
| `<w:del>` | reconstitute original runs in base and target their IDs | emit attributed deletion with `w:delText` |
| `<w:rPrChange>` | use nested previous `w:rPr` as old and enclosing current properties as proposed | emit proposed properties with an attributed change containing previous properties |

Keep author, original date, native revision ID, whitespace, original run grouping, direction, unknown attributes and namespace bindings. Allocate collision-free native IDs for new changes in stable order. Never emit the same deleted text twice. Accepted and rejected changes project to ordinary final runs, with pending neighbors intact. Compare reopened semantic revisions and opaque-part digests. Serve untouched documents from source bytes. Block edited unsupported move, structural, nested or crossing revisions unless safe passthrough is demonstrated. Lift the current save refusal only for the tested subset behind a capability gate.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Red unit tests.** Exercise insertion boundary affinity, multi-run deletion, paired old/new properties, paragraph merges, ignored generated list markers and one selective undo around remote text.
2. **Golden.** Parse, edit, serialize and reopen DOCX for all three pending forms, pure accepted, rejected and mixed states. Check author/date/ID, whitespace, Arabic `عَقْد ١٢ ABC` with harakat, mixed bidi, surrogate pairs and complex-script properties. Compare clean bytes, opaque parts and visible original/final views. Structural-only changes must still trigger the guard.
3. **Convergence.** Partition three peers, insert inside a proposed deletion, move the block and race Accept against Reject. Reorder and duplicate uploads and server echoes. Require one terminal decision, surviving remote insertion and identical projected text and threads.
4. **Chaos and fuzz.** Crash before review commit and after commit before ACK. Revoke Editor during bulk action. Fuzz malformed revision IDs, XML depth, overlapping spans, combining marks and lost anchors. A denied or ambiguous action leaves no partial review or unsafe export.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Trace `nosos.propose`, `nosos.decide`, `nosos.review_batch` and `docx.revision_verify` by proposal type, batch size, outcome and guard reason. Audit authorized reviewer transitions separately. Exclude author names, document text, XML, messages and selection data.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] Three modes and per-user undo work in Arabic and English without changing unrelated peer edits.
- [ ] Insertion, deletion and formatting proposals appear live with attributed margin threads. Only Editor/Owner decisions commit.
- [ ] Per-change and bulk decisions are idempotent, race-safe and atomic. Stale targets require review.
- [ ] Pending tracked changes reopen faithfully. Unchanged DOCX is byte-identical and unsupported edited revisions remain protected.
- [ ] English LTR and Arabic RTL labels, errors and shortcuts are accessible across web, desktop and mobile. CI and log-redaction tests pass.

### Platform gates inherited from the master spec

Apply these eight checks to this change and its integration fixtures. Keep unrelated platform work in the owning epic.

1. Route Saudi regulated signing to domestic DGA-licensed infrastructure and Nafath. No foreign AATL substitution.
2. Open files separately in Shara2e7 and Rosoom. A second positional path can overwrite a file.
3. Keep signing keys with external custodians. Exclude the `cms 0.2.3` private-key builder pulling `rsa ^0.9.6` (RUSTSEC-2023-0071).
4. Use the approved CranL regional deployment or approved enterprise OCI/GCP/Azure placement. Exclude Fly.io GCC and unverified AWS Bahrain/UAE. Keep `me-ksa` data, Redis, backups, keys and logs in KSA, with Riyadh primary, Jeddah DR and domestic S3.
5. Gate the `tracing-appender 0.2.6` dependency itself off wasm32 in Wathaeq and Jadawel to exclude `symlink 0.1.0`.
6. Pin `nosos-text@c478dc8` and `rosoom-render@85cd614` consistently. Fetch versioned fonts on demand and keep the TTF bundle out of WASM.
7. Use RFC 8252 verified Universal Links/App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never deliver OAuth tokens to `maktab://`.
8. Require bounded PDF tiles, streaming scan assembly and revision-aware cryptographic verification on mobile. A signature summary alone cannot authorize edits.

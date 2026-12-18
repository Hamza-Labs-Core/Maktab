# S05-05 · Jadawel stable axes, bound formulas and concurrent candidates

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S05-01 through S05-03 and S00-03 sparse workbook benchmark |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a spreadsheet editor, I want a formula to keep referring to the intended cells when colleagues edit rows offline, and I want to compare competing formulas before choosing one.

**AR** <span lang="ar" dir="rtl">بصفتي محرّر جدول بيانات، أريد أن تظل الصيغ مرتبطة بالخلايا المقصودة عند تعديل الصفوف دون اتصال، وأن أقارن الصيغ المتعارضة قبل اختيار إحداها.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-collab/src/jadawel/{axis,grid,formula_tokens,binding,ranges,candidates,projection}.rs`.
- `crates/maktab-protocol/src/collab/sheet.rs`, `crates/maktab-server/src/collab/sheet_validation.rs` and `crates/maktab-sdk/src/collab/sheet.rs`.
- `crates/maktab-web/src/jadawel/conflicts.rs`, `crates/maktab-slint/ui/formula_conflict.slint` and `crates/maktab-mobile-core/src/sheet.rs`.
- `crates/maktab-collab/tests/{sheet_axes,formula_binding,formula_conflict}.rs` and `fuzz/fuzz_targets/formula_tokens.rs`.
- Jadawel `12c0e94` [grid model](../../../../Jadawel/crates/jadawel-core/src/model.rs#L571), [worksheet](../../../../Jadawel/crates/jadawel-core/src/model.rs#L738), [formula lexer](../../../../Jadawel/crates/jadawel-core/src/formula/lexer.rs#L34) and [scoped coordinate shifts](../../../../Jadawel/crates/jadawel-core/src/edit.rs#L2011).

## Concrete Technical Design

### 1. Separate cell identity from display position

```rust
struct CellId { sheet: SheetId, row: RowId, col: ColId }
struct StableRange { sheet: SheetId, rows: Interval<RowId>, cols: Interval<ColId> }
struct Binding { bytes: Range<usize>, target: CellId, end: Option<CellId>,
    absolute: AbsoluteFlags, end_absolute: Option<AbsoluteFlags>, qualifier: Qualifier }
struct Formula { source: String, tokens: Vec<SpannedToken>, refs: Vec<Binding> }
enum Value { Literal(TypedValue), Formula(Formula) }
struct Candidate { id: OpId, actor: UserId, base: Stamp, observed: Vec<OpId>, value: Value }
struct Resolve { cell: CellId, reviewed: Vec<OpId>, choice: Value }
trait Axis<I> { fn rank(&self, id: I) -> Option<u32>; fn at(&self, rank: u32) -> Option<I>; }
```

Represent sheets and row/column sequences as movable lists with an order-statistics index. Encode the untouched grid as lazy runs indexed by genesis, sheet, axis and original ordinal. Materialize boundaries deterministically, with idempotent split markers shared by peers. Concurrent splits form the sorted union of original cut points. Inserted IDs are new and globally unique. Order concurrent inserts in the same gap by converged sequence order. Tombstone deletions permanently for that epoch and keep original membership evidence through compaction. Store sparse cells by CellId, never by current A1 string.

Map merges, arrays, spill owners, named ranges, comments and protection references to stable IDs. Ranges are inclusive, insertions strictly inside expand membership. Deleted endpoints shrink to surviving members. Empty ranges and deleted scalar targets yield `#REF!`. Orphan deleted comment targets explicitly. Reject partial moves that split an array or merge. Validate overlaps and sheet dimensions on the merged head. Preserve affected proposals for review when a structural edit cannot be safely applied.

### 2. Bind on the author’s base

1. Lex formulas into spans over the exact UTF-8 source including trivia and quoted identifiers. Parse reference grammar and resolve sheet IDs and axis IDs against the command’s causal base. Preserve string literals, capitalization, separators, leading equals, whitespace and absolute flags for each endpoint. External, structured and unsupported formula regions stay opaque. Block a structural action when safe projection cannot be proven.
2. Maintain reverse indexes from target IDs and intervals to dependent formulas. Apply axis changes once, update affected ranks, regenerate only reference spans from current positions and re-escape sheet names. Never run a second coordinate shifter during export. Copy/fill offsets relative components at copy time. A structural insertion moves absolute and relative targets together.
3. Example: `=SUM('Q 1'!$B2:C$4)+"B2"` binds rows R2 through R4. Concurrently insert above R2 and between R2/R3. With no column edits the result is `=SUM('Q 1'!$B3:C$6)+"B2"`. The string remains literal. A later deletion of R2 shrinks the range to its first surviving member. A separate point reference to R2 becomes `#REF!`.
4. Recalculate from canonical bindings in a bounded deterministic evaluator. Cache results outside the CRDT. Distinguish formula content, cached values and display locale in semantic diffs. Keep Arabic-Indic entry support independent of native file grammar.

### 3. Preserve concurrent writes

Store an append-only map of candidates per cell. Each entry explicitly names the candidates it observed and superseded. Validate observed IDs against the submitted causal base, exclude self/cycles and never infer observation from server arrival order. Compute active candidates by subtracting all superseded IDs from known writes. Zero is blank, one resolves, multiple produce a typed conflict that propagates to dependents. A clear is a candidate. Keep concurrent formula/literal changes and equivalent-source but differently bound formulas distinct.

Send `SetCell, InsertAxis, DeleteAxis, MoveAxis, Resolve` via `maktab.collab.v1` OFFER and raw UPDATE. Server rebinds tokens on the declared base, verifies complete primitive effects, enforces current locks on the projected head and commits only a valid batch. When the target cell itself was deleted, quarantine the edit for explicit recovery. Presence shows a soft “currently editing / قيد التحرير” cue only.

Compare candidate source, projected references and attribution in an isolated bidi-safe chooser. Resolve by appending a new value observing exactly the reviewed maxima. An unseen candidate remains active. Recompute on every merge. Preserve resolution lineage for undo and version diff. Block ordinary XLSX replacement and Sign handoff while unresolved.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Unit.** Compare axis rank/select to a dense oracle over random insert, delete, move and split schedules. Exercise maximum grid bounds, mixed absolute references, quoted sheet rename, escaped quotes, cross-sheet ranges, comments, merges, arrays and empty intervals.
2. **Golden.** Assert the worked formula byte spans and only reference changes. Round-trip `='مِيزَان ١'!$A1&"B2 مَبْلَغ ٣"` without altering harakat, bidi controls, ASCII digits or literal strings. Verify unmodified XLSX bytes and safe refusal for unsupported references.
3. **Convergence.** Three offline peers shift rows and columns while editing the same formula. Reorder and duplicate updates and resolution attempts. Compare axis order, bindings, candidate sets, deterministic dependent errors and normalized projections. Test late candidates after resolution.
4. **Chaos and fuzz.** Crash between journaling and ACK, compact before reconnect, retire a sheet during paste and revoke edit access mid-resolution. Fuzz token spans, invalid UTF-8 boundaries, deep formulas and axis runs. Reject mismatched bindings without mutation.
5. **Scale.** Reuse S00-03 measurements on 500k sparse cells and 1,000 concurrent insert/edit operations. Assert sparse memory behavior, equivalent projected hashes and bounded dirty dependency sets.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Record `sheet.axis_change`, `formula.bind`, `formula.project` and `formula.resolve` spans with touched-axis count, candidate count, token count, affected dependencies and error category. Exclude sheet names, formulas, candidate values and cell coordinates.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] Stable references, arrays, merges and comments survive concurrent structural edits or return explicit orphan/conflict states.
- [ ] Only parsed reference spans change. Copy semantics, quoted literals, mixed absolute flags and untouched native bytes are preserved.
- [ ] Concurrent writes survive restart, reorder and replay. The chooser retains all unreviewed candidates and protects export.
- [ ] All write paths expose before/after footprints for S05-06, including resolution and undo.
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

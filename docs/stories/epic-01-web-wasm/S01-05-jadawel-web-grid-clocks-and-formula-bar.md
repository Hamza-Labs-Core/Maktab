# S01-05 — Jadawel virtual grid, browser clocks and formula bar

## Metadata

| ID | Wave | Priority | Dependencies | Estimated effort |
|---|---|---|---|---|
| S01-05 | 1 · Web and WASM | P0 | S00-01, S00-03 workbook verdict, S01-01 through S01-03 | 8–11 engineering days |

[System design](../../system-design/01-web-wasm-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Preservation and parity](../../spec/02-collab-and-docusign-parity.md)

## User story and bilingual UX

**EN** — As a spreadsheet editor I can navigate a large RTL sheet, enter mixed text or a formula, and distinguish a calculated result from a cached value when recalculation is incomplete.

**AR** — أريد التنقّل في ورقة من اليمين إلى اليسار وإدخال صيغة أو نص عربي. يعرض «شريط الصيغة» المدخل الأصلي ويظهر تنبيه «لم تكتمل إعادة الحساب» عند استخدام قيمة مخزّنة.

## Exact affected crates and files

Proposed Maktab paths are relative to the workspace root. Brace lists enumerate individual files.

- `crates/maktab-web/src/{app.rs,jadawel/mod.rs,jadawel/grid.rs,jadawel/formula_bar.rs,jadawel/semantics.rs}` and `crates/maktab-web/locales/{ar,en}.json`.
- `crates/maktab-protocol/src/{web.rs,web/sheet.rs}`, `crates/maktab-wasm/{Cargo.toml,src/lib.rs,src/jadawel/mod.rs,src/jadawel/clock.rs,src/jadawel/grid.rs}`.
- `crates/maktab-wasm/tests/{grid,clock,recalc}.rs`, `tests/web/{jadawel.spec.ts,fixtures/rtl-frozen.xlsx,fixtures/calendar.xlsx,fixtures/generate-sparse.ts}`.
- Required upstream clock seam at `Jadawel@12c0e94` under `crates/jadawel-core/src/`. Add `clock.rs`, wire `lib.rs`, `edit.rs` and `formula/{ast,eval}.rs`. Read `layout.rs`, `security.rs`, `parser/mod.rs`, `write.rs` and `crates/jadawel-render/src/lib.rs` for existing APIs. Gate native logging in S00-01.

## TDD test plan — write first

Land these failing cases before the production changes. Run Rust checks only in GitHub Actions through S00-02. Exercise Chromium, Firefox and WebKit with synthetic documents, pinned fonts, locale, DPR and viewport. Record manual Arabic IME and screen-reader results alongside automated evidence.

1. **Unit.** Use a fake monotonic clock and injected civil date. Cover elapsed deadline during graph construction and evaluation, exhaustion of steps and depth, backwards wall-clock jumps, invalid readings, midnight, leap day, 1900/1904 workbooks, `TODAY` and `HIJRI.TODAY`. Check frozen pane hits, merged anchors, hidden rows, raw formula round trips and canceled drafts.
2. **Browser/WASM.** Open XLSX and CSV in a dedicated worker. Prove load uses cached values without evaluation. Exercise edits, recomputation, scroll, zoom, keyboard range selection, tabs, undo/redo and XLSX reopen. Count visible grid cells and fixed overscan under the S00-03 sparse 500k-cell workload, respecting the engine edit ceiling. Exercise both render paths.
3. **Arabic IME and RTL golden.** In an RTL sheet edit `مَبْلَغ ١٢٣` and `=SUM(A1:A3)`. Verify mirrored headers, column A on the correct edge, frozen pane alignment, raw formula isolation, visual arrows, bidi caret and single commit. Test Arabic-Indic digits in numeric UI without altering quoted strings.
4. **Security and budget.** Test external workbook references, circular formulas, unsupported functions, stale caches, huge ranges, truncated sheets, ZIP bombs, protected ranges and formula-leading delimited output. Verify no network or script execution. Enforce ≤750 KiB shell, ≤4 MiB cold workbook, ≤32 MiB frame cache and bounded DOM independent of total rows.
5. **Worker-crash recovery.** Kill the worker during recalculation across a simulated midnight. Replay acknowledged inputs with the original civil date and fresh monotonic deadlines. A different calculation outcome must trigger a visible conflict. Restore active cell, formula draft and viewport without replaying an unacknowledged commit.

## Concrete technical design and implementation order

```rust
struct CivilDate { year: i32, month: u8, day: u8 }
trait CalcClock {
    fn monotonic_ms(&self) -> Result<f64, Code>;
    fn local_date(&self) -> Result<CivilDate, Code>;
}
struct CalcContext { date: CivilDate, start_ms: f64, deadline_ms: f64 }
struct CellRef { sheet: SheetId, row: RowId, col: ColId }
enum SheetEdit { SetInput { at: CellRef, raw: String, date: CivilDate },
                 Recalculate(CivilDate), Undo, Redo }
struct GridPatch { visible: Vec<CellSummary>, active: CellRef,
                   timed_out: bool, unsupported: u32, circular: u32 }
```

1. Replace direct `std::time::Instant` usage in edit recalculation, graph construction and evaluation with a shared injected monotonic clock. Replace both `chrono::Local::now` reads in `formula/eval.rs` with a validated date sampled once for the pass. Keep native defaults. In workers use `performance.now()` for elapsed time and local calendar components of JS Date for the civil day. Reject nonfinite or regressing elapsed readings. Never derive local midnight by truncating UTC time. Carry the civil date in each journaled recalculation, including redo operations that recalculate. Never persist a monotonic timestamp across workers.
2. Parse using `parse_bytes` with `SecurityLimits` and a format hint only, then `EditSession::from_workbook`. Keep cached results until explicit recalc or edit. Check `ensure_editable` and expose truncated content as read-only. Apply `set_eval_limits` across graph and evaluator. Start with the engine defaults of 500,000 steps, depth 64, two seconds and 200,000 materialized range elements. Respect tighter policy. A host watchdog guards non-yielding work outside these checks.
3. Build `GridLayout::for_editor` for editable sheets and `for_sheet` for viewing. Normalize RTL browser scroll to positive logical offsets. Feed a clamped 0.25–4 zoom `Viewport` into `hit_test` and `build_display_list` with the same measured geometry. Delegate sheet mirroring to the layout once. Use `merged_range_at` for active anchor, preserve frozen-pane axes and render via `Renderer::render` with DPR. Project only the visible area plus two rows and columns of overscan per side and the active cell. Preserve focus using `role=grid`, one-based ARIA indices, counts, spans and `aria-activedescendant`.
4. Use stable session axis IDs mapped to engine indices. Refuse stale or missing coordinates. The cloud adapter must supply persistent IDs, protection checks and bound formula references before shared edits. Keep selection local and preserve concurrent drafts as candidates. Link formula bar and inline editor to one draft. Show raw input, isolate formula syntax LTR and respect direction for text. Convert Arabic-Indic digits only in explicit numeric controls. Commit once on Enter or Tab after composition, discard on Escape, and route through `set_cell_input`. Treat untrusted paste as literal unless formula entry is explicit.
5. Return `RecalcReport` status with cell patches. Announce `incomplete()` and distinguish cached values, circular errors and limits. Keep external references inert. Never substitute caller-side JavaScript evaluation. Rebuild affected geometry after layout changes. Unchanged export uses original bytes. Use `write_xlsx` for supported edits with preservation checks. Gate `write_delimited` behind explicit sheet-only conversion, escaping formula-leading fields for safe spreadsheet consumption and warning about lost formatting.

## Tracing and telemetry rules

Emit `grid.open`, `grid.paint`, `formula.recalc`, `clock.invalid` and `sheet.export` with bounded counts, cache state, deadline outcome and duration bucket. Filter engine fields before console formatting, including the existing `sheet` name field in `GridLayout::build_display_list`. Suppress raw inputs, formulas, cell addresses, dates and workbook names.

Use the S00-02 `tracing` console subscriber in each web realm with `request_id`, `op_id`, `region`, `tenant_id`, `workspace_id`, `doc_id` and `actor_id`. Use ephemeral request and operation IDs and leave unavailable identity fields empty. Emit only allowlisted enums and bounded counters. No file appender, global telemetry endpoint, raw exceptions, paths, document text, user identifiers, credentials, cookies, OTPs, capabilities or Vault keys. Assert redaction with injected sentinels in both realms.

### Platform guardrails

Enforce the [eight platform catches](../../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

## Acceptance criteria

- [ ] Browser recalculation runs with injected clocks in edit, graph and evaluator paths. Midnight and deadline tests pass without a native clock trap.
- [ ] The 500k-cell workload has bounded viewport DOM or a clear engine-limit state. RTL pane hit tests and formula entry agree across compositors.
- [ ] Cached, unsupported and incomplete results are distinguishable. No silent formula execution on open or silent truncation on save.
- [ ] Recovery verifies the result or preserves a conflict candidate. Both compressed transfer gates pass.

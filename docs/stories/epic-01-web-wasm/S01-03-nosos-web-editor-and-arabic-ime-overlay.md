# S01-03 — Nosos web editor and Arabic IME overlay

## Metadata

| ID | Wave | Priority | Dependencies | Estimated effort |
|---|---|---|---|---|
| S01-03 | 1 · Web and WASM | P0 | S00-01, S01-01, S01-02 | 8–10 engineering days |

[System design](../../system-design/01-web-wasm-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Preservation and parity](../../spec/02-collab-and-docusign-parity.md)

## User story and bilingual UX

**EN** — As a bilingual author I can type vowel marks, move visually through mixed Arabic and English, undo one composition, and save a DOCX copy. I can recover a draft when the document changes.

**AR** — بصفتي كاتبًا، أريد إدخال الحركات والتنقّل بين العربية والإنجليزية والتراجع عن آخر إدخال وحفظ نسخة من المستند. إذا تغيّر النص أختار «مراجعة المسودة» أو «تجاهلها».

## Exact affected crates and files

Proposed Maktab paths are relative to the workspace root. Brace lists enumerate individual files.

- `crates/maktab-web/src/{app,overlay,graphemes,selection}.rs` and `crates/maktab-web/src/nosos/{mod,toolbar,document,semantics}.rs`, `crates/maktab-web/locales/{ar,en}.json` and `crates/maktab-web/style.css`.
- `crates/maktab-protocol/src/{web.rs,web/text.rs}` and `crates/maktab-wasm/{Cargo.toml,src/lib.rs,src/nosos.rs}`.
- `crates/maktab-web/tests/{graphemes,composition}.rs`, `crates/maktab-wasm/tests/nosos.rs`, `tests/web/{nosos.spec.ts,fixtures/nosos-bidi.json,fixtures/nosos-revisions.docx}`.
- Read-only references at `Nosos@c478dc8`. `nosos-core/src/edit.rs` defines `DocPos`, `DocRange` and `EditSession`. `nosos-core/src/{layout,write}.rs` provide `layout_for_editing` and `write_docx`. `nosos-text/src/lib.rs` defines grapheme clamping, `Affinity` and `Line`. `nosos-render/src/lib.rs` exposes `render_checked`.

## TDD test plan — write first

Land these failing cases before the production changes. Run Rust checks only in GitHub Actions through S00-02. Exercise Chromium, Firefox and WebKit with synthetic documents, pinned fonts, locale, DPR and viewport. Record manual Arabic IME and screen-reader results alongside automated evidence.

1. **Unit.** Assert all legal UTF-16 ↔ UTF-8 stops round-trip for empty text, combining marks across runs, lam-alef, ZWJ families, RTL punctuation, CRLF at import and surrogate pairs. For `بِ😀A` expect `[(0,0),(2,4),(4,8),(5,9)]`. Fuzz corrupt offsets, backward selections and bounded windows. Inserting a kasra after a letter must replace the affected cluster without losing its base.
2. **Browser/WASM.** Use a real worker with a two-page DOCX. Test hit, drag, visual arrows, paragraph split/join, format, clipboard plain text, undo/redo, keyboard toolbar and DOCX reopen. Drive end-before-input, input-before-end, cancellation, blur, paste and non-cancellable events. Count exactly one operation per committed composition, zero on cancellation.
3. **Arabic IME and RTL golden.** Type `مُحَمَّدٌ ABC ١٢3 😀` using a real Arabic keyboard and IME. Compare shaped glyph clusters, caret affinity at a bidi join, disjoint selections, baseline and candidate anchoring at DPR 1 and 2. Verify language toggles and a font swap preserve the draft and reader focus.
4. **Security and budget.** Force a partial render and assert the localized notice. Inject markup as paste, a lone surrogate, floating picture, revision markup, oversized paragraph and compressed archive bomb. Assert inert plain text or controlled errors, original-byte export for untouched files and no lossy save. Verify shell ≤750 KiB and cold Nosos ≤4 MiB.
5. **Worker-crash recovery.** Trap during preedit, immediately before acknowledgement and after acknowledged replacement. Restore selection from logical anchors, preserve draft outside WASM and reject stale geometry. Reapply only after explicit confirmation. Verify a single Undo removes one recovered composition.

## Concrete technical design and implementation order

```rust
struct Boundary { utf16: u32, utf8: u32 }
struct TextPoint { block: u32, byte: u32, affinity: Affinity }
struct Selection { anchor: TextPoint, focus: TextPoint }
struct TextWindow { target: Target, rev: u32, start_byte: u32,
                    text: String, stops: Vec<Boundary>, selection: Selection }
struct Composition { id: u32, base: TextWindow, draft: String }
enum TextEdit { Replace { range: Selection, text: String }, Split(TextPoint),
                MergePrevious(u32), Format(Selection, FormatPatch), Undo, Redo }
trait InputBridge {
    fn from_dom(&self, start: u32, end: u32, backward: bool) -> Result<Selection, Code>;
    fn to_dom(&self, selection: Selection) -> Result<DomRange, Code>;
}
```

1. Open `EditSession::open` or `new_blank(rtl)`, call `ensure_editable` and preserve the untouched bytes. Use `layout_for_editing` and `BodyLine` to map page and line to a paragraph block. A cell needs its row, column and paragraph identity. Never edit a running header or cell as a body offset. Gate unsupported targets to reading mode. Rasterize admitted pages with `render_checked`, announce `PARTIAL_NOTICE` in the selected language whenever `Rendered.partial` is set, and send visible paragraphs, reading order, cell roles and caret rectangles as semantic patches.
2. Build an extended-grapheme index using the same pinned segmentation version as `nosos-text` across concatenated runs. Derive a bounded window only after segmentation. Include origin and terminal stops. Reject ill-formed UTF-16 before conversion. Binary-search stops, add the window byte base and validate against `clamp_grapheme_boundary`. Snap collapsed carets by affinity and ranges outward, restore direction, and delete one whole cluster. Keep anchor and focus distinct. Use `Line::hit`, `visual_step` and `selection` for visual positions. Never reverse text or normalize away marks.
3. Position a labeled native textarea at the CSS caret using the same transform as the canvas. Set paragraph `dir` and `lang`, load verified document faces, suppress duplicate canvas ink and keep native preedit visible. Do not remount the composing node. Freeze revision, selection and text at `compositionstart`. Let native input own interim updates. Suppress shortcuts while composing. Reconcile final DOM value by token across `compositionend` and trailing `input`. Diff whole graphemes against the frozen string. Ignore duplicate final values, preserve distinct subsequent input and emit no edit for cancellation.
4. Send a single `Apply(Op)` for `replace_selection(DocRange, text, format)`. Break typing coalescence on both sides for independent undo. Route ordinary `beforeinput` intents once, use post-input diff when cancellation is unavailable, and let the engine convert line endings. Validate stale targets before mutation. Return committed caret, changed pages and new text window. If stale, retain draft and show a localized review choice. Prevent navigation or export while composition is unresolved.
5. Expose reading and editing modes, paragraphs and table semantics with only one active textbox in the accessibility tree. Return focus after dialogs. Save supported documents with `write::write_docx` via the local broker. Respect revision, comment and preservation checks. Keep Suggesting unavailable until tracked-change serialization and per-user undo pass the collaboration gates. Never flatten a protected file to bypass a writer error.

## Tracing and telemetry rules

Emit `nosos.open`, `ime.commit`, `ime.conflict`, `nosos.layout` and `nosos.export` with direction, operation kind, duration bucket and result. Never capture text windows, input events, code points, keyboard values, clipboard, selections or glyph traces.

Use the S00-02 `tracing` console subscriber in each web realm with `request_id`, `op_id`, `region`, `tenant_id`, `workspace_id`, `doc_id` and `actor_id`. Use ephemeral request and operation IDs and leave unavailable identity fields empty. Emit only allowlisted enums and bounded counters. No file appender, global telemetry endpoint, raw exceptions, paths, document text, user identifiers, credentials, cookies, OTPs, capabilities or Vault keys. Assert redaction with injected sentinels in both realms.

### Platform guardrails

Enforce the [eight platform catches](../../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

## Acceptance criteria

- [ ] The example offsets and randomized round trips pass. No grapheme splits, reversed logical text or duplicate IME commits.
- [ ] Arabic and English keyboard and reader workflows can open, edit, undo, save and reopen a supported DOCX.
- [ ] Lossy exports stay blocked. Unchanged bytes and unresolved drafts survive recovery without replaying a save.
- [ ] Both pixel modes, both size gates and all crash fixtures pass.

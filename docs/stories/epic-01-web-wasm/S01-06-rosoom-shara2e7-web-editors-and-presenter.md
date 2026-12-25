# S01-06 — Rosoom and Shara2e7 web editors and presenter

## Metadata

| ID | Wave | Priority | Dependencies | Estimated effort |
|---|---|---|---|---|
| S01-06 | 1 · Web and WASM | P0 | S00-01 converged renderer, S01-01 through S01-03 | 10–14 engineering days |

[System design](../../system-design/01-web-wasm-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Preservation and parity](../../spec/02-collab-and-docusign-parity.md)

## User story and bilingual UX

**EN** — As an author I can label and connect diagram nodes, arrange slides and present by keyboard. My private notes stay off the audience screen and I can exit presentation without losing edits.

**AR** — أريد تسمية الأشكال وربطها وترتيب الشرائح وتقديمها بلوحة المفاتيح. تبقى «ملاحظات المقدّم» خاصة بي، وأعود إلى التحرير عبر «إنهاء العرض» دون فقدان التعديلات.

## Exact affected crates and files

Proposed Maktab paths are relative to the workspace root. Brace lists enumerate individual files.

- `crates/maktab-web/src/{app,scene,session}.rs`, `crates/maktab-web/src/rosoom/{mod,outline,tools}.rs`, `crates/maktab-web/src/shara2e7/{mod,slides,presenter,audience}.rs`, `crates/maktab-web/locales/{ar,en}.json` and `crates/maktab-web/style.css`.
- `crates/maktab-protocol/src/{web.rs,web/scene.rs}`, `crates/maktab-wasm/{Cargo.toml,src/lib.rs,src/rosoom.rs,src/shara2e7/mod.rs}`.
- `crates/maktab-wasm/tests/{diagram,slides}.rs` and `tests/web/{scene.spec.ts,scene-drag.spec.ts,scene-look.spec.ts,scene-sharp.spec.ts,scene-sharp-drag.spec.ts,presenter.spec.ts,presenter-edit.spec.ts,fixtures/ports.drawio,fixtures/notes.pptx,fixtures/flattened.pptx}`.
- Read-only contracts at `Rosoom@affa254` in `rosoom-core/src/{edit,write}.rs`, `rosoom-render/src/lib.rs` and `Shara2e7@4fdc092` in `core/src/{lib,edit,write}.rs` and `render/src/lib.rs`. S00-01 must align Shara2e7's older renderer dependency before integration.

## TDD test plan — write first

Land these failing cases before the production changes. Run Rust checks only in GitHub Actions through S00-02. Exercise Chromium, Firefox and WebKit with synthetic documents, pinned fonts, locale, DPR and viewport. Record manual Arabic IME and screen-reader results alongside automated evidence.

1. **Unit.** Test page-to-screen and inverse transforms for rotated shapes, zoom and pan, connector port resolution, snap, pointer cancellation, stable IDs after reorder, deleted targets, hidden-slide navigation, timer pause/resume and last slide. Prove the audience DTO has no notes, source bytes or edit capability.
2. **Browser/WASM.** Independently start each worker. Create, move, resize, connect, label, undo, save and reopen a diagram. Add and reorder slides, edit shape text and notes, save and reopen PPTX. Verify popup denial, fullscreen denial, Escape, focus return, keyboard-only alternatives and both pixel transports. Inspect the audience DOM and channel for a synthetic secret note.
3. **Arabic IME and RTL golden.** Compose `مُدْخَل A → ٢` on a node and mixed-direction slide title. Assert one undo per edit, preserved run direction, connector coordinates, slide aspect, isolated slide counters and an RTL outline that does not mirror artwork. Check both reader trees at 200% zoom.
4. **Security and budget.** Test remote SVG resources, scripts, malformed XML, oversized media, invalid transforms, compressed bombs, simplified import, partial render and flattened slides. Deny cross-origin audience connections. Require ≤750 KiB shell and ≤4 MiB cold first document measured separately per engine with no sibling worker. Bound current/next surfaces within the shared cache.
5. **Worker-crash recovery.** Trap during drag, after a committed label, during PPTX export and on slide change. Drop transient ghosts, retain pending text, replay confirmed operations once, freeze or blank the audience surface and require explicit Resume after recovery. Verify notes never appear, including during error handling.

## Concrete technical design and implementation order

```rust
enum SceneTarget {
    Node(PageId, NodeId), Edge(PageId, EdgeId), Shape(SlideId, ShapeId),
}
struct Gesture { target: SceneTarget, start: Point, latest: Point, base_rev: u32 }
enum SceneEdit {
    Move(SceneTarget, Delta), Resize(SceneTarget, Bounds),
    Label(SceneTarget, String, Option<bool>), Connect(PortRef, PortRef),
    MoveSlide(SlideId, u32), Notes(SlideId, String), Undo, Redo,
}
enum PresentState { Editing, Starting, Live, Paused, Recovering, Ended }
struct Presenter { state: PresentState, current: SlideId, elapsed_ms: u64, rev: u32 }
enum AudienceEvent { Frame(FrameMeta), Blank, End }
```

1. Register separate Rosoom and Shara2e7 routes and feature builds behind S01-02. Share only DOM interaction, projection types and the text overlay. Use a single CSS-to-page inverse transform, pointer capture and a reversible local drag ghost. Validate finite transforms and page bounds. Send one revision-bound mutation at pointer release. Cancel on Escape or lost capture. Provide focusable object lists, keyboard nudge, resize, rotate, connect and reorder commands. Keep stable logical IDs through reorder and undo, orphan deleted targets and never silently retarget by index.
2. For Rosoom, open `DiagramSession::from_drawio` or `new_blank`. Map `hit_test_node`, `move_node`, `resize_node`, `rotate_node`, `add_edge` and `resolve_edge_points` through page and object IDs. Edit labels with `set_node_label` or `set_edge_label`. Lower the active page and render using `rosoom_render::viewport_report` with `LocalText`. Expose `Preview.partial` visibly. Preserve original bytes on no-op. Check `import_simplified` before `write_drawio` and offer `write_svg` only as a labeled single-page export. Treat imported SVG as inert worker content, never raw DOM.
3. For Shara2e7, call `shara2e7_core::open` for viewing. Use `DeckSession::import` with a bounded PNG raster callback only for requested editing. Inspect the returned flattened flag and reject truncated imports. Warn before simplified conversion and require a separate copy. Apply slide add, duplicate, move, hide and shape geometry commands by resolved IDs. Use `TextParagraph::reconcile` with `set_shape_paragraphs` for mixed runs and `set_slide_notes` for private notes. Render `single_slide` via `to_deck` and `render_cancellable`. Prefer `thumbnail` for the virtualized slide rail. Save supported changes with `write_pptx_bytes` after preservation checks.
4. Start presentation from a user gesture at a committed revision. Resolve a visible slide sequence, skip hidden slides, handle an empty sequence and pause edits while live. Use a dedicated same-origin audience window with a fixed `/#audience` fragment and fresh MessageChannel. Verify source, exact origin and one-use nonce before handing over the port. Send only the current frame or blank/end event. Keep next-slide preview, elapsed monotonic timer, controls and notes in the presenter window. No source, notes, exception text, URLs or journal on the audience channel. Close port and drop frame leases on exit.
5. If popup or fullscreen fails, present in an inline audience-only view with private DOM removed and notes disabled. Preserve aspect ratio and letterboxing. Provide labeled Next, Previous, Pause, Blank and End controls with Space, PageDown, PageUp and Escape bindings outside IME. Return focus to the initiating control. On disconnect or trap clear the audience frame, pause timing, restart once and restore selection and slide by stable ID. Resume only from explicit input after the revision check.

## Tracing and telemetry rules

Emit `scene.open`, `scene.commit`, `scene.partial`, `present.state` and `scene.export` with engine, action enum, frame mode, duration bucket and fallback reason. Never log labels, SVG/XML, notes, media, raw pointers, windows, port nonce or audience messages.

Use the S00-02 `tracing` console subscriber in each web realm with `request_id`, `op_id`, `region`, `tenant_id`, `workspace_id`, `doc_id` and `actor_id`. Use ephemeral request and operation IDs and leave unavailable identity fields empty. Emit only allowlisted enums and bounded counters. No file appender, global telemetry endpoint, raw exceptions, paths, document text, user identifiers, credentials, cookies, OTPs, capabilities or Vault keys. Assert redaction with injected sentinels in both realms.

### Platform guardrails

Enforce the [eight platform catches](../../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

## Acceptance criteria

- [ ] Draw.io and PPTX edit/save/reopen fixtures pass with Arabic text, keyboard alternatives, stable geometry and one-step undo.
- [ ] Partial, simplified and flattened imports cannot silently overwrite originals. Each route loads only its worker and meets both size gates.
- [ ] No note sentinel reaches audience DOM or channel in normal, fallback, crash or exit paths. Hidden slides are skipped and focus returns on exit.
- [ ] Worker traps preserve acknowledged edits and pending drafts. No file write or presentation is automatically restarted.

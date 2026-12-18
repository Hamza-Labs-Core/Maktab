# S01-04 — Wathaeq PDF viewer, organizer and bounded tiles

## Metadata

| ID | Wave | Priority | Dependencies | Estimated effort |
|---|---|---|---|---|
| S01-04 | 1 · Web and WASM | P0 | S01-01, S01-02, S01-03 input bridge. Region renderer required before tiled release | 9–12 engineering days |

[System design](../../system-design/01-web-wasm-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Preservation and parity](../../spec/02-collab-and-docusign-parity.md)

## User story and bilingual UX

**EN** — As a reviewer I can search an Arabic PDF, zoom, reorder and rotate pages by keyboard, and save an organized copy. I can tell when a page is incomplete or a signature has not been verified.

**AR** — أريد البحث في ملف PDF وتكبير الصفحات وتدويرها وإعادة ترتيبها وحفظ نسخة. أرى تنبيه «عرض جزئي» عند نقص المحتوى و«تعذّر التحقق» عندما لا يمكن التحقق من التوقيع.

## Exact affected crates and files

Proposed Maktab paths are relative to the workspace root. Brace lists enumerate individual files.

- `crates/maktab-web/src/{app.rs,wathaeq/mod.rs,wathaeq/viewer.rs,wathaeq/organizer.rs,wathaeq/search.rs,wathaeq/semantics.rs}`, `crates/maktab-web/locales/{ar,en}.json`.
- `crates/maktab-protocol/src/{web.rs,web/pdf.rs}` and `crates/maktab-wasm/{Cargo.toml,src/lib.rs,src/wathaeq/mod.rs,src/wathaeq/tiles.rs,src/wathaeq/slots.rs}`.
- `crates/maktab-wasm/tests/{pdf_tiles,pdf_organizer}.rs`, `tests/web/{wathaeq.spec.ts,fixtures/arabic-rotated.pdf,fixtures/partial.pdf,fixtures/signed.pdf}`.
- Upstream implementation dependency at `Wathaeq@8c2936d`. Extend `wathaeq-render/src/lib.rs` beside `render_checked_with_cache` with a bounded region API. `wathaeq-core/src/{pages,document,search,security,preflight,writer}.rs` are reference contracts. `EditablePageSummary` does not expose the private slot ID. Maintain adapter IDs for supported edits.

## TDD test plan — write first

Land these failing cases before the production changes. Run Rust checks only in GitHub Actions through S00-02. Exercise Chromium, Firefox and WebKit with synthetic documents, pinned fonts, locale, DPR and viewport. Record manual Arabic IME and screen-reader results alongside automated evidence.

1. **Unit.** Property-test inverse transforms for non-zero crop origins, fractional zoom, four rotations and DPR 1–3. Stitch adjacent tiles and compare with a small reference page. Check border pixels, clipping, checked overflow, LRU release, slot permutations, undo/redo and rejection of deleting the last page.
2. **Browser/WASM.** Open, search, pan, zoom, rotate, move, delete, undo, save a copy and reopen. Compare page order, labels, reading text and highlights for bitmap and RGBA paths. A delayed tile from the old view must be closed. Test image-only page status and keyboard alternatives to drag.
3. **Arabic IME and RTL golden.** Compose `الْعَقْد` in the search box, query without marks and verify original glyph boxes on the rotated page. Test page jump with `١٢` and `12`. RTL controls must preserve the PDF's physical axes and document order.
4. **Security and budget.** Test password cancel, encrypted-save refusal, signed and restricted PDFs, blocked action links, recursive forms and oversized scans. Instrument a 32 MP page at high zoom. No page-sized backing surface or full-render-then-crop allowed. Verify 512 px tiles plus bleed, ≤32 MiB live frame cache, ≤750 KiB shell and ≤4 MiB cold viewer.
5. **Worker-crash recovery.** Trap mid-tile, after page reorder acknowledgement and during save. Invalidate all leases and stale slot replies, reopen and replay once, reprompt for passwords, restore page by slot and confirm no repeated disk write.

## Concrete technical design and implementation order

```rust
struct PageSlotId([u8; 16]);
struct Slot { id: PageSlotId, source_page: u32, rotation: u16 }
struct TileKey { slot: PageSlotId, rev: u32, scale_q: u32, rotation: u16,
                 crop: CropKey, x: u32, y: u32, options: u32, font_epoch: u32 }
struct RegionPx { left: u32, top: u32, width: u32, height: u32, bleed: u8 }
enum PdfEdit { Reorder(Vec<PageSlotId>), Rotate(Vec<PageSlotId>, i16),
               Delete(Vec<PageSlotId>), Undo, Redo }
trait RegionRenderer {
    fn render_region_checked(&self, doc: &Document, page: usize, scale: f32,
        options: RenderOptions, region: RegionPx, cancel: &AtomicBool)
        -> wathaeq_core::Result<Rendered>;
}
```

1. Open bounded bytes with `EditSession::open` or transient `open_with_password`. Check `base_document().security_report()`, permissions, page count and boxes. Never store passwords in a journal. Build a deterministic slot vector from the source page order and session seed. Resolve slots to zero-based positions at the requested revision. Consult `page_summaries` for effective dimensions and rotation. Keep a parallel slot history for undo/redo. Reject unsupported source projections instead of guessing a base page.
2. Add the upstream region API before enabling deep zoom. Reuse `preflight_page` and existing inherited resource, image, recursion, stream and operation limits. Calculate full rotated bounds as checked geometry only. Prepend translation by the negative expanded tile origin to the existing whole-page transform and allocate the render context only for clipped 512×512 device pixels plus one-pixel bleed per edge. Clip output to the interior. Apply initial PDF rotation exactly once, then organizer delta and view rotation. Propagate partial reasons and resolution clamps. The existing checked whole-page path is acceptable only for separately bounded thumbnails.
3. Queue visible tiles nearest the viewport center first, then one margin ring within budget. Track session, generation and view outside `TileKey`. Cancel superseded jobs between tiles. Limit two outstanding transfers, evict LRU surfaces before admitting new ones and count decode scratch separately. Wathaeq emits straight RGBA8. Show partial-page warnings in the DOM, preserve reading access and never silently present a reduced preview as complete.
4. Project bounded `page_text` into navigable page sections. Run `find_matches_bounded` against original page text and use returned source offsets for highlight geometry. Mark capped results. Keep sensitive query strings in memory, disable active actions and require user confirmation for a classified safe external link. Mirror toolbar layout only. Expose keyboard move earlier/later, rotate, delete with confirmation and undo. Publish page position changes to a polite live region.
5. Validate complete unique permutations and rotation multiples of 90 before `reorder_pages`, `rotate_pages` or `delete_pages`. Commit the slot mapping only on success. Carry normalized slot-relative rectangles for future anchors. Unchanged export is byte-identical. Use `save_bytes(SaveMode::Incremental)` for supported changes to unsigned permitted files. Warn that incremental deletion retains prior bytes and cannot serve as redaction. Keep signed files read-only pending revision-aware verification and DocMDP policy. Never interpret `SignatureSummary.verified = false` as cryptographic evidence of tampering or validity. Disable silent decryption, compact rewrites of signed files and export of restricted views.

## Tracing and telemetry rules

Emit `pdf.open`, `pdf.preflight`, `pdf.tile`, `pdf.organize` and `pdf.save` with tile dimensions, cache outcome, partial-reason enum, operation kind and elapsed bucket. Suppress page text, labels, queries, coordinates tied to a document, links, signature identities and passwords.

Use the S00-02 `tracing` console subscriber in each web realm with `request_id`, `op_id`, `region`, `tenant_id`, `workspace_id`, `doc_id` and `actor_id`. Use ephemeral request and operation IDs and leave unavailable identity fields empty. Emit only allowlisted enums and bounded counters. No file appender, global telemetry endpoint, raw exceptions, paths, document text, user identifiers, credentials, cookies, OTPs, capabilities or Vault keys. Assert redaction with injected sentinels in both realms.

### Platform guardrails

Enforce the [eight platform catches](../../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

## Acceptance criteria

- [ ] A 32 MP fixture scrolls and zooms within the tile and cache limits. Both compositors pass rotation and seam tests.
- [ ] Keyboard and pointer organization agree after undo and save/reopen. Arabic search highlights map to the original text.
- [ ] Security limits, partial previews and unverified signatures remain visible. Restricted, signed and encrypted fixtures cannot be silently rewritten.
- [ ] Trap recovery restores slot order and viewport. Both transfer budgets pass.

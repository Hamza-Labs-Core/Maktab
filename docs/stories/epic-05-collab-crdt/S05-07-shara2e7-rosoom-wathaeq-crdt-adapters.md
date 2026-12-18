# S05-07 · Shara2e7, Rosoom and Wathaeq collaboration adapters

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S05-01 through S05-03, trusted revision verifier before enabling signed PDF mutation |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a presenter, diagram author or PDF reviewer, I can collaborate on the same objects offline without losing slide content, breaking connectors or invalidating signed files.

**AR** <span lang="ar" dir="rtl">بصفتي مقدّم عرض أو مصمّم مخططات أو مراجع مستندات، أريد التعاون دون اتصال مع الحفاظ على محتوى الشرائح وروابط الأشكال وسلامة الملفات الموقّعة.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-collab/src/{shara2e7,rosoom,wathaeq}/mod.rs` plus `shara2e7/transform.rs`, `rosoom/routing.rs`, `wathaeq/{overlay,signature_guard}.rs` and `src/anchors.rs`.
- `crates/maktab-protocol/src/collab/canvas.rs`, `crates/maktab-server/src/collab/canvas_validation.rs`, `crates/maktab-sdk/src/collab/canvas.rs` and `crates/maktab-mobile-core/src/canvas.rs`.
- `crates/maktab-collab/tests/{slide_merge,diagram_route,pdf_guard}.rs`, `tests/fixtures/{pptx,drawio,pdf}/` and `fuzz/fuzz_targets/canvas_ops.rs`.
- Shara2e7 `2053a6d` [editable slide](../../../../Shara2e7/core/src/edit.rs#L694) and [raster path](../../../../Shara2e7/core/src/edit.rs#L780). Rosoom `85cd614` [node/edge types](../../../../Rosoom/rosoom-core/src/edit.rs#L703) and [orthogonal elbows](../../../../Rosoom/rosoom-core/src/edit.rs#L425).
- Wathaeq `8c2936d` [summary status](../../../../Wathaeq/wathaeq-core/src/security.rs#L4028), [incremental writer](../../../../Wathaeq/wathaeq-core/src/writer.rs#L1258) and [PdfBuilder](../../../../Wathaeq/wathaeq-core/src/writer.rs#L232).

## Concrete Technical Design

### 1. Implement shared identity, gestures and anchors

```rust
struct Transform { x: i64, y: i64, w: u64, h: u64, angle: i32,
    flip_x: bool, flip_y: bool, pivot: Point }
struct Edge { id: EdgeId, from: (NodeId, PortId), to: (NodeId, PortId),
    waypoints: Vec<Point>, style: EdgeStyle, label: TextId }
struct PageSlot { id: PageSlotId, source: Digest, page: ObjectRef, crop: Rect, rotation: Rotation }
struct Annotation { id: AnnotationId, slot: PageSlotId, bounds: NormalizedRect,
    strokes: Vec<StrokeId>, author: UserId, thread: ThreadId }
enum Anchor { Shape(SlideId, ShapeId), Graph(PageId, NodeOrEdge), Pdf(PageSlotId, NormalizedRect) }
enum PdfAction { SidecarOnly, IncrementalAllowed, Denied(Reason) }
trait CanvasAdapter {
    fn validate(&self, base: &Projection, intent: &CanvasIntent) -> Result<EffectSet>;
    fn project(&self, at: &Stamp) -> Result<Projection>;
}
```

Assign persistent logical IDs at import. Use immutable blob references for media. Share only transient pointer, selection and 15–20 Hz drag ghosts over `maktab.collab.v1` PRESENCE. Send one typed OFFER + raw UPDATE per drop or completed stroke. Revalidate all staged operations on server, including hidden descendants. Scope undo to the initiating peer. Deleted targets orphan threads and invalidate pending gestures. Preserve resolve/reopen, authorized replies and explicit reattachment. Never auto-attach by nearest coordinates.

### 2. Shara2e7

- Store `MovableList<SlideId>` with slide metadata, notes and master/theme refs, plus a logical `MovableTree<ShapeId>` for shape and group z-order. Store rich text separately from geometry. Reject parent cycles and impossible group references. A move changes placement while preserving shape identity and anchors.
- Use integer native units and bounded rotation. Persist the full transform as one scalar record in a versioned claim map, never independent x/y/rotation registers. Select a causally later record or break concurrency by stable peer/counter order. Retain losing versions for history. A deleted target cannot be resurrected by a stale drag.
- Record `RasterProtected{part, source_digest, reason}` from import provenance. The UI marks the slide as a preview. Server forbids shape mutation, replacement or destructive conversion even if a fallback appears as a normal image. Allow external threads and safe reorder only when source relationships survive. Verify untouched native slide parts and linked media before publishing. An explicit flattened copy is a separate derivative.

### 3. Rosoom

- Keep `MovableList<PageId>`, one `MovableTree<NodeId>` per page and a separate edge map. Allow graph cycles while rejecting containment cycles. Resolve endpoints by node and port ID. A deleted endpoint creates a visible dangling edge with its original reference and an orphaned dependent thread. Require explicit reattachment. Preserve authored waypoints.
- Transform nodes into quantized world coordinates with a fixed rounding rule. Use a versioned grid, stable port order and clearance, sorted obstacle IDs and a bounded orthogonal search. Rank by Manhattan length, bend count, then lexicographic point list. Simplify collinear points deterministically. Exceeding the search budget yields a flagged deterministic elbow fallback. Reject overflow. Automatic routes are derived caches keyed by geometry and router version. Never replicate computed elbows as user edits.
- Recompute only edges affected by node, ancestor or obstacle changes. Preserve original shape and edge XML when unchanged. Include rotated ports, labels and manual bends in projection goldens.

### 4. Wathaeq

- Pin immutable PDF bytes by hash and revision. `MovableList<PageSlotId>` orders page references. Duplicating a page mints a new slot and independent overlay. Store annotations and threads separately. Convert pointer geometry through inverse zoom, crop and rotation to unrotated crop coordinates normalized in millionths. Reject out-of-range or degenerate bounds. Preserve slot IDs across reorder. Removing a slot orphans its threads.
- Ask the verification service for a proof scoped to source digest, revision, prior ByteRanges, DocMDP, FieldMDP, current envelope freeze and proposed action. Recheck on open, local edit, server admission and export. A summary flag, missing proof or stale verification cannot authorize a PDF write. An invalid proof blocks modification and displays an explicit status. For permitted reviews keep service-only annotations visibly separate from the signed file.
- Block signed page reorder/removal and frozen-envelope mutation. Do not infer annotation permission from form-fill permission. Require explicit verifier approval for each incremental change. Check locked fields and all earlier revisions, append without changing signed bytes, reopen, verify each previous covered byte range and publish a new immutable artifact only on success. Keep signing and key use outside the collaboration engine.
- Use bounded region tiles on mobile and stream scanned pages. For cross-app PDF export pin an authorized conflict-free source version and font pack, render through PdfBuilder, verify the output and bind Drive/Open/Send for Signature to the same immutable digest.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Slides.** Reorder slides offline, concurrently drag/rotate one shape, move a parent and edit a label. Require one intact transform, retained text and correct anchor. Exercise stale ghost, rejected raster replacement, protected relationship and unchanged PPTX byte equality.
2. **Diagrams.** Golden-test rotated ports, obstacle ties, cycles, manual waypoints, missing endpoints and search exhaustion. Compare exact paths across native/WASM, randomize map iteration and merge schedules. Verify no routing-only WAL write.
3. **PDF.** Repeat, rotate, remove and reorder slots. Round-trip normalized bbox positions across zoom levels. Test unsigned, unknown, invalid, certified, field-locked and frozen revisions, stale proof and simulated failed final verification. Original bytes and every existing covered range must survive. Measure mobile memory with a 32 MP tile source and ten-page scan.
4. **Convergence and chaos.** Run three offline replicas per app with reordered and duplicated batches, ACK loss, process death and a shallow reset. Compare semantic hashes, orphan sets and native outputs. Use Arabic `شَرْح ٣ A2` with harakat, bidi labels, RTL notes, diagram edge text and PDF replies. A denied edit never enters the committed head.
5. **Fuzz.** Bound tree depth, cyclic moves, extreme transforms, malformed object refs, invalid crops, stroke counts, route grids and oversized media. Untrusted inputs must return typed errors without partial publication.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Trace `slide.transform`, `slide.raster_guard`, `diagram.route`, `anchor.orphan`, `pdf.permission` and `pdf.reverify` with adapter, outcome, routing steps, fallback count, revision number and guard code. Exclude coordinates, text, strokes, source hashes, signature contents and certificate subjects.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] Slides and shapes keep identity on reorder. Transform races never create mixed geometry. Rasterized native content remains protected.
- [ ] Equivalent graphs route identically on all targets. Deleted endpoints and comment anchors require manual reattachment.
- [ ] PDF overlays remain independent of signed content. Only explicitly permitted and reverified incremental changes publish.
- [ ] All three adapters preserve clean native bytes and selective undo. Cross-app PDF handoff uses a pinned version and verified digest.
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

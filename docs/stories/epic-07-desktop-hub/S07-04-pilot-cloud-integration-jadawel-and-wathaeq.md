# S07-04 — Pilot cloud integration in Jadawel and Wathaeq

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** Opening a local file never uploads it. The cloud parts appear only for a shared document, starting with a Share button.

## Implementation status • 2026-12-26

**In progress.** The Maktab harness uses `maktab-desktop/pilot`, `maktab-sdk/cloud`, the collab projections and `PilotChrome`. The existing CI workflow runs the pilot and adapter tests on the three desktop platforms alongside all five synthetic Slint hosts. The pre-change baseline is `4c83c031b21f011c71d0e0be4b59eaa306ffdd58`. No pre-change failing CI run was captured. See the [native integration checklist](../../../crates/maktab-desktop/PILOTS.md).

Keep rollout disabled until real regional ACL, CRDT, export and Sign transports, the two native host PRs and the release evidence below are in place. The harness uses supplied CRDT ordering, authenticated permissions and PDF bytes. It does not establish a workbook workload verdict, native preservation, verification, domestic deployment or a successful regional signing operation. Keep acceptance criteria open until verified.

## Metadata

| Field | Plan |
|---|---|
| Epic | 7 · Desktop Cloud SDK, shared Slint UI kit and optional Hub |
| Wave | Desktop pilot · Jadawel then Wathaeq |
| Priority | P0 |
| Estimated effort | 12–18 engineering days, planning estimate |
| Dependencies | S07-01/02/03, S00-03 workbook verdict, regional ACL/Drive/Collab and Sign fixtures, stable axis and PDF preservation adapters |
| Scope | Windows, macOS, Linux · Slint =1.19.1 · [Epic design](../../system-design/07-desktop-sdk-hub-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** — As a reviewer of budgets and contracts, I want comments to stay on the right cells and PDF pages, offline edits to survive a restart and signature requests to use the version I reviewed.

**AR** — بصفتي مراجعًا للميزانيات والعقود، أريد أن تبقى التعليقات مرتبطة بالخلايا وصفحات ملف PDF الصحيحة، وأن تُحفظ تعديلاتي عند انقطاع الاتصال، وأن يُطلب التوقيع على النسخة التي راجعتها.

## Affected Repos, Crates & Files

- Jadawel 12c0e94 · `crates/jadawel/{Cargo.toml,src/main.rs:191}`, `crates/jadawel-slint/{Cargo.toml,build.rs,ui/jadawel.slint,ui/editor.slint,ui/viewer.slint,src/lib.rs:1580,src/editor.rs:42,src/cloud.rs,tests/cloud.rs}`, `crates/jadawel-core/src/edit.rs:109`.
- Wathaeq 8c2936d · `wathaeq/{Cargo.toml,src/main.rs:1614,src/main.rs:1827}`, `wathaeq-slint/{Cargo.toml,build.rs,src/lib.rs:542,ui/viewer.slint,src/cloud.rs,tests/cloud.rs}`, `wathaeq-core/src/pages.rs:1521` and `wathaeq-core/src/security.rs:4028`.
- Maktab · `crates/maktab-sdk/src/adapter.rs`, `crates/maktab-collab/src/adapters/{jadawel,wathaeq}.rs`, `crates/maktab-slint/src/bridge.rs`, `crates/maktab-desktop/tests/pilot.rs`, `.github/workflows/desktop.yml`.

Paths are repo-relative. Maktab paths and new host modules are planned changes. Preserve existing local defaults. Enable the optional `cloud` feature explicitly in official connected distributions.

## Concrete Technical Design

### 1. Add opt-in composition at the window boundary

Forward binary cloud to the host Slint crate and optional desktop runtime. Gate Slint build imports and SDK ports independently of core/render. Retain Jadawel's build.rs edition, rerun inputs and SLINT_EMIT_DEBUG_INFO. Give Wathaeq a feature-selected connected shell around WathaeqViewer while keeping its original local macro. Connected signed-out mode uses an inert account entry. Do not upload CLI input, open a mirror or auto-resume at startup.

```rust
trait CloudDocumentAdapter {
    fn capabilities(&self) -> Capabilities;
    fn capture(&mut self, edit: CommittedEdit) -> Result<LocalBatch, AdapterError>;
    fn apply_remote(&mut self, patch: ProjectionPatch) -> Result<(), AdapterError>;
    fn anchor(&self, selection: Selection) -> Option<StableAnchor>;
    fn project(&self, anchor: &StableAnchor) -> AnchorGeometry;
    fn viewport(&self) -> Viewport;
    fn follow(&mut self, target: Viewport, origin: PeerId) -> FollowResult;
    fn freeze(&self, version: VersionId) -> Result<SnapshotRef, AdapterError>;
}
```

Implement over UI-owned sessions. Tag operations by account generation, instance, epoch, base version, peer, op ID and origin. Only successful local domain commits emit edits. Remote application, render refresh, temporary pointer motion and Follow never re-enter capture. Preserve native undo for local files and selective peer undo for collaborative documents. Keep the immutable source, CRDT, preservation manifest and native projection. Export unchanged originals verbatim and block unsupported destructive rewrites.

Bind AccountSwitcher to explicit authentication. Bind SyncPill to Dirty → OnDevice → Synced or Recovery. CollaboratorStack starts Follow and PresenceOverlay renders passive clipped markers. Cancel on local scroll, pan, zoom, edit, Escape or peer loss before processing queued remote view changes. ShareDialog enforces roles and separate Signer capability. CommentsDrawer resolves anchors, mentions without granting access and manual reattachment. HistoryPanel compares immutable versions and restores a new head. RequestSignaturesButton emits the reviewed version ID only.

### 2. Jadawel pilot first

Bind the viewer through JadawelController and the editor through bind_editor and its private Editor.session. Add a narrow hook after validated EditSession transactions. Translate visible A1 coordinates to SheetId + stable RowId/ColId endpoints before leaving the session. Store bound reference identities for formulas, merges, array ranges, locks and comments. Apply concurrent insert/delete in CRDT order and reproject to the visible grid. Deleted anchors become orphaned. Resolve filtered or hidden cells as hidden rather than deleted.

Keep filter/sort viewport preferences per user. Only explicit named view sharing persists them. Map frozen panes, RTL sheet layout and zoom to clipped range boxes. Show soft peer editing indicators. Client and server both enforce protected sheets/ranges. Preserve concurrent same-cell formula alternatives with provenance until an authorized resolution emits a new operation. Reject stale lock generations into recovery. Keep partial workbook/export guards. Confirm the S00-03 500k-cell workload verdict before enabling larger workbooks.

### 3. Wathaeq pilot second

Integrate Session and window, window_editable, window_locked and window_locked_editable in `wathaeq-slint/src/lib.rs:1953–1998`. Preserve standalone input limits, password handling, page organizer and render budgets. Never pass passwords to the cloud adapter. Keep locked or truncated material out of editable sync and signing. Use stable PageSlotId for page occurrences, normalized crop-relative bbox and annotation identity. Invert rotation and zoom before capture. Apply crop, rotation, viewport and scale on projection. Reorder keeps identity, copies allocate fresh IDs and removal orphans comments. Use bounded visible region tiles. Presence pointers never enter PDF content or thumbnails.

Pin the reviewed server version and digest. For spreadsheets request immutable PDF export through Wathaeq PdfBuilder. For existing PDFs preserve revision bytes and respect DocMDP/FieldMDP restrictions. Show the exact PDF preview and bind confirmation to its digest. If the version changes, require a new review. Start a single idempotent regional Sign draft only online, authorized and synchronized. Keep signing keys external. Report verification unavailable until revision-aware cryptographic verification exists. Never promote SignatureSummary.verified = false to a success state.

### 4. Close, resume and rollback

Pass only owned DTOs to the lazy Tokio worker. Deliver via Weak::upgrade_in_event_loop with generation and sequence checks. The SDK atomically writes the outbox and projection in SQLite ≥3.51.3 WAL before returning OnDevice. Bound queues and block further cloud mutations on failed persistence without clearing dirty state. Flush locally on close. Shared processes append independently and defer drain to `lease(sync,owner_uuid,fence_i64,expires_ms)` with 15 s TTL, 5 s renew and guarded ACK. IPC v1 `Wake(scope_handle,change_seq)` is a hint. No Hub dependency.

Require the signed workspace binding and valid offline grant. Connect directly to the regional data plane. Watermarked tile viewers cannot download, cache, print, copy, export or sign. Keep regulated Saudi identity and operations domestic. Roll out per host and region. Disable the affected integration on corruption, leakage, benchmark breach or unsupported preservation, retaining sealed pending work for compatible recovery.

## TDD & Regression-Gate Test Plan

### Write these failing tests first

1. Add two-actor Jadawel fixtures with concurrent row and column inserts, deleted comments, merged cells, overlapping formulas, selective undo, named filters and protected ranges. Compare convergence hashes, candidate preservation, RTL frozen-pane geometry and original byte equality.
2. Add Wathaeq fixtures with repeated, rotated, cropped and reordered pages. Confirm orphaning, tile budgets, locked-window behavior, permission denial, untouched signed revisions and exact source bytes when unchanged. Keep the verified=false path visibly unavailable.
3. Exercise two processes per pilot and cross-app export. Lose an ACK, close offline, resume, take over the fence and receive duplicate frames. Assert no dropped edits or duplicate signing draft. Simulate failed local commits and verify the close prompt retains the dirty session.
4. Switch accounts during render, sign or Follow. Drop stale events and prevent implicit upload. Verify expired offline permission, restricted tiles, region redirect refusal, no foreign Saudi requests and recovery from an obsolete epoch.
5. Compare both languages and keyboard paths across both pilots. Run a rollback with a populated outbox and reopen under a compatible binary. Gate Wathaeq expansion on Jadawel evidence.

### Suite-wide gates

Run verification only in GitHub Actions. Freeze the pre-change fixtures and record failing new tests before implementation. Preserve existing assertions, golden images, test clocks and platform ownership. Run all five native suites in local-default and connected signed-out configurations on Windows, macOS and Linux. Until a host has cloud wiring, run its unchanged suite and a connected harness against the proposed boundary. Require the real matrix before that host ships.

| Host | Existing regression anchors |
|---|---|
| Wathaeq | `wathaeq/tests/viewer.rs` custom Headless platform and `wathaeq-slint/tests/session.rs` |
| Jadawel | `crates/jadawel-slint/tests/{slint_ui_tests,editor,event_loop_tests,editor_event_loop}.rs` no-loop, mock-time and system-time backends. Preserve SLINT_EMIT_DEBUG_INFO for release accessibility checks. |
| Nosos | `nosos/tests/{viewer,editor,partial}.rs` custom platforms and `nosos-slint/tests/{session,editor}.rs` including no-loop editor tests |
| Shara2e7 | `slint/src/lib.rs` no-loop tests and `slint/src/editor/tests.rs` TestingBackend with mock_elapsed_time |
| Rosoom | `rosoom-slint/tests/{viewer,editor,worker}.rs` no-loop and real event-loop tests plus `src/editor.rs` unit cases in that crate |

- **Startup benchmark.** On matched runners interleave at least 30 fresh launches per host, OS, build and scenario against the frozen release baseline. Use identical fonts, backend, fixture and cache preparation. Time process spawn to first usable local document frame and report median and p95. Require both ≤105% of baseline for default and connected signed-out builds. Instrument network, DNS, keychain, portal-secret, runtime and mirror opens. Require zero cloud calls while signed out.
- **Multi-file safety.** Select two valid editable files including a writable second file, spaces, Arabic and flag-like names. Exercise OS item lists and the receiver fallback. Expect two isolated opens, zero snapshot/export calls and unchanged hashes, sizes and modification times. Reject extra operands in single-item mode. Reproduce the hazardous raw pair in Shara2e7 and Rosoom on disposable fixtures and require fail-closed behavior after S07-02. Keep explicit snapshot output tests.
- Retain the Wave 0 portable-core wasm32, iOS and Android checks, Clippy, dependency policy, fuzz and CodeQL gates. Archive red/green results, timing samples, file hashes and sanitized logs.

### Cross-epic release checks

Apply all eight [platform invariants](../../spec/00-master-platform-spec.md#3-eight-mandatory-pre-build-catches-hard-invariants) as release dependencies. Verify evidence from the owning teams where work is outside desktop scope.

1. For me-ksa separate standard electronic acceptance from regulated Nafath + domestic DGA provider and PAdES-B-LT. A foreign AATL seal alone cannot satisfy that tier.
2. Isolate every selected file. Shara2e7 and Rosoom must never infer snapshot output from a second input.
3. Keep signing keys in external HSM/CSC services. Reject the cms 0.2.3 builder path to rsa <0.10 under RUSTSEC-2023-0071.
4. Use approved regional deployments, including Riyadh/Jeddah for Saudi data. Disallow unverified Fly.io GCC and AWS Bahrain/UAE routes.
5. Target-gate the tracing-appender dependency itself off wasm32 in wathaeq-core and jadawel-core.
6. Check converged nosos-text c478dc8 and rosoom-render 85cd614 pins and versioned shared font packs. Retain native offline fonts.
7. Require RFC 8252 desktop loopback or registered reverse-domain fallback, verified mobile links and no OAuth on maktab://.
8. Carry Wathaeq bounded region tiles, streaming scan assembly and revision-aware verification as upstream gates. Never infer verification from the current placeholder.

## Tracing & File Logging

Emit adapter.attach, sheet.rebind, formula.conflict, pdf.anchor, projection.apply, preservation.block, version.freeze and sign.handoff with host, capability class, version generation, operation count, duration and outcome. Compose existing Jadawel and Wathaeq logger initialization once. Suppress legacy path and free-form error fields in connected telemetry. Never record formulas, cells, PDF bytes, document hashes, passwords or signer identity.

Use one maktab-telemetry subscriber per process. Include request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id when available as scoped opaque values. Omit sensitive identifiers under restrictive policy. Write daily rotating JSON files with a size cap and seven-file retention in a private, policy-approved MAKTAB_LOG_DIR or local app state directory. Retain the flush guard. Gate the file sink and its dependency off wasm32. Keep me-ksa diagnostics local to authorized devices with no foreign export. Inject canary plaintext, names, paths, URLs, tokens, cookies, OTPs, passcodes, capabilities and Vault keys. Verify none appears in spans, errors or rotated files. Test unwritable directories and log queue saturation without blocking edits.

## Acceptance Criteria

- [ ] Jadawel passes stable-axis, concurrent formula, filter, lock, preservation and peer-local undo tests before Wathaeq rollout.
- [ ] Wathaeq retains locked and partial safeguards, maps page occurrences correctly and never claims unverified signatures are trusted.
- [ ] Both hosts recover edits after process loss, prevent cross-account updates and expose synchronized status only after durable ACK.
- [ ] An authorized request freezes the reviewed version, produces one immutable PDF handoff and respects assurance and region policy. Neither local save nor file activation uploads a document.
- [ ] Attach CI evidence for all five regression suites, ≤5% startup regression, zero signed-out cloud I/O and isolated multi-file activation. Record upstream blockers explicitly before release.

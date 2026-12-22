# S07-05 — Roll out Nosos, Shara2e7, Rosoom, optional Hub and installers

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** The Hub shows shared documents and local recent files instead of a cloud drive. There is no folder syncing to monitor.

## Metadata

| Field | Plan |
|---|---|
| Epic | 7 · Desktop Cloud SDK, shared Slint UI kit and optional Hub |
| Wave | Desktop rollout · after both pilots |
| Priority | P0 for standalone apps and installers · P1 for optional Hub |
| Estimated effort | 16–24 engineering days, planning estimate |
| Dependencies | S07-01 through S07-04, preservation fixtures, signed identities, regional policy and update channels |
| Scope | Windows, macOS, Linux · Slint =1.19.1 · [Epic design](../../system-design/07-desktop-sdk-hub-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** — As a desktop user, I want to review text, slides and diagrams with teammates, keep private comments off the projector and open any supported file whether or not I install the Hub.

**AR** — بصفتي مستخدمًا لتطبيقات سطح المكتب، أريد مراجعة النصوص والعروض والمخطّطات مع فريقي دون ظهور التعليقات الخاصة على شاشة الجمهور، وفتح الملفات سواء ثبّتُّ تطبيق «مكتب» المركزي أم لا.

## Affected Repos, Crates & Files

- Nosos c478dc8 · `nosos/src/main.rs:166`, `nosos-slint/src/{lib.rs:671,editor.rs:130,cloud.rs}`, `nosos-slint/ui/{viewer,editor}.slint`, `nosos-core/src/write.rs:191`, `nosos-slint/tests/cloud.rs`.
- Shara2e7 2053a6d · `viewer/src/main.rs:306`, `slint/src/{lib.rs:25,editor.rs:521,editor/preview.rs:181,editor/tests.rs,cloud.rs,viewer.slint,editor.slint}`, `slint/tests/audience_isolation.rs`.
- Rosoom 85cd614 · `rosoom-slint/src/{bin/rosoom.rs:5,lib.rs:186,editor.rs:779,cloud.rs,editor.slint,viewer.slint}`, `rosoom-slint/tests/cloud.rs`. Include host Cargo.toml and connected Slint build scripts in all three repos.
- Maktab · `crates/maktab-collab/src/adapters/{nosos,shara2e7,rosoom}.rs`, `crates/maktab-desktop-hub/{Cargo.toml,src/main.rs,src/launcher.rs,src/monitor.rs,ui/hub.slint,tests/standalone.rs}`, `crates/maktab-desktop/src/{activation,ipc}.rs`, `packaging/{windows/AppxManifest.xml,macos/Info.plist,macos/Maktab.entitlements,linux/*.desktop,linux/*.yml}` and `.github/workflows/desktop-release.yml`. Package the Jadawel and Wathaeq pilots through this same pipeline.

Paths are repo-relative. Maktab paths and new host modules are planned changes. Preserve existing local defaults. Enable the optional `cloud` feature explicitly in official connected distributions.

## Concrete Technical Design

### 1. Reuse the pilot interface and gate each host

Implement the S07-04 CloudDocumentAdapter over the existing editor and viewer controllers. Preserve all eight methods with shared SDK DTOs.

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

Select a connected shell at compile time. Keep local builds on existing Slint macros and activation-only safety. Use AccountSwitcher, SyncPill, CollaboratorStack, PresenceOverlay, ShareDialog, CommentsDrawer, HistoryPanel and RequestSignaturesButton only on authorized host controls. Link Follow to remote scroll, zoom and location. Local navigation, edit, Escape, disconnect or target loss immediately cancels it. Recheck account generation, instance and sequence inside Weak::upgrade_in_event_loop. Never send Slint objects to Tokio. Retain peer-local undo, no-echo remote projection, protected recovery branches, byte-identical unchanged originals and manifest-based refusal of destructive conversion.

Require explicit sign-in or resume, regional grants and capability checks. No implicit upload or cloud startup probes. Save durable edits to the scoped encrypted SQLite ≥3.51.3 WAL outbox before indicating OnDevice. Never queue presence. Compare versions inline or side-by-side and restore as a new head. Export a reviewed frozen version via Wathaeq PdfBuilder for regional Sign. Keep restricted views free of local originals and export.

### 2. Expand in order

1. **Nosos.** Attach to EditorController::attach and viewer Session. Resolve StickyIndex endpoints against the layout generation, handle IME composition and Arabic bidi caret affinity, and orphan deleted anchors. Map Editing, Suggesting and Viewing to permissions. Use attributed insert, delete and formatting proposals with thread IDs. Gate individual and bulk accept/reject to Owner or Editor. Keep the existing tracked-change DOCX save refusal, including bilingual notice, until preservation tests prove lossless w:ins, w:del and w:rPrChange round trips. Offer safe recovery without flattening.
2. **Shara2e7.** Bind DeckSession after validated commands. Use SlideId + ShapeId, normalized slide coordinates and 15–20 Hz transient ghosts. Preserve unsupported content and flattened-import warnings. Restrict kit creation to editor and presenter controls. In both viewer `slint/src/lib.rs:443` and preview `slint/src/editor/preview.rs:181`, give Audience a clean slide renderer output and local navigation callbacks only. Never pass a cloud model, composited presenter frame, presence texture, accessibility node, toast or focus target. Pin the presented revision until presenter action. Suspend Follow and prevent remote page/zoom changes driving the projector. Defer account prompts to private controls.
3. **Rosoom.** Attach to DiagramSession and viewer_from_session. Capture only committed geometry after draft validation. Anchor on PageId + NodeId/EdgeId. Recompute routes and viewport clipping after edits. Keep pan/zoom local and 15–20 Hz drag ghosts ephemeral. Preserve undo, draft failure handling and bounded parsing. Reject invalid connectors without mutating the persistent diagram.

### 3. Keep the Hub optional

Hub is a separate installable application. Offer explicit account selection, region-scoped recent Drive items, accessible status counts and retry for authorized scopes. No mandatory background service, startup login, credential vending or document engine. Derive recents from authorized metadata. Clear on account switch. Show inaccessible sandbox scopes as unavailable, never empty or synced. Use a registered target app ID chosen from verified server type. Missing app offers install instructions or confirmed regional web access. A closed Hub cannot prevent any host from starting, signing in or synchronizing.

```text
Request(v=1,request_id,expires,target_app,kind)
kind = OpenRef(region,workspace_id,doc_id) | Wake(scope_handle,change_seq) | Status(scope_handle)
Reply(v=1,request_id,result,pending_count?)
lease(resource=sync,owner_uuid,fence_i64,expires_ms)
```

Bound length-prefixed frames to 64 KiB, enforce peer and scope checks on same-user local pipes or private Unix sockets, deduplicate and expire request IDs. Use OS grants across sandbox boundaries. No passwords, refresh records, bearer links, raw paths, OAuth returns or document bytes in IPC. The host reauthorizes each open. In shared roots Hub competes for the same 15 s lease with 5 s renewal, monotonically increasing fence and conditional ACK writes. On Hub exit release conditionally. A host can recover after expiry and replay the same op IDs. Independent sandboxes use independent replicas with server deduplication.

### 4. Register, sign and recover

| Platform | Package actions | Verification |
|---|---|---|
| Windows | Signed MSIX manifest for typed file and protocol activation. Enumerate selected items into separate grants. Keep Credential Manager wrapping keys within 2,560 B. | Validate publisher, update identity, file defaults, scoped pipe ACL and per-user upgrade. |
| macOS | Hardened runtime, Developer ID, notarize and staple. Register document and URL types. Sign provisioned shared Keychain group. Verify Sparkle feed and update signature. | Test Finder multi-open, signed sibling access, denied group and rejected update. |
| Linux | Signed Flatpak repo, per-app ID, MIME and scheme registrations. Single-item %f or %u desktop actions. Use Documents, OpenURI and Secret portals. | Test cancellation, missing grants, sandbox isolation and offline app launch. |

Use a single chosen handler per scheme and respect user defaults. Parse `maktab://open/{region}/{workspace}/{doc}` as an untrusted document reference. Use loopback OAuth first, verified private dispatch for `dev.hamzalabs.maktab:/auth/callback` or Device Code. No callback on the document bus. Never shell-concatenate arguments. Use one typed OpenOne per selected file or one exact `--open-one <path>` per new process. Preserve the S07-02 explicit snapshot grammar and raw pair rejection. Uninstall must leave standalone file handling viable without taking over unrelated defaults.

Ship Nosos, then Shara2e7, then Rosoom in opt-in rings, expanding only after host-specific evidence. Release Hub independently. Require signed upgrade manifests, compatible schema checks, worker quiescence, consistent backup and tested recovery. On rollback disable the integration locally, retain sealed pending edits and use a compatible reader. Do not reset the mirror or downgrade its schema destructively. Keep update probes out of signed-out app startup.

## TDD & Regression-Gate Test Plan

### Write these failing tests first

1. Nosos fixtures cover concurrent IME/bidi editing, orphaning, suggestion roles, selective undo and tracked-change refusal. Only replace the refusal test alongside lossless serialization and preservation proof.
2. In viewer and editor preview, run Shara2e7 with live cursors, Follow, comment text, link dialog, account expiry, remote slide changes and notifications. Compare Audience pixels to a clean render and inspect its component/accessibility tree and focus chain. Require no cloud data and no remote movement. Repeat on a second display and on the mock clock.
3. Rosoom fixtures cover edge reroutes, deleted nodes, page transforms, invalid drafts, 15–20 Hz coalescing, partial render cancellation and unchanged native export.
4. Install each of the five signed packages alone, with siblings and with Hub. Exercise protocol choice, OS multi-select, missing target, wrong account, duplicate IPC, portal denial, kill current lease owner and offline restart. Verify no duplicate ACK effect or token transfer.
5. Upgrade with a pending outbox, reject tampered packages, roll back through a compatible reader and uninstall Hub. Verify remaining defaults, independent sign-in, grants and local opening. Confirm a regulated me-ksa account makes no global IdP, foreign telemetry or object requests.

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

Trace host.rollout, suggestion.guard, audience.frame_source, diagram.commit, hub.dispatch, lease.handoff, installer.activation and update.result with host, package version, origin class, frame source enum, outcome and latency. Never record slide frames, speaker notes, peer positions, recent titles or file arguments. Aggregate frame checks in test reports.

Use one maktab-telemetry subscriber per process. Include request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id when available as scoped opaque values. Omit sensitive identifiers under restrictive policy. Write daily rotating JSON files with a size cap and seven-file retention in a private, policy-approved MAKTAB_LOG_DIR or local app state directory. Retain the flush guard. Gate the file sink and its dependency off wasm32. Keep me-ksa diagnostics local to authorized devices with no foreign export. Inject canary plaintext, names, paths, URLs, tokens, cookies, OTPs, passcodes, capabilities and Vault keys. Verify none appears in spans, errors or rotated files. Test unwritable directories and log queue saturation without blocking edits.

## Acceptance Criteria

- [ ] Nosos, Shara2e7 and Rosoom pass their native fidelity and offline tests in order. All eight shared components operate on permitted host surfaces.
- [ ] Both Audience paths remain pixel-equivalent to clean slide frames and have zero cloud controls, accessibility entries, presence or remote navigation.
- [ ] Each signed installer supports independent operation, safe multi-select, protocol dispatch and recovery after update or Hub removal.
- [ ] Hub provides authorized account, recents and sync views without compulsory startup or token sharing. A host can take over a crashed Hub's lease without losing pending work.
- [ ] Attach CI evidence for all five regression suites, ≤5% startup regression, zero signed-out cloud I/O and isolated multi-file activation. Record upstream blockers explicitly before release.

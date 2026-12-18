# S07-03 — Shared Slint cloud UI kit and semantic tokens

## Metadata

| Field | Plan |
|---|---|
| Epic | 7 · Desktop Cloud SDK, shared Slint UI kit and optional Hub |
| Wave | Desktop foundation |
| Priority | P0 |
| Estimated effort | 8–10 engineering days, planning estimate |
| Dependencies | S00-01/02, S07-01 DTOs, S07-02 account interface or fixture doubles |
| Scope | Windows, macOS, Linux · Slint =1.19.1 · [Epic design](../../system-design/07-desktop-sdk-hub-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** — As an Arabic or English speaker, I want to recognize the same sync, sharing, review and Follow controls in every editor and regain control of my viewport as soon as I scroll.

**AR** — بصفتي مستخدمًا بالعربية أو الإنجليزية، أريد أن أجد أدوات المزامنة والمشاركة والمراجعة والمتابعة نفسها في كل محرّر، وأن أستعيد التحكّم في العرض فور التمرير.

## Affected Repos, Crates & Files

- Maktab · `crates/maktab-slint/{Cargo.toml,build.rs,src/lib.rs,src/reducer.rs,src/bridge.rs,src/geometry.rs,ui/maktab.slint,ui/tokens.slint,ui/components/*.slint,i18n/{ar,en}.po}`, `tests/{models,accessibility,follow,event_loop,host_compile}.rs` in the same crate.
- Compile fixtures against Jadawel `crates/jadawel-slint/{build.rs,ui/jadawel.slint}`, Wathaeq `wathaeq-slint/{src/lib.rs,ui/viewer.slint}`, Nosos `nosos-slint/{src/editor.rs,ui/editor.slint}`, Shara2e7 `slint/src/{lib.rs,editor.slint,viewer.slint}` and Rosoom `rosoom-slint/src/{editor.slint,viewer.slint}`. Production mounting belongs to S07-04/05.

Paths are repo-relative. Maktab paths and new host modules are planned changes. Preserve existing local defaults. Enable the optional `cloud` feature explicitly in official connected distributions.

## Concrete Technical Design

### 1. Ship one source kit and a typed bridge

Pin Slint, slint-build and i-slint-backend-testing to =1.19.1. Publish the Slint files, translations and import root with the crate. Expose versioned include metadata through a build script with a unique Cargo links name. Have each connected host build script map the named library to that root and compile a cloud shell in edition 1.19. Track imported files for rebuilds. Preserve Jadawel debug info and all local macro shells. Keep one generated root per selected build and factor common domain callbacks into the host controller. No absolute sibling paths, network fetch during build, backend selection or global platform initialization.

```rust
trait UiPort {
    fn dispatch(&self, intent: CloudIntent) -> Result<(), UnsentIntent>;
}
trait GeometryPort {
    fn project(&self, target: StableAnchor) -> AnchorGeometry;
    fn navigate(&mut self, view: Viewport, origin: PeerId) -> FollowResult;
}
struct UiEvent { account_gen: u64, instance: InstanceId, seq: u64, patch: UiPatch }
```

Model changes in a pure reducer. Worker DTOs are Send and contain no Slint objects. Schedule one coalesced drain via [Weak::upgrade_in_event_loop](https://docs.rs/slint/1.19.1/slint/struct.Weak.html). Check account generation, instance, peer subscription and sequence inside the closure. Rebuild ModelRc only on the UI thread. Dispose on close. Recover ordered event gaps by requesting a fresh read model. Never coalesce committed edits into a lossy frame stream.

### 2. Define the Slint API

All eight components consume semantic tokens, localized labels, logical direction and typed rows. Callbacks emit intent with stable IDs. The controller rechecks capabilities before submitting. No component directly owns a socket, DB, credential, IPC endpoint or lease.

| Export | In properties | Callbacks and state |
|---|---|---|
| AccountSwitcher | accounts, active-id, locked, busy | sign-in(), resume(id), switch-to(id), sign-out(id). Ask about dirty changes before switch. |
| SyncPill | phase, pending, error-kind | retry(), inspect(). Distinguish dirty, saved on device, syncing, synced, offline, locked and recovery with text and icon. |
| CollaboratorStack | peers, followed-id, overflow | follow(id), stop(). Include name, color, platform badge and current location in accessible text. |
| PresenceOverlay | markers, clip, transform-version, following | Passive drawing only. Host emits stop-follow() before local navigation. |
| ShareDialog | role, signer, policy, generation, busy | invite(), change-role(), set-link-policy(), revoke(). Support restricted/workspace/anyone, expiry, passcode, OTP and watermarked view-only policy. |
| CommentsDrawer | threads, anchors, candidates, muted | reply(id), mention(id), resolve(id), reopen(id), mute(), reattach(id). Never grant access via a mention. |
| HistoryPanel | versions, compare-mode, selected-pair | name-version(id), compare(a,b), restore-as-head(id). Inline and side-by-side views, explicit confirmation. |
| RequestSignaturesButton | version-id, allowed, assurance, busy | request(version-id). Block unsynced or restricted versions. Hand a frozen version to regional Sign. |

Owner, Editor, Commenter and Viewer are capabilities derived from regional authorization. Signer is independent. Hide unavailable actions or explain disabled states. Keep transient passcodes in an isolated input, clear immediately after submission or cancel, and never persist them in the shared model. Use separate Saudi labels for electronic acceptance and regulated signing. Never display a personal verified badge from envelope status alone.

### 3. Semantic tokens, language and access

Define token roles for surface, raised surface, foreground, secondary text, border, focus, accent, warning, danger, offline, success and deterministic peer patterns. Supply light, dark and high-contrast mappings, text scales, logical spacing and motion preferences. Bind to the host theme without changing its document palette. Preserve legibility at 200% text scaling with wrapping and keyboard-reachable overflow. Reserve a non-color shape or label per peer.

Use mirrored logical start/end, explicit accessible roles, translated names and status announcements, visible focus, modal focus containment and return, Escape and keyboard equivalents. Test harakat, Arabic-Indic/ASCII digits, mixed bidi identifiers, IME composition and clipped long names. Keep document geometry unchanged by chrome direction. Example sync labels are “Saved on this device” / “محفوظ على هذا الجهاز” and “Synced” / “تمّت المزامنة”.

### 4. Follow and ownership boundaries

Map normalized document markers to clipped logical viewport pixels after page/axis resolution, rotation, scroll, zoom and device scale. Handle text carets, sheet ranges, PDF selections and slide/diagram drag ghosts. Sample ghosts at 15–20 Hz and discard stale transform generations. Keep transient markers off print, export, snapshots and the Shara2e7 Audience tree and frame buffers.

State machine `Idle → Following(peer,generation) → Idle` follows location, zoom and scroll. Exit synchronously on local wheel, pan, zoom, edit, Escape, peer expiry, disconnect, permission change or missing target. Increment generation on exit and discard queued frames. Mark remote movement to suppress echo. Drop stale peers by heartbeat deadline. Never send presence through durable outbox.

The desktop bridge correlates an IPC v1 `Status(scope_handle)` request with its `Reply(v,request_id,result,pending_count?)` and sends the kit a sanitized in-process status event. It never infers sync from Hub availability or lease ownership. The SDK alone maps fenced ACKs under `lease(sync,owner_uuid,fence_i64,expires_ms)` to durable counts.

## TDD & Regression-Gate Test Plan

### Write these failing tests first

1. Snapshot each component in Arabic and English, light/dark/high contrast, long labels, mixed scripts, 100/200% scale and keyboard-only use. Inspect the accessibility tree and focus after dialog close. Include pending, denied, empty, expired and recovery states.
2. Use fake UiPort and pure reducer tests with no event loop. Inject stale account events, sequence gaps, duplicate status, late ACKs and peer expiry. Verify zero outbound edits on remote projection. In a separate real event-loop process drop the window mid-drain and cancel safely.
3. Drive Follow with mock time. Assert a local wheel event wins over an already queued remote viewport, gesture pass-through, RTL sheet transforms, rotated PDF geometry, range clipping and the 15–20 Hz ghost budget. Confirm deleted anchors remain orphaned.
4. Test role × independent Signer capability, revoked link generations, mention-without-access and unsynced signing. Compile all five host styles with the kit and verify no cloud component in the default tree or either Shara2e7 Audience path.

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

Trace ui.intent, ui.transition, ui.drain, follow.start/stop and overlay.drop with component, action, reason, frame age, queue depth and elapsed time. Aggregate presence rates. Do not emit per-cursor coordinates, peer names, selection strings, comment text, translated user content or capability values.

Use one maktab-telemetry subscriber per process. Include request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id when available as scoped opaque values. Omit sensitive identifiers under restrictive policy. Write daily rotating JSON files with a size cap and seven-file retention in a private, policy-approved MAKTAB_LOG_DIR or local app state directory. Retain the flush guard. Gate the file sink and its dependency off wasm32. Keep me-ksa diagnostics local to authorized devices with no foreign export. Inject canary plaintext, names, paths, URLs, tokens, cookies, OTPs, passcodes, capabilities and Vault keys. Verify none appears in spans, errors or rotated files. Test unwritable directories and log queue saturation without blocking edits.

## Acceptance Criteria

- [ ] All eight exports compile in the five host fixtures with one Slint 1.19.1 runtime. Local builds have no kit assets or cloud models.
- [ ] Arabic and English retain accessible labels, keyboard operation, logical layout, readable status and intact canvas coordinates.
- [ ] Follow cancels before the next remote frame and never feeds back. Neither presence nor chrome enters any audience or export frame.
- [ ] Disposed windows and stale account generations cannot apply UI work. Permissions and durable status come only from authorized typed events.
- [ ] Attach CI evidence for all five regression suites, ≤5% startup regression, zero signed-out cloud I/O and isolated multi-file activation. Record upstream blockers explicitly before release.

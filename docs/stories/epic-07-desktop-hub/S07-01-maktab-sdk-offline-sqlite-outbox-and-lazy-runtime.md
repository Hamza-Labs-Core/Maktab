# S07-01 — Offline SQLite outbox and lazy SDK runtime

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** This covers shared documents being edited offline. It never copies folders or files that are not shared.

## Metadata

| Field | Plan |
|---|---|
| Epic | 7 · Desktop Cloud SDK, shared Slint UI kit and optional Hub |
| Wave | Desktop foundation |
| Priority | P0 |
| Estimated effort | 8–12 engineering days, planning estimate |
| Dependencies | S00-01 through S00-03, protocol and collab fixtures, regional idempotent ACK contract |
| Scope | Windows, macOS, Linux · Slint =1.19.1 · [Epic design](../../system-design/07-desktop-sdk-hub-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** — As an editor working without reliable internet, I want to close and reopen a cloud document after saving on my device and know exactly which changes still need to sync.

**AR** — بصفتي محرّرًا أعمل باتصال متقطّع، أريد إغلاق المستند السحابي وإعادة فتحه بعد حفظه على جهازي، ومعرفة التغييرات التي ما زالت بانتظار المزامنة.

## Affected Repos, Crates & Files

- Maktab · `Cargo.toml`, `crates/maktab-sdk/{Cargo.toml,src/lib.rs,src/ports.rs,src/sync.rs,src/native/sqlite.rs,migrations/001_mirror.sql}`, `crates/maktab-desktop/src/runtime.rs`.
- Maktab · `crates/maktab-protocol/src/desktop.rs` for owned DTOs, `crates/maktab-sdk/tests/{durability,fencing,resume,offline_policy}.rs`, `crates/maktab-desktop/tests/lazy.rs`, `.github/workflows/desktop.yml`.
- Conformance consumers are Jadawel, Wathaeq, Nosos, Shara2e7 and Rosoom. Exercise their existing entry points through fixtures. Host bindings land in S07-04/05.

Paths are repo-relative. Maktab paths and new host modules are planned changes. Preserve existing local defaults. Enable the optional `cloud` feature explicitly in official connected distributions.

## Concrete Technical Design

### 1. Separate portable types from native work

Define the UI-neutral SDK ports first. Pseudocode uses owned request and response values. Only blocking store lanes call the synchronous mirror interface.

```rust
trait Mirror {
    fn commit(&mut self, edit: LocalBatch) -> Result<Receipt, StoreError>;
    fn acquire(&mut self, owner: ProcessId, now: Tick) -> Result<Fence, Busy>;
    fn ack(&mut self, lease: Fence, ack: ServerAck) -> Result<(), Stale>;
    fn ingest(&mut self, lease: Fence, delta: Delta) -> Result<Cursor, SyncError>;
}
trait CloudPort {
    fn try_submit(&self, cmd: Command) -> Result<(), UnsentCommand>;
}
enum SyncState { Locked, Dirty, OnDevice(u32), Syncing, Synced, Recovery, Failed }
```

Keep Slint, OS credentials and global executors out of maktab-sdk. Gate the native DB and transport separately. Resolve Auth, Drive, Sharing, Collab and Sign through scoped ports. Use the shared Loro 1.21.1 CollabEngine contract and 36-byte maktab.collab.v1 frames. A Yrs fallback requires an agreed document format. Never negotiate it independently per reconnect.

### 2. Make local durability observable

Open a private local DB per environment, storage domain, issuer, account, tenant, immutable home region and workspace. Validate its authenticated scope header and SQLite runtime ≥3.51.3 before enabling WAL, FULL synchronous, foreign keys and bounded busy retries. The [SQLite WAL fix](https://sqlite.org/wal.html#walreset) is a runtime requirement. Encrypt payloads and immutable blobs before persistence with independent nonces and scope-bound authenticated data. Keep the wrapping key outside the DB. Disable caching for restricted views and require valid offline grants. Respect Private Vault client-side encryption.

```text
doc(doc_id PK, epoch, head, local_version, cursor, acl_gen, original_ref, snapshot, manifest, projection)
outbox(doc_id, epoch, seq, op_id UNIQUE, peer, deps, sealed_op, state, next_try, claim_fence,
       PK(doc_id,epoch,seq), FK doc_id -> doc)
inbox(doc_id,epoch,server_seq,op_id,sealed_delta, PK(doc_id,epoch,server_seq))
branch(branch_id PK,doc_id,old_epoch,base_ref,sealed_pending,reason)
lease(resource PK,owner_uuid,fence_i64,expires_ms)
change(seq PK,doc_id,kind,local_version)
```

On local commit preflush any new immutable encrypted blob, begin an immediate transaction, compare epoch, ACL and local_version, merge concurrent changes or retry, allocate per-document sequence, persist projection/CRDT delta, manifest references, outbox and change row together. Return Receipt only after commit. Preserve a stable op_id across uncertain retries. A duplicate commit request for an existing op_id returns its original receipt when the payload matches and fails on a mismatch. Fail closed on quota or disk errors. Never evict dirty documents. Checkpoint passively as owner. Take a consistent backup and schema lock for transactional migrations. Newer or corrupt stores enter recovery without resetting queued edits.

### 3. Coordinate processes and replay

Acquire resource sync under BEGIN IMMEDIATE only when absent or expired. Generate process UUID per run. Increment the persisted fence on each acquisition. Renew every 5 s for 15 s only while owner, fence and expiry match. Expire on release without deleting the row. Validate that same predicate inside claim, ACK, ingest and checkpoint ownership decisions. Pause on clock jumps, suspension, missed renewal or busy timeout. Reacquire before resuming. Allow independent local commits. Poll change.seq after wake or a dropped hint. Optional IPC `Wake(v=1,request_id,scope_handle,change_seq,expires)` conveys no edit or authority.

Close DB transactions before I/O. Recheck regional ACL and replay by dependencies. Keep me-ksa traffic on me.maktab.hamzalabs.dev, with no global shell or R2. Deduplicate server-side by scope/doc/epoch/op_id, including late sends after takeover. Atomically ingest contiguous deltas and advance cursor. Reclaim prior-fence claims. Retry transient failures with bounded exponential jitter. Suspend on auth failure. Preserve stale epoch or permission-rejected edits on a protected recovery branch. Reconcile snapshots without replaying remote edits into local undo.

### 4. Bind lifecycle to account intent

Start one named Tokio worker only after Sign in or Resume. Dispatch DB work to a serialized blocking lane per mirror. Preserve unsent commands on backpressure and pause editing rather than dropping work. Coalesce only presence. Feed `SyncPill(state,pending,error-kind) → retry/inspect` via a host bridge using Weak::upgrade_in_event_loop and checked account generation, document instance and sequence. No cloud initialization on local startup. On close wait asynchronously for local receipts, offer retry on failure and cancel subscriptions. On sign-out resolve dirty state, seal authorized retained edits or confirm discard, release the fence and zeroize secrets.

## TDD & Regression-Gate Test Plan

### Write these failing tests first

1. In durability.rs kill a subprocess before commit, after commit, after remote accept and before local ACK. Reopen and verify either no accepted edit or one durable edit with exactly one server effect. Check all four preservation artifacts and local-only undo.
2. In fencing.rs race two actual processes and an optional Hub against one DB. Advance a fake clock past expiry, resume the old owner and reject its ACK and cursor writes. Repeat after PID reuse, backward clock jump, busy writer and lost Wake. Recover claimed rows.
3. In resume.rs inject duplicate frames, gaps, out-of-order dependencies, stale epoch, ACL downgrade, revoked session, storage exhaustion, incompatible migration and WAL recovery. Verify protected branch contents and unchanged original bytes.
4. In offline_policy.rs reject cross-tenant opens, me-ksa redirects to foreign storage, expired grants and offline access to watermarked views. Search DB/WAL/temp files for plaintext canaries.
5. In lazy.rs instrument constructors and race first Resume calls. Expect one runtime, no UI waits, no updates after window disposal and no work after sign-out. Preserve pending counts across restart.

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

Trace desktop.runtime.start, mirror.commit, lease.acquire/renew/lost, outbox.replay, sync.ack and recovery.created. Record fence, queue depth, operation count, elapsed time and classified result. A committed receipt must correlate with its durable op_id.

Use one maktab-telemetry subscriber per process. Include request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id when available as scoped opaque values. Omit sensitive identifiers under restrictive policy. Write daily rotating JSON files with a size cap and seven-file retention in a private, policy-approved MAKTAB_LOG_DIR or local app state directory. Retain the flush guard. Gate the file sink and its dependency off wasm32. Keep me-ksa diagnostics local to authorized devices with no foreign export. Inject canary plaintext, names, paths, URLs, tokens, cookies, OTPs, passcodes, capabilities and Vault keys. Verify none appears in spans, errors or rotated files. Test unwritable directories and log queue saturation without blocking edits.

## Acceptance Criteria

- [ ] Restart after any tested crash preserves every acknowledged local edit. Replayed requests produce one logical server mutation.
- [ ] A stale owner cannot change claims, cursors or ACK state. Independent windows can append and recover.
- [ ] Locked, pending, synced and recovery states reflect persisted evidence and survive reconnect. No credential or plaintext content reaches the mirror or logs.
- [ ] The SDK graph contains no Slint or native-only dependency on portable targets. Local opens need no Hub, keychain, DB or network.
- [ ] Attach CI evidence for all five regression suites, ≤5% startup regression, zero signed-out cloud I/O and isolated multi-file activation. Record upstream blockers explicitly before release.

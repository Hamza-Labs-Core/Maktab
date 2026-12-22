# Epic 7 — Desktop Cloud SDK, shared Slint kit and optional Maktab Hub

> **Changed 2026-12-22.** Maktab offers document sharing, not a cloud drive. [Sharing only](../spec/03-sharing-only.md) wins wherever this page promises storage or file syncing.

**Proposed implementation contract · Windows, macOS, Linux · Slint =1.19.1 · Arabic and English**

A local file opens in its existing editor, even on a disconnected machine with no credential service or Hub. Cloud access begins with an explicit account action. Saving locally never enrolls a file in sync. A cloud document can be edited offline after an authorized open when policy allows caching. The UI distinguishes an unsaved change, a durable change on this device and a change acknowledged by the regional server.

Scope follows the [platform freeze](../spec/00-master-platform-spec.md), [residency specification](../spec/01-ksa-me-residency-compliance.md), [collaboration and Sign contracts](../spec/02-collab-and-docusign-parity.md) and [native client registration](../stories/epic-00-wave0-foundations/S00-04-register-hamza-labs-auth-clients.md). Paths under Maktab below are proposed. Host references identify existing code at the frozen revisions. Protocol names below describe proposed client boundaries, subject to shared protocol fixtures.

## 1. Ownership and build graph

| Unit | Owns | Dependency limit |
|---|---|---|
| `crates/maktab-sdk` | Typed Auth, Drive, Sharing, Collab and Sign clients, policy checks, command/event types, mirror interface and native SQLite implementation | Depends on protocol, crypto, collab and telemetry. No Slint, OS credential adapter, host engine or global runtime. Native transport, Tokio and SQLite are target and feature gated. Web can provide IndexedDB/OPFS. |
| `crates/maktab-desktop` | Worker lifecycle, secure store, system browser, activation parser, OS callbacks and local IPC | Implements SDK ports. No UI toolkit. A small activation-only build omits all network, credential and database dependencies. |
| `crates/maktab-slint` | Versioned Slint sources, typed view models, pure reducer, localization, weak event bridge | Depends on UI-neutral SDK types and Slint =1.19.1. No network, database, secret access, renderer selection or platform registration. |
| Five host binaries + Slint crates | CLI, local open/save, policy-aware cloud bindings, render transforms and domain adapters | Depend on pinned released Maktab crates. Engine and render crates stay independent. No reverse dependency from SDK to hosts. |
| `crates/maktab-desktop-hub` | Optional launcher, accounts, regional Drive recents, queued work and failure monitor | Uses the same ports, kit and leases. No exclusive daemon role, file parsing, access-token vending or compulsory autostart. |

In each binary forward `cloud` to its UI crate and optional desktop runtime. In the UI crate enable optional SDK types, shared kit and cloud-only build inputs. Preserve existing default features and keep `cloud` out of them. Official connected release jobs explicitly enable it. Validate both graphs with locked versions, one Slint runtime and matching compiler/testing backend. Keep local CLI safety in both graphs. No default build imports a cloud component, requires a new service or evaluates a cloud initializer. Publish versioned kit sources with the crate and export the include directory via build metadata. Compile a feature-selected top-level shell with a named Slint library import. Keep existing macro and build-script entry points for local builds. Use host-owned wrappers around shared editor/viewer content so local callbacks have one implementation.

## 2. Start, edit and close

1. **Cold launch.** Parse OS activation before any legacy command parsing. Show the local shell and render the first usable document via existing bounded reads and workers. Signed-out mode constructs only inert UI state. No DNS, HTTP, update probes, credential enumeration, keychain read, Tokio thread, cloud DB open or Hub discovery. A cloud URI can show an account prompt without resolving anything. Explicit sign-in moves state to `Authenticating` before any I/O.
2. **Unlock.** On Sign in or explicit Resume, start one lazily initialized, named Tokio worker per process. Perform blocking native store and SQLite work off the UI and async executor on bounded blocking lanes. Create an account context only after issuer and policy selection. Offline unlock needs a stored key and a still-valid signed offline grant for this device, workspace, role and expiry. Denied or expired grants lock the mirror. An unavailable keyring permits a consented memory-only online session with offline editing disabled.
3. **Attach.** Fetch or authorize the cached immutable version, manifest, epoch, ACL generation and cursor. Hydrate the collab replica and project into the existing host session. Local import requires a destination and explicit upload. Keep the source immutable. Restricted tile views have no offline mirror, export, print, clipboard or native source path. Private Vault operations execute client-side only and incompatible cloud transformations are disabled.
4. **Edit.** Validate capability and capture a domain mutation at the host's commit boundary. Mark speculative native state dirty. A bounded channel carries owned commands. Do not drop durable work on saturation. Pause further cloud edits with retry or permitted Save a Copy until space returns. Coalesce transient presence by peer and viewport, never durable operations. Render “Saved on this device” only after the local transaction commits. Show “Synced” only after all durable operations have matching server acknowledgments.
5. **Deliver.** A worker sends owned DTOs tagged with account generation, document instance and increasing sequence. Queue one drain via [Slint Weak::upgrade_in_event_loop](https://docs.rs/slint/1.19.1/slint/struct.Weak.html). On the UI thread recheck generation, weak handle, sequence and document, apply ordered domain changes and replace Slint models. Recover sequence gaps from the mirror. Drop stale work after switch/close. No Slint model, Rc, lock guard or host session crosses threads. No synchronous runtime wait in a UI callback.
6. **Close.** Flush accepted edits to the local transaction asynchronously before detach. If it fails, keep the window dirty and offer retry, policy-permitted copy or explicit discard. Closing never waits for WAN acknowledgment. Stop presence and Follow, cancel subscriptions and release held leases conditionally. On last detach stop idle work unless the user enabled Hub sync. Before sign-out resolve pending work by sync, sealed retention for the same principal if allowed, or confirmed discard. Revoke while online, destroy session credentials, invalidate generation and clear memory before entering SignedOut. Offline sign-out records no bearer retry material and explains that remote revocation needs account management. A retained mirror uses a separate account-bound key, requires fresh authorization and follows expiry/purge policy.

## 3. Offline durability and process coordination

Use a local, owner-only, non-roaming data root per environment, OS user, sandbox domain, issuer, opaque account and immutable home region. Split by tenant/workspace. Never use network drives or sync folders. Flatpaks have individual roots. An app with a different root is a distinct replica. Use native SQLite **3.51.3+** and check the linked runtime at open to exclude the [WAL reset bug](https://sqlite.org/wal.html#walreset). Require WAL, foreign keys, synchronous FULL and bounded busy retries. One serial writer per process per database, short reader transactions and coordinated passive checkpoints. A transactionally versioned migration takes the exclusive schema gate after old clients detach. Back up via SQLite's consistent backup API. Refuse newer schemas, retain corrupt stores for protected recovery and never remove a live WAL or recreate an outbox silently.

Each workspace database has an authenticated header binding the entire scope above. Use random opaque keys for joins. Seal sensitive payloads with unique nonces, scoped associated data and a wrapped device key before writing, including temp/spill data. No plaintext original, projection, auth credential or Vault key in DB, WAL or backups. Apply cache quotas to clean recoverable data only. Keep the local version counter distinct from the authoritative server head. Proposed logical records follow.

```text
doc(doc_id PK, epoch, head, local_version, cursor, acl_gen, original_ref, snapshot, manifest, projection)
outbox(doc_id, epoch, seq, op_id UNIQUE, peer, deps, sealed_op, state, next_try, claim_fence,
       PK(doc_id, epoch, seq), FK doc_id -> doc)
inbox(doc_id, epoch, server_seq, op_id, sealed_delta, PK(doc_id, epoch, server_seq))
branch(branch_id PK, doc_id, old_epoch, base_ref, sealed_pending, reason)
lease(resource PK, owner_uuid, fence_i64, expires_ms)
change(seq PK, doc_id, kind, local_version)
```

- **Commit.** In one immediate transaction compare local version, epoch and ACL, allocate sequence and stable random op ID, persist the CRDT delta, projection reference, outbox and change record. If a second editor advanced the projection, merge/rebase from its changes before retry. Keep immutable originals, CRDT state, preservation manifest and native projection distinct. New content blobs are encrypted, flushed and atomically installed before referencing them. Collect only unreferenced blobs after recovery.
- **Fence.** All hosts may append through SQLite transactions. Only one process per shared workspace drains and checkpoints. In a short `BEGIN IMMEDIATE` acquire a free/expired `sync` row with a fresh process UUID and incremented fence, returning the generation. Use a proposed 15 s TTL and renew every 5 s conditional on matching owner, fence and unexpired deadline. Release by expiring the row, never resetting the counter. On resume, clock anomaly, missed renewal or busy timeout, stop sending and reacquire. Check lease in the same transaction as every claim, ACK, inbox/cursor write or logical compaction. Schedule passive WAL checkpoints outside write transactions. A previous owner cannot finalize work. Reclaim old claims on takeover. Never hold a DB transaction during I/O.
- **Replay.** Reauthorize against the immutable regional host. Resume the 36-byte-framed `maktab.collab.v1` stream from the last contiguous cursor. Use the shared CollabEngine (Loro 1.21.1, Yrs 0.28.2 fallback by protocol decision, never mixed mid-document). Apply deduplicated inbound changes and advance cursor atomically. Replay outstanding operations in dependency order per document. Server deduplication by scoped document, epoch and op ID handles sends that outlive a lease. A local fence cannot revoke an in-flight request. Retry transient failures with capped jitter and Retry-After. Pause on failed refresh. Reject permission failures, stale epochs and incompatible snapshots into protected recovery with original and pending changes intact. No silent overwrite, automatic privilege escalation or cross-region retry.
- **Multiple windows.** Non-owners read committed changes by sequence, rescan on gaps and can notify the owner after commit. Each window may keep its own authorized read/presence subscription. Only the owner persists shared inbound sync. Account refresh rotation uses a separate per-credential OS lock, a reread under lock and one atomic credential replacement. Avoid concurrent refresh across workspace leases. Fail closed to reauthentication if rotation is interrupted.

## 4. Native identity and storage

Select environment and organization before discovery. Consumer/SMB uses the public `maktab-desktop` client at `https://auth.hamzalabs.dev` with the S00-04 QA and Stage registrations isolated. Explain the identity boundary for Saudi consumers. Regulated me-ksa selects a provisioned Saudi OIDC/Nafath or customer SAML via the regional broker. Never fall back to global discovery, even on outage. No native client secret, web cookie sharing or embedded browser.

- Generate a high-entropy verifier, S256 challenge, single-use state and nonce per attempt. Bind an exclusive listener on `127.0.0.1:0` or `[::1]:0` first. Launch the system browser with the actual `http://127.0.0.1:<ephemeral>/oauth/callback` or IPv6 equivalent. Accept only a loopback peer, matching authority, GET, exact path, one code and matching state within the deadline. Return a static no-store completion page and close on success, cancel or timeout. Exchange with the identical redirect and verifier. Follow [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252.html).
- If binding fails, start a fresh attempt with `dev.hamzalabs.maktab:/auth/callback` only where the registered receiver can securely return the code to its initiating process. Restrict the callback to that exact scheme, empty authority and path. Bind delivery to pending state. Keep verifier and nonce in the initiator. Otherwise use [Device Code](https://www.rfc-editor.org/rfc/rfc8628.html) at `/device_authorization`, show the approved `/activate` URL and user code, poll the discovered token endpoint at the prescribed interval, add five seconds on slow_down and stop on denial, expiry or cancellation. No fallback downgrades organization policy.
- Validate discovery issuer, ES256 identity signature via rotating JWKS, audience, expiry, issued time, subject, sid, amr and applicable nonce/auth_time before regional exchange. Distinguish the IdP token from the regional five-minute Ed25519 JWT with DPoP proof. Bind method, URI, time, unique proof ID and required token hash/nonce. Keep access tokens in memory. Coordinate refresh rotation and use `/token/revoke` on online logout. No OAuth credentials in `maktab://`, logs, recents, clipboard or Hub IPC.

**Dependency reconciliation.** The freeze calls the integration “keyring-core 4.2”. The published [keyring 4.2.0 manifest](https://docs.rs/crate/keyring/4.2.0) depends on [keyring-core 1.x](https://docs.rs/crate/keyring-core/latest). Use the 4.2 façade with compatible core and explicit target stores. Confirm this mapping in Wave 0 lockfile review. Never silently substitute a sample store.

| Platform | Credential contract |
|---|---|
| Windows | Credential Manager generic entry keyed by scope and purpose. Count the final encoded blob against [2,560 bytes](https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentialw). Store a small random wrapping key and seal variable-length refresh records in private atomic files. Never truncate or split a token. |
| macOS | Sign entitled suite apps with the same team and provision a [shared Keychain access group](https://developer.apple.com/documentation/security/sharing-access-to-keychain-items-among-a-collection-of-apps) for eligible credentials. Verify group support via native adapter, use device-local items and scope cache file sharing separately. Missing entitlement disables sharing. |
| Linux | Use Secret Service on the host. In Flatpak derive app-scoped wrapping material via the [Secret portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Secret.html). Never assume identical secrets across app IDs or grant broad session-bus/filesystem access. Use OpenURI and document portals for browser and file grants. |

Use independent purposes for session, DPoP key handle and mirror key. Treat denied, locked, missing and unavailable stores separately. Zeroize transient buffers. Never write a plaintext fallback.

## 5. Safe activation and optional IPC

**One OS item becomes one typed activation.** An OS callback can receive a list. Enumerate it in the registered receiver, retain each file grant for its window and dispatch each item independently. Each OS shell launch uses one file placeholder or structured activation. Never build a command string, pass a selection to a CLI or interpret file names as flags. The fallback is one process per item using an exact `--open-one <native-path>` grammar, checked before legacy arguments. Directly call a typed local open with OsString/PathBuf or granted handle. Reject extras before opening anything. Preserve no-argument demos and explicit edit/new/export/info commands.

At Shara2e7 `viewer/src/main.rs:325–376` the second argument reaches snapshot output. At Rosoom `rosoom-slint/src/bin/rosoom.rs:31–43` it reaches `save_png`. Remove that implicit behavior in both default and connected binaries. Fail ambiguous bare pairs with bilingual migration help. Require explicit `snapshot --input <file> --output <new.png> [--dark]` for supported modes, validate distinct file identity, open a fresh output exclusively and encode to that handle. Migrate examples and snapshot jobs. Never offer an overwrite option through OS, protocol or Hub activation.

| Input channel | Validated domain operation | Refusal |
|---|---|---|
| File association, drag/drop, Open With | `OpenOne(grant)` after format, size, access and existing parser checks | No implicit save, CLI mode, URI reinterpretation or conversion of directories |
| `maktab://open/{region}/{workspace}/{doc}` | Strict enum region and opaque IDs, verify account, server binding, permission and authoritative document type, then launch installed host by typed ID | Refuse unknown verbs, ports, userinfo, fragments, queries, encoded separators, dot segments, oversized or duplicate fields and any token |
| Regional HTTPS `/s/:token` or `/sign/:env` | Open directly on the authorized regional origin in system browser. Keep capabilities out of IPC, logs and recents | No static-shell redirect, arbitrary URL relay or bearer in protocol links |
| OAuth callback | Dedicated receiver for an active attempt only | Never dispatch as a document, launch a fresh sign-in on an unsolicited callback or forward via general IPC |

One eligible registered receiver handles a URI per installation. The Hub can be selected as that receiver. Standalone connected apps can receive independently and route to a registered sibling by application ID. Do not reinvoke the same URI handler recursively. If missing, show install guidance or a verified regional web open after confirmation. A click in Hub sends a reference and no rights. The recipient reauthorizes. OS consent governs defaults and uninstall repair.

Proposed IPC v1 uses length-prefixed records (maximum 64 KiB) over a current-user-only Windows named pipe with remote clients disabled or a private Unix socket with peer UID checks and 0700 parent. Bind to installation/domain and protocol version. Validate peer app identity where supported. Otherwise restrict to untrusted open hints with user confirmation. Cross-sandbox dispatch goes through OS-mediated grants. No arbitrary paths or credentials on the general bus.

```text
Request { v, request_id, expires, target_app, kind }
kind = OpenRef(region, workspace_id, doc_id) | Wake(scope_handle, change_seq) | Status(scope_handle)
Reply { v, request_id, result = Accepted | Unsupported | Denied | Busy, pending_count? }
```

Validate lengths before allocation, deduplicate request IDs within a bounded TTL and require authorization for status. Acknowledgment means queued, never synced. Drop invalid wake hints. On timeout rescan the local change sequence or use OS activation with the same request ID. For custom OAuth use a separate one-shot channel restricted to the named pending attempt and authenticated receiver. If unavailable use Device Code. No daemon is required for safe local opens or sync. Hub shows only scopes it can authorize, labels inaccessible sandboxes separately and never reads another app's private mirror.

## 6. Host contract and rollout order

The host implements this proposed UI-thread trait over its existing session. The SDK owns portable value types. Heavy parsing, CRDT application and rendering use existing bounded workers. No engine object crosses the crate boundary.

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

Every batch carries scope, epoch, base version, local peer and stable operation IDs. Suppress echo using origin tags, keep peer-local undo/redo and discard stale render generations. Distinguish offscreen from deleted anchors. A deleted target orphans its thread until explicit reattachment. Saving unchanged content returns exact original bytes. Refuse lossy exports when the manifest cannot preserve unknown parts. Freeze a committed immutable version before PDF export, diff or signing. A restore creates a new head. A native Save As never overwrites cloud history.

| Order and inspected revision | Existing integration seams | Mapping and release condition |
|---|---|---|
| 1 · Jadawel 12c0e94 | `crates/jadawel/src/main.rs:191`, `crates/jadawel-slint/src/editor.rs:42,267`, `src/lib.rs:1580` in that crate, `build.rs` and `ui/jadawel.slint` | Bind editor EditSession and viewer JadawelController. Use SheetId + stable RowId/ColId endpoints. Rebind formulas, merges and locks. Show both conflicting candidates. Preserve local filter views. |
| 2 · Wathaeq 8c2936d | `wathaeq/src/main.rs:1614,1827`, `wathaeq-slint/src/lib.rs:542,1953–1998`, `wathaeq-core/src/security.rs:4028` | Bind Session and locked/editable variants. PageSlotId + normalized bbox, rotation-aware tile projection and annotation IDs. Keep locked PDFs opaque. Never turn the current verified=false placeholder into a trust badge. |
| 3 · Nosos c478dc8 | `nosos/src/main.rs:166`, `nosos-slint/src/editor.rs:130,1165`, `nosos-slint/src/lib.rs:671`, `nosos-core/src/write.rs:191` | Bind EditorController and viewer. StickyIndex endpoints, bidi carets and redlines. Preserve DOCX tracked-change refusal until lossless insert/delete/format round trips pass. |
| 4 · Shara2e7 2053a6d | `slint/src/editor.rs:49,521`, `slint/src/lib.rs:25,443`, `slint/src/editor/preview.rs:181` | SlideId + ShapeId. Mount on editor/presenter controls only. Audience in viewer and preview receives only clean slide frames and existing navigation. No model, overlay, cloud focus target, Follow, notification or shared composited bitmap. Isolate live presenter navigation from incoming Follow while presenting. |
| 5 · Rosoom 85cd614 | `rosoom-slint/src/editor.rs:152,779`, `rosoom-slint/src/lib.rs:130,186` | DiagramSession and viewer. PageId + NodeId/EdgeId, world-space routes and transforms. Preserve draft validation, edge connectivity, page-local zoom and worker cancellation. |

## 7. Slint contracts

Use one palette of semantic surface, text, muted, accent, focus, pending, offline, error and peer tokens with light/dark/high-contrast values, spacing and text scales. No host color literals in the kit. Supply localized labels, accessible roles, focus order, shortcuts and error recovery in both languages. Mirror logical layout, isolate mixed-direction names and IDs, keep document coordinates independent, respect Arabic shaping, harakat and both digit forms. Cloud UI is absent from exported pixels, print, thumbnails and shared screenshots of document content.

| Component | Inputs → intent and invariant |
|---|---|
| AccountSwitcher | Authorized account rows, active scope, lock → sign in, resume, switch, sign out. No tokens in properties. |
| SyncPill | State, durable pending count, failure kind → retry or inspect recovery. Include text and icon for every state. |
| CollaboratorStack | Peer ID, name, color, platform and location → follow(peer), stop. Prefer top trailing edge with keyboard access. |
| PresenceOverlay | Clipped logical markers and Follow target → stop on local scroll, pan, zoom, edit, Escape, disconnect or departure. Passive overlay never intercepts input. |
| ShareDialog | Role, separate Signer capability, link policy, generation → invite, restrict, set expiry/passcode/OTP/watermark, revoke. Server rechecks permissions. |
| CommentsDrawer | Anchors, threads, mention candidates → reply, resolve, reopen, mute, reattach. Mentions grant no access. |
| HistoryPanel | Versions and diff state → name, compare side-by-side/inline, restore as new head with confirmation. |
| RequestSignaturesButton | Version, capability, policy and assurance → freeze, export through Wathaeq PdfBuilder and launch authorized regional Sign preparation. No desktop signing keys. |

Publish transient presence separately from durable edits. Sample drag ghosts at 15–20 Hz for slides/diagrams. Expire stale peers and hide inaccessible targets. Follow maps page, sheet, slide, scroll and zoom through host transforms. Tag remote navigation to avoid feedback. Cancel synchronously on local input before processing queued updates. Presence is never written into the document or offline outbox.

## 8. Region, privacy and release controls

The authenticated immutable home_region selects only `me.maktab.hamzalabs.dev` (me-ksa), `eu.maktab.hamzalabs.dev` or `us.maktab.hamzalabs.dev`. Future ae remains disabled. Validate regional HTTPS/WSS, TLS policy, issuer binding and destination redirects. No user data on the anonymous shell. For me-ksa use direct Saudi ingress, domestic objects, presence, processing, audit, backup and telemetry. No R2 or foreign fallback. Enforce no-store responses, no roaming caches or remote diagnostics by default. If managed-device policy cannot authorize local persistence or offline use, disable them. Respect deletion, consent and legal holds through regional APIs.

Use the shared telemetry subscriber once per process. Native daily-rotated JSON in an owner-only local directory under policy-approved MAKTAB_LOG_DIR or private app state, per process, bounded queue and proposed seven-file retention with size cap. Flush guards on orderly exit. Preserve existing logging entry points via one composed subscriber in connected hosts. Filter legacy paths and arbitrary error displays. Emit request_id, tenant_id, workspace_id, doc_id, actor_id, region, op_id as scoped opaque values or absent, plus app, phase, latency, count and classified result. Exclude raw IDs for restricted scopes, names, file paths, input, contents, URLs, codes, credentials, cookies, OTPs, Vault material and capability links. Never export Saudi diagnostics outside KSA. Disk failures cannot interrupt editing. Desktop logs are separate from immutable server audit.

### Frozen prerequisites for every story

Apply all eight [platform invariants](../spec/00-master-platform-spec.md#3-eight-mandatory-pre-build-catches-hard-invariants) as release dependencies. Verify evidence from the owning teams where work is outside desktop scope.

1. For me-ksa separate standard electronic acceptance from regulated Nafath + domestic DGA provider and PAdES-B-LT. A foreign AATL seal alone cannot satisfy that tier.
2. Isolate every selected file. Shara2e7 and Rosoom must never infer snapshot output from a second input.
3. Keep signing keys in external HSM/CSC services. Reject the cms 0.2.3 builder path to rsa <0.10 under RUSTSEC-2023-0071.
4. Use approved regional deployments, including Riyadh/Jeddah for Saudi data. Disallow unverified Fly.io GCC and AWS Bahrain/UAE routes.
5. Target-gate the tracing-appender dependency itself off wasm32 in wathaeq-core and jadawel-core.
6. Check converged nosos-text c478dc8 and rosoom-render 85cd614 pins and versioned shared font packs. Retain native offline fonts.
7. Require RFC 8252 desktop loopback or registered reverse-domain fallback, verified mobile links and no OAuth on maktab://.
8. Carry Wathaeq bounded region tiles, streaming scan assembly and revision-aware verification as upstream gates. Never infer verification from the current placeholder.

### Distribution and rollback

| Package | Installation and verification |
|---|---|
| Signed MSIX | Register per-format file activation and protocols via manifest. Split activation item collections in the receiver. Check package identity, per-user defaults, signature, upgrade and removal with and without Hub. |
| Notarized macOS app + Sparkle | Hardened runtime, signed entitlements, stapled notarization, document types and URL types. Split Finder events. Verify signed update feed and payload before replacement. Test suite Keychain access with actual signing profiles. |
| Linux Flatpak | Signed repository and app IDs, MIME associations, single-item %f or %u entries, OpenURI, Documents and Secret portals. Test grants and cancellation in the sandbox. No broad home or secret-bus permission. |

Stage by host and region through pilot rings. Keep per-host feature switches local at signed-out startup. Disable a failing cloud path without disabling local open/save or discarding queued work. Quiesce workers before upgrades. Require backward-compatible readers or retain a compatible recovery binary for migrated mirrors. No destructive downgrade. Validate rollback and associations after Hub removal.

### GitHub Actions exit gates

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

Ship in [S07-01](../stories/epic-07-desktop-hub/S07-01-maktab-sdk-offline-sqlite-outbox-and-lazy-runtime.md) → [S07-02](../stories/epic-07-desktop-hub/S07-02-desktop-keyring-pkce-protocol-router-and-safe-activation.md) and [S07-03](../stories/epic-07-desktop-hub/S07-03-shared-slint-cloud-ui-kit-and-semantic-tokens.md) → [S07-04](../stories/epic-07-desktop-hub/S07-04-pilot-cloud-integration-jadawel-and-wathaeq.md) → [S07-05](../stories/epic-07-desktop-hub/S07-05-rollout-nosos-shara2e7-rosoom-hub-and-installers.md). Require each pilot's durability, parity, safety and latency evidence before expanding exposure.

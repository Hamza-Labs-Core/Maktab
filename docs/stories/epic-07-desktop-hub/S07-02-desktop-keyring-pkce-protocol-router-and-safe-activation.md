# S07-02 — Native keyring, PKCE, protocol routing and safe activation

## Metadata

| Field | Plan |
|---|---|
| Epic | 7 · Desktop Cloud SDK, shared Slint UI kit and optional Hub |
| Wave | Desktop foundation |
| Priority | P0 |
| Estimated effort | 8–12 engineering days, planning estimate |
| Dependencies | S00-02, S00-04, S07-01 runtime ports, signed package identities for platform tests |
| Scope | Windows, macOS, Linux · Slint =1.19.1 · [Epic design](../../system-design/07-desktop-sdk-hub-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** — As a desktop user, I want to sign in through my browser and open a selection of files safely, even if the Hub is absent.

**AR** — بصفتي مستخدمًا لتطبيقات سطح المكتب، أريد تسجيل الدخول عبر المتصفّح وفتح عدة ملفات بأمان حتى عند عدم تثبيت تطبيق «مكتب» المركزي.

## Affected Repos, Crates & Files

- Maktab · `crates/maktab-desktop/{Cargo.toml,src/credentials.rs,src/oauth.rs,src/activation.rs,src/ipc.rs,src/platform/{windows,macos,linux}.rs}`, `tests/{native_store,oauth,activation,ipc}.rs` in that crate. Verify the [S00-04 registrations](../epic-00-wave0-foundations/S00-04-register-hamza-labs-auth-clients.md) for QA, Stage and Production.
- Shara2e7 2053a6d · `viewer/src/main.rs:306–376`, `viewer/Cargo.toml`, `README.md:39`. Rosoom 85cd614 · `rosoom-slint/src/bin/rosoom.rs:5–47`, `rosoom-slint/Cargo.toml`, CLI examples and snapshot jobs.
- Wathaeq 8c2936d · `wathaeq/src/main.rs:1614`. Jadawel 12c0e94 · `crates/jadawel/src/main.rs:191`. Nosos c478dc8 · `nosos/src/main.rs:166`. Add activation-only wiring to binary manifests and tests in each binary crate.

Paths are repo-relative. Maktab paths and new host modules are planned changes. Preserve existing local defaults. Enable the optional `cloud` feature explicitly in official connected distributions.

## Concrete Technical Design

### 1. Remove the data-loss path in both feature configurations

```rust
enum Activation { OpenOne(FileGrant), OpenRef(RegionalRef), OAuthReturn(PendingId, Code) }
trait ActivationSink { fn deliver(&self, item: Activation) -> Result<(), OpenError>; }
trait SecretStore {
    fn unlock(&self, scope: StoreScope, purpose: Purpose) -> Result<Secret, StoreError>;
    fn replace(&self, key: StoreKey, value: Secret) -> Result<(), StoreError>;
    fn forget(&self, key: StoreKey) -> Result<(), StoreError>;
}
```

The activation-only variant exposes only OpenOne. Return credentials through an opaque, zeroizing Code type with redacted formatting. Parse native arguments before any legacy String conversion. Split OS file lists into one typed grant per window. When a separate process is required launch the trusted executable directly with exactly `--open-one <path>`. Treat the operand as data, never a flag or subcommand. Validate arity before all I/O. Use the existing bounded reader and never synthesize edit/export arguments. Reject extras and ambiguous bare file pairs. Preserve explicit CLI functions, no-argument behavior and supported single-file opens.

Shara2e7 passes iter.next() to snapshot. Rosoom passes args.next() to save_png. Remove both positional output paths. Replace with `snapshot --input <path> --output <new.png>` and retain explicit dark mode where supported. Reject existing outputs including hardlink/symlink aliases. Create a fresh output exclusively and encode through that handle. Update help, fixtures and scripted callers in the same change. Never route shell or protocol events through snapshot mode.

### 2. Route links without conferring access

Recognize only `maktab://open/{region}/{workspace}/{doc}` with allowlisted region and typed opaque IDs. Reject query, fragment, authority tricks, encoded separators and duplicate or unexpected segments. Require matching authorized workspace and document type before opening. Regional HTTPS share and Sign links stay on their approved origin in the browser. An unsolicited callback cannot create a new account session.

Proposed general IPC uses 64 KiB maximum length-prefixed v1 frames. Request `{v,request_id,expires,target_app,kind=OpenRef|Wake|Status}`, reply `{v,request_id,result,pending_count?}`. Use per-user local named pipes with restrictive ACL or private Unix sockets with peer identity, scope authorization, TTL and request deduplication. No raw files, access tokens, callback codes or arbitrary commands. Use OS grants across sandboxes. Only a dedicated verified, one-shot return channel can deliver the reverse-domain callback to its originating process. If this cannot be guaranteed skip that fallback. The Hub is optional.

### 3. Sign in after explicit intent

Drive `AccountSwitcher(accounts,active,locked,busy) → sign-in/resume/switch/sign-out` on the UI thread. Pass only owned sanitized events via Weak::upgrade_in_event_loop. Never probe stores when signed out. Bind the public maktab-desktop client to the selected environment and immutable workspace. Consumer issuer is https://auth.hamzalabs.dev. Regulated me-ksa uses the configured domestic broker with Nafath, local OIDC or SAML exclusively. Disclose the consumer identity boundary. Keep workspace data on its regional host.

1. Generate a fresh state, nonce and verifier, PKCE S256. Bind a random port on 127.0.0.1 or ::1 before opening the external browser. Use `http://127.0.0.1:<ephemeral>/oauth/callback` or `http://[::1]:<ephemeral>/oauth/callback`. Match peer, authority, GET, path, state, deadline and a single code. Close on completion or cancellation. Exchange once with identical redirect and verifier. Use [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252.html).
2. On bind failure start a new authorized attempt with exact `dev.hamzalabs.maktab:/auth/callback` and no authority. Never accept OAuth through maktab://. Where the callback is unavailable use [RFC 8628](https://www.rfc-editor.org/rfc/rfc8628.html) Device Code via `/device_authorization` and `/activate`. Display only the user code and trusted verification URI. Honor polling interval, pending, slow_down (+5 s), expiry, denial and cancellation.
3. Validate discovery, pinned issuer, rotating ES256 JWKS, aud, sub, exp, iat, sid, amr and applicable nonce/auth_time. Keep IdP and regional five-minute Ed25519 DPoP-bound access tokens separate. Use a per-credential OS lock for refresh across processes. Reread the current generation after locking and atomically replace the sealed record. Workspace `lease(sync,owner_uuid,fence_i64,expires_ms)` controls sync only. Never hold it as a substitute for the refresh lock.
4. Before sign-out resolve unsynced changes, revoke online via `/token/revoke`, invalidate outstanding callbacks, clear session records and memory, then enter signed-out mode. Offline logout reports unavailable server revocation. Require reauthentication for any policy-permitted retained encrypted mirror.

### 4. Implement native stores explicitly

The platform label “keyring-core 4.2” maps to the published [keyring 4.2.0 façade](https://docs.rs/crate/keyring/4.2.0) with [keyring-core 1.x](https://docs.rs/crate/keyring-core/latest). Confirm the resolved versions before integration. Select explicit native providers. Separate session, DPoP and mirror purpose keys by environment, OS user, issuer, account, region and sandbox domain.

- Windows Credential Manager stores small wrapping keys. Enforce [2,560 B](https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentialw) on the final encoded blob. Seal large refresh records in owner-only atomic files. Never truncate.
- macOS uses a provisioned team-prefixed [Keychain access group](https://developer.apple.com/documentation/security/sharing-access-to-keychain-items-among-a-collection-of-apps) on signed suite binaries. Verify entitlements and prevent cross-environment reads.
- Linux host uses Secret Service. Flatpak derives wrapping material via the [per-app Secret portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Secret.html). Use OpenURI and document grants. Treat different app IDs as independent stores.
- Distinguish unavailable, locked, denied and absent secrets. Offer an explicit online memory-only session where allowed. Disable persistent offline access. No plaintext or sample-store fallback.

## TDD & Regression-Gate Test Plan

### Write these failing tests first

1. Make disposable two-file tests fail on the frozen snapshot paths. Retest the new grammar, Windows item lists, Finder events, Flatpak grants, non-UTF-8 native paths where supported, leading dashes, edit-like names and explicit snapshot creation. Reject existing output aliases and simultaneous creates.
2. Use fake browser, listener and clock. Test IPv4 and IPv6 random ports, state replay, swapped authority, timeout, reverse-domain handoff and Device Code slowdown/cancel. In QA exercise discovery, JWKS rotation, wrong alg/issuer/audience, missing claims, nonce, DPoP and revocation. Assert zero global identity calls under regulated policy.
3. Count encoded byte boundaries at 2,559, 2,560 and 2,561. Test large refresh rotation, competing processes, locked stores, entitlement mismatch, portal denial, sandbox isolation, offline sign-out and no plaintext leftovers.
4. Fuzz bounded link and IPC decoders. Verify invalid frames, duplicates and expired requests have no side effects. Cancel a pending switch and deliver a stale callback. Assert no UI update, no credential mutation and no Hub dependency.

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

Emit activation.route, ipc.result, account.transition, oauth.flow, oauth.outcome and credentials.operation with enum origin, flow, platform, byte bucket, latency and failure class. Never log argv, browser URL, callback query, verifier, nonce, state, user code or store identifiers.

Use one maktab-telemetry subscriber per process. Include request_id, tenant_id, workspace_id, doc_id, actor_id, region and op_id when available as scoped opaque values. Omit sensitive identifiers under restrictive policy. Write daily rotating JSON files with a size cap and seven-file retention in a private, policy-approved MAKTAB_LOG_DIR or local app state directory. Retain the flush guard. Gate the file sink and its dependency off wasm32. Keep me-ksa diagnostics local to authorized devices with no foreign export. Inject canary plaintext, names, paths, URLs, tokens, cookies, OTPs, passcodes, capabilities and Vault keys. Verify none appears in spans, errors or rotated files. Test unwritable directories and log queue saturation without blocking edits.

## Acceptance Criteria

- [ ] Both vulnerable binaries reject a second bare path before file I/O in local and connected builds. Explicit snapshots still work with a new output.
- [ ] All five binaries support isolated typed input with or without Hub. A deep link cannot supply authorization, output arguments or OAuth credentials.
- [ ] Loopback, registered fallback and Device Code complete under approved policy. Cancellation and replay preserve account state.
- [ ] Native credentials rotate without truncation, cross-account reads or plaintext fallback. Signed-out local startup never probes a store.
- [ ] Attach CI evidence for all five regression suites, ≤5% startup regression, zero signed-out cloud I/O and isolated multi-file activation. Record upstream blockers explicitly before release.

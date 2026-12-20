# S01-01 — Leptos bilingual shell, local files and Cloudflare Worker

## Metadata

| ID | Wave | Priority | Dependencies | Estimated effort |
|---|---|---|---|---|
| S01-01 | 1 · Web and WASM | P0 | S00-01, S00-02, S00-03. S00-04 for regional login handoff | 5–7 engineering days |

[System design](../../system-design/01-web-wasm-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Preservation and parity](../../spec/02-collab-and-docusign-parity.md)

## User story and bilingual UX

**EN** — As a visitor I can choose English, open a local file and save a copy without signing in. “Open file”, “Save a copy” and “Keep editing” remain available by keyboard.

**AR** — بصفتي مستخدمًا، أريد فتح ملف محلي وحفظ نسخة منه دون تسجيل الدخول. أتنقل بلوحة المفاتيح بين «فتح ملف» و«حفظ نسخة» و«متابعة التحرير» وأغيّر اللغة دون فقدان عملي.

## Exact affected crates and files

Proposed Maktab paths are relative to the workspace root. Brace lists enumerate individual files.

- `crates/maktab-web/{Cargo.toml,index.html,style.css}`, `crates/maktab-web/src/{main,app,locale,commands,files,regions,a11y,session}.rs` and `crates/maktab-web/locales/{ar,en}.json`.
- `crates/maktab-protocol/src/{lib,web}.rs` for engine, format and local error enums. `workers/edge-gateway/{wrangler.shell.toml,src/shell.ts,src/index.ts,public/_headers,tests/static.test.ts}` for the `maktab-shell` anonymous host.
- `crates/maktab-web/tests/{shell,files}.rs`, `tests/web/{shell.spec.ts,fixtures/shell-rtl.json,measure-transfer.ts}` and `.github/workflows/web.yml`. Build emits hashed WOFF2 assets and release manifest into the deployment directory.

## TDD test plan — write first

Land these failing cases before the production changes. Run Rust checks only in GitHub Actions through S00-02. Exercise Chromium, Firefox and WebKit with synthetic documents, pinned fonts, locale, DPR and viewport. Record manual Arabic IME and screen-reader results alongside automated evidence.

1. **Unit.** Table-test locale precedence, matching keys, bidi isolation, region allowlist, command enablement and dirty transitions. Model stale save completion when a later revision exists, picker cancellation, permission revocation, source change and failed close.
2. **Browser/WASM.** Start with no account. Use fake local handles and native file input, drop two files, select one, verify byte-identical unchanged download and delayed URL cleanup. Switch language mid-focus. Assert named landmarks, visible focus, dialog restoration, live status and no duplicate shortcuts.
3. **Arabic IME and RTL golden.** Compare toolbar order, focus path and accessible names for `تَقْرِير Q4 ٢٠٢٦.docx` at 100% and 200% zoom. Compose in a test editor, switch language, and ensure Enter does not dispatch Open or Save mid-composition.
4. **Security and budget.** Stage GET/HEAD and invalid methods, host, credential, query, traversal, missing WASM and `/s/`, `/sign/`, `/auth/callback` paths. Require rejection without echo, redirect or HTML fallback. Inspect CSP, MIME, cache headers and requests. A cold launcher must load zero engines and stay ≤750 KiB including ~136.9 KiB UI WOFF2. Test 4 MiB + 1 byte fixture failure in the meter.
5. **Worker-crash recovery.** Use a fake engine port that traps after the user selects a save target. Expect no writable stream, a retained dirty revision, one restart request, stale replies ignored and keyboard focus on recovery actions.

## Concrete technical design and implementation order

```rust
enum Locale { Ar, En }
enum Route { Home, Local(Engine), RegionChoice }
struct ShellState { locale: Locale, route: Route, rev: u32, saved: u32, phase: Phase }
struct SaveIntent { session: [u8; 16], rev: u32, format: Format, destination: Destination }
enum SaveOutcome { Written(FileStamp), DownloadOffered, Cancelled, Failed(Code) }
trait SessionPort {
    fn open(&self, engine: Engine, source: LocalSource) -> Result<(), Code>;
    fn export(&self, intent: SaveIntent) -> Result<u32, Code>;
    fn restart(&self) -> Result<(), Code>;
}
```

1. Mount `AppShell` with Leptos CSR signals. Choose an explicit language then browser preference then Arabic. Apply `lang` and `dir` at the root before paint. Use logical margins, `bdi` around names, text-only output, isolated Latin shortcuts and responsive toolbar overflow. Keep editor nodes keyed by session across language changes. Provide skip link, navigation, main region, labeled buttons and polite status. Suppress command dispatch for composing events.
2. Implement `SessionPort` against a test double until S01-02. Route five launcher actions by enum. Reject unsupported magic and size before allocating a transfer copy. Keep the immutable original in tab memory. Start `showOpenFilePicker` or `showSaveFilePicker` directly in a secure-context click. Use `input[type=file]` and typed Blob downloads where unsupported. Treat cancellation as no change. Queue independent file activations and prompt before replacing dirty work.
3. Bind target and output to session and revision. Check preservation, write permission and original stamp plus digest on overwrite. Redirect a changed original to Save a copy. Await `createWritable`, write and close, abort on errors. Only mark a matching revision saved after close. Revoke object URLs after use. Announce “Download offered / التنزيل متاح” and retain unconfirmed work. On a crash suspend writes until S01-02 restores the session.
4. Publish a Workers Static Assets build for `maktab.hamzalabs.dev` with `ASSETS` and `run_worker_first: true`. Match only the exact root and known release paths, reject requests with credentials or query data and disable request logging. Serve no auth, API or R2 binding here. Navigate via fixed regional BFF links without referrer, tokens, document data or return URL. KSA tenants stay on `me.maktab.hamzalabs.dev` with a domestic identity override when required.
5. Pin hashed module URLs and manifest in HTML. Revalidate HTML, serve hashed assets immutable for one year, respond to errors with `no-store`. Set WASM and WOFF2 MIME, `nosniff`, `no-referrer` and restrictive self-only CSP permitting WASM compilation, dedicated workers and CSSOM geometry. Deny embedding, plugins and form submissions. Apply headers to handler responses too. Retain previous assets for rollback and test mixed-release failure. Measure all compressed bodies through first usable frame and semantics for each connected adapter.

## Tracing and telemetry rules

Emit `shell.mount`, `locale.change`, `file.pick`, `file.save` and `session.recover` with engine, locale, picker mode, size bucket and outcome code only. Drop browser error messages, local filenames and navigation URLs.

Use the S00-02 `tracing` console subscriber in each web realm with `request_id`, `op_id`, `region`, `tenant_id`, `workspace_id`, `doc_id` and `actor_id`. Use ephemeral request and operation IDs and leave unavailable identity fields empty. Emit only allowlisted enums and bounded counters. No file appender, global telemetry endpoint, raw exceptions, paths, document text, user identifiers, credentials, cookies, OTPs, capabilities or Vault keys. Assert redaction with injected sentinels in both realms.

### Platform guardrails

Enforce the [eight platform catches](../../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

## Acceptance criteria

- [ ] Both languages pass keyboard, focus, zoom, bidi and composition tests. Each file receives an independent session.
- [ ] Picker and download paths preserve unchanged bytes. Cancellation, crash and stale completion cannot clear newer edits.
- [ ] The staged host serves only anonymous release assets with the expected headers. Login goes straight to a regional BFF.
- [ ] Measured launcher ≤750 KiB, zero eager engines and a CI gate of ≤4 MiB per integrated cold document.

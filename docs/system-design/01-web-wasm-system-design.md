# Epic 1 — Web and WASM system design

**Status** • Proposed implementation for Wave 1 after S00-01 through S00-03. S00-04 owns regional login. Sizes below are transfer targets to verify in CI. Rust snippets describe proposed interfaces. Engine names refer to the inspected Phase 2 revisions.

[Platform](../spec/00-master-platform-spec.md) · [KSA boundaries](../spec/01-ksa-me-residency-compliance.md) · [Collaboration and Sign](../spec/02-collab-and-docusign-parity.md) · [Font and pin prerequisite](../stories/epic-00-wave0-foundations/S00-01-pin-convergence-and-font-packs.md)

## 1. Scope, ownership and trust boundaries

A visitor can start in Arabic or English, choose one local document, work without uploading it, and save a copy. The main thread owns focus, accessibility, file permissions and recovery. A dedicated, single-threaded Rust/WASM worker owns parsing, shaping, mutation, history and rasterization for one session. The browser renders a real DOM interface around the canvas. The Cloudflare Worker only serves public application resources.

| Owner | Responsibilities | Explicit boundary |
|---|---|---|
| `crates/maktab-web` | Leptos CSR, locale, launcher, file broker, supervisor, semantic DOM, IME, compositor | No engine linkage or parsing. Keep handles, immutable input, pending commands and acknowledged journal in the tab. |
| `crates/maktab-protocol::web` | Versioned typed requests, acknowledgements, error codes, limits, semantic and selection patches | Browser-local transport. The 36-byte `maktab.collab.v1` frame remains an SDK concern. |
| `crates/maktab-wasm` | Five independent builds with exactly one engine feature each, common dispatcher, font and pixel adapters | No Slint, CLI, filesystem, sockets, shared memory, Rayon or native log writers. No cross-engine shared heap. |
| `workers/edge-gateway` | Anonymous release at `https://maktab.hamzalabs.dev`, static assets and region choices | No session, telemetry, API proxy, uploads, preview generation, R2 access or document routes on this host. |
| Regional BFF and SDK | Account, immutable home region, capabilities, preservation manifest, future sync, authenticated recovery and Sign | Regional origin serves its own matching static build for private sessions. No regional identifiers in public asset URLs, headers or referrers. |

### Deployment contract

Publish a versioned manifest and immutable content-addressed CSS, JS modules, WASM, WOFF2 and packs together. HTML pins the release and manifest hash. Serve GET/HEAD on the exact host with an allowlist for `/` and known assets, no path-derived imports or user-controlled redirects. Use a Workers Static Assets `ASSETS` binding, `run_worker_first = true` and explicit 404s for misses. Check request method, host, query, credentials and path before asset lookup. Keep static requests anonymous, drop ambient cookies at ingress and reject authorization headers. Never echo rejected input, log request URLs or return HTML for missing modules. Use in-memory navigation or enumerated URL fragments without document identifiers. Disable application request logging, analytics, third-party dependencies at runtime and reporting endpoints.

Set `Cache-Control: no-cache` on HTML and current release pointer, `public, max-age=31536000, immutable` on hashed files, `no-store` on errors. Preserve ETags and content negotiation. Verify `application/wasm`, JavaScript module MIME, `font/woff2` and `application/octet-stream` for opaque packs. Apply headers to every returned response, including script-generated responses. Enforce `nosniff`, `Referrer-Policy: no-referrer` and CSP `default-src 'none'` with `script-src 'self' 'wasm-unsafe-eval'`, `worker-src 'self'`, `connect-src 'self'`, `font-src 'self'`, `style-src 'self'`, `img-src 'self' blob:`, `object-src 'none'`, `frame-ancestors 'none'`, `base-uri 'none'` and `form-action 'none'`. Use scoped CSSOM properties for geometry. Restrict worker script responses to self-hosted code and packaged assets. No COOP/COEP dependency. Test the actual headers on staging against [Cloudflare routing](https://developers.cloudflare.com/workers/static-assets/routing/worker-script/) and [asset headers](https://developers.cloudflare.com/workers/static-assets/headers/).

Keep the previous immutable set addressable across deploys. Require release, protocol and pack versions to agree at handshake. On skew, stop before transferring input, preserve dirty sessions on the old release and offer reload after export. Roll back HTML and manifest together. No service-worker interception of authenticated traffic.

### Transfer gates

Count encoded response bodies from a clean profile with HTTP cache and IndexedDB empty, including redirects, glue, manifests, locale data and every request until the fixture's first usable, correctly shaped viewport and semantic tree. Exclude only the locally chosen file. Run separately for each app, locale and pixel path. Record request lists, compressed sizes and peak allocations as CI artifacts. Do not hide required packs behind an early ready event.

| Milestone | Included assets | Gate |
|---|---|---|
| Interactive home | HTML, CSS, Leptos WASM and glue, strings, icons, UI WOFF2 (~136.9 KiB total) | ≤750 KiB. Zero engine or document font requests. |
| Cold first document | Home plus exactly one engine, its bootstrap, required fonts and first-view dependencies | ≤4 MiB total per engine. At 750 KiB home and 374 KiB Base this leaves 2,972 KiB for all remaining assets. |
| Warm reopen | Pinned module cache and revalidated packs | No redundant pack body on a valid hit. Test offline reopen with assets already available. |

Split optional tools, remove unused features, optimize release WASM for size and inspect the dependency graph before any budget exception. Block release on overage. Warm cache and offline availability of a previously loaded shell do not guarantee a first visit offline.

## 2. Shell and file lifecycle

`AppShell` owns `Locale::{Ar,En}`, `Route::{Home,Local(Engine),RegionChoice}`, `SessionState` and a command registry shared by menus, keyboard and accessible buttons. Set `html.lang` and `dir` before mount using explicit choice, then supported browser preference, then Arabic. Use logical CSS, bidi isolation for filenames and identifiers, localized numbers for display, and content direction from each paragraph, sheet or shape. Mirror navigation affordances only where directional. Keep physical page coordinates, diagrams and formulas stable. A language change updates labels, focus and layout without remounting the editor or replacing an active composition.

```rust
enum Engine { Nosos, Wathaeq, Jadawel, Rosoom, Shara2e7 }
enum Phase { Empty, Picking, Starting, Opening, Ready, Saving, Recovering, ReadOnly, Closed }
struct LocalSource { file: web_sys::File, handle: Option<JsValue>, stamp: FileStamp }
struct SaveIntent { session: [u8; 16], rev: u32, format: Format, destination: Destination }
enum SaveOutcome { Written(FileStamp), DownloadOffered, Cancelled, Failed(Code) }
trait FileBroker {
    async fn pick(&self, engine: Engine) -> Result<LocalSource, Code>;
    async fn save(&self, intent: SaveIntent, bytes: js_sys::ArrayBuffer) -> SaveOutcome;
}
```

1. Begin the picker synchronously from user activation. Feature-detect secure-context File System Access methods separately. Fall back to a single-file `input` or a one-file drop. Cancellation returns to the previous state. Queue extra files as independent activations with dirty-state prompts. Never interpret a second path as a destination.
2. Check size against the lesser of the engine policy and the session memory allowance before reading. Retain an immutable, bounded byte snapshot for restart and unchanged export. A disk-backed `File` can become unreadable after an external change. Transfer a separate owned buffer after handshake. Sniff only bounded magic in the broker, verify format, archive limits, decompression, recursion, media and operation counts in the worker. Reject mismatches, prohibit active content and resolve no document-supplied URL. Treat all returned strings as text.
3. Capture a save target on the click using [showSaveFilePicker](https://developer.mozilla.org/en-US/docs/Web/API/Window/showSaveFilePicker) before asynchronous export. Request permission only for explicit writes. Default to Save a copy. Check original identity, size, modification time and digest before an authorized overwrite, recheck before opening the writable, and redirect conflicts to a new copy. The API provides no cross-process compare-and-swap. Never auto-overwrite after a race or permission loss.
4. Bind export to a committed revision. Unchanged export uses original bytes. For edits, check preservation flags and writer support before creating output. Reject silent simplification, invalid signatures, decryption or truncation. Offer an explicitly labeled converted copy where safe. Write, await close, then mark only that revision saved. Abort on failure and keep the dirty journal. Separate Save As target selection from actual `FileBroker::save`. For fallback create a typed Blob, sanitized download name and a visible download link, revoke the URL after use or disposal. Report “Download offered / التنزيل متاح” without claiming a disk write. Keep recovery until explicit confirmation or discard.
5. Close aborts outstanding requests, releases frames and listeners, terminates the worker and drops all local text, buffers, handles and object URLs after dirty confirmation. No document persistence in the public font cache.

## 3. Worker protocol and scheduling

Build `maktab-wasm` five times with mutually exclusive features and generated module entry points. Each imports its own wasm-bindgen glue by pinned URL. The shell launches only the selected module worker. Use one of the `nosos`, `wathaeq`, `jadawel`, `rosoom` or `shara2e7` features per wasm32-unknown-unknown build. Compile-time checks reject zero or multiple engines in production entry points. Shara2e7 may link Rosoom libraries internally without launching its worker. Each worker receives a new random session nonce, a monotonically increasing generation and fresh request sequence. Use checked fixed-width integers, rotate session before overflow, never round u64 identifiers through JS numbers.

```rust
struct Envelope<T> {
    v: u16, session: [u8; 16], generation: u32, request: u32,
    rev: u32, view: u32, body: T,
}
struct Op { id: [u8; 16], command: Command }
enum Command { Text(TextEdit), Pdf(PdfEdit), Sheet(SheetEdit), Scene(SceneEdit) }
enum PixelMode { Bitmap, StraightRgba8 }
enum Code { BadVersion, BadFrame, CorruptPack, MissingFont, Unsupported,
            Limit, Permission, Conflict, UnsafeExport, Trap, TimedOut, Cancelled }
enum Request {
    Hello { engine: Engine, release: [u8; 32], bitmap: bool },
    Install(PackRef), Open { format: Format, len: u32 }, New { rtl: bool },
    Apply(Op), Paint(Viewport), Hit(Point), Describe(Window),
    Export(Format), Cancel(u32), Release(u32), Close,
}
enum Reply {
    Ready(Caps), Installed(PackId), Opened(Meta), NeedPack(PackId),
    Applied { id: [u8; 16], next: u32, patch: Patch },
    Frame(FrameMeta), Selection(Selection), Semantics(Patch),
    Bytes { len: u32 }, Failed { code: Code, retryable: bool }, Closed,
}
struct FrameMeta { lease: u32, x: i32, y: i32, w: u32, h: u32,
                   stride: u32, partial: bool, mode: PixelMode }
trait EngineSession {
    fn open(&mut self, format: Format, bytes: &[u8]) -> Result<Meta, Code>;
    fn apply(&mut self, op: &Op) -> Result<Patch, Code>;
    fn paint(&mut self, view: Viewport, limits: &Limits) -> Result<Surface, Code>;
    fn describe(&self, window: Window) -> Result<Patch, Code>;
    fn export(&self, format: Format) -> Result<Vec<u8>, Code>;
}
```

Use `postMessage({header, payload}, transferList)`. Encode the header as bounded versioned binary DTOs with explicit tags, checked lengths, enum validation and no trailing data. Transfer a separate `ArrayBuffer` for input, packs and exported bytes, or one `ImageBitmap` for a frame. No pointers into growable WASM memory cross the boundary. Define a 256 KiB control cap, page large patches and put bulk input in validated attachments. Reject unexpected payloads, malformed dimensions, unknown methods, mismatched session and out-of-order writes before mutation. Group commands under the active engine tag.

Serialize mutations with one outstanding write. Validate base `rev`, stage and atomically commit, advance the transport revision even on undo, then acknowledge. Keep operation IDs for idempotence, reject reused IDs with different content. Queue subsequent intents until their selection can be rebased or return a conflict. Navigation increments `view` independently. Accept write acknowledgements by session, generation, request and base revision even if the view has moved. Discard outdated visual patches and refresh them. Collapse queued paints to the latest viewport, prioritize input over prefetch and return to the worker event loop between bounded chunks. A cancellation message cannot interrupt synchronous WASM. Use a host watchdog for stuck calls.

```mermaid
sequenceDiagram
    actor U as User
    participant S as Leptos shell
    participant A as Static assets
    participant W as Selected worker
    participant I as Font cache
    U->>S: Open local file
    S->>S: Check size and retain immutable source
    S->>A: Fetch one pinned module and WASM
    S->>W: Hello with version and capabilities
    W-->>S: Ready after canvas probe
    S->>I: Read required pack by digest
    alt Missing or corrupt
        S->>A: Fetch allowlisted public pack
        S->>I: Verify and cache when possible
    end
    S->>W: Install verified pack bytes
    W-->>S: Installed
    S->>W: Open with transferred input copy
    W-->>S: Opened with limits and permissions
    S->>W: Paint and Describe visible window
    W-->>S: Frame plus semantic patch
    S->>S: Commit matching revision and view
    S->>W: Release frame credit
```

## 4. Font loader and pixels

Use S00-01's shared `FontPackManifest` and runtime registry. Keep the 10.44 MiB bundled TTF set out of the shell and all web engine binaries. The ~136.9 KiB WOFF2 subset supplies bilingual controls only. Load the Brotli-compressed Base Doc Pack (Carlito Regular, Noto Naskh Arabic Regular and Nosos Symbols, 399 signs neither has) for office layout. Staging keeps the smallest verified stream for each pack among Brotli quality 9 and quality 11 in generic mode and quality 11 in font mode. The raw container and font digests stay unchanged. A PDF can use embedded faces and request allowed fallback pairs. Extended bold, italic, Caladea, Liberation Mono, Noto Sans Symbols 2 and Noto Emoji packs load by fixed ID on demand. The manifest maps stable face IDs to font indices, coverage, style, lengths and SHA-256 hashes. Never send characters, ranges, document font names or arbitrary URLs to the asset host.

```rust
struct PackRef { schema: u16, id: PackId, version: u32, br_len: u32,
                 raw_len: u32, br_sha256: [u8; 32], raw_sha256: [u8; 32] }
trait PackStore {
    async fn read(&self, key: &PackRef) -> Result<Option<Vec<u8>>, Code>;
    async fn put_verified(&self, key: &PackRef, compressed: &[u8]) -> Result<(), Code>;
    async fn evict(&self, key: &PackRef) -> Result<(), Code>;
}
```

- Serve the Brotli file as opaque bytes without `Content-Encoding: br` on the inner payload. Cache compressed bytes in IndexedDB `maktab-fonts-v1/packs` keyed by schema, ID, version and digest. Deduplicate concurrent requests. Recheck length and hash on every hit. Delete corrupt entries, retry the pinned resource once with cache bypass, then fail closed. Preserve the previous version until the active release no longer references it. Evict least recently used inactive packs first on quota pressure. IDB denial or blocked upgrade falls back to memory.
- Transfer a copy after integrity checks. Bound decoded length and face count before and during worker-side Brotli decompression, check raw digest, validate font tables and register all faces atomically. Bind DOM editing fonts to the same verified faces via `FontFace` when needed. For missing Base, show retry and keep input intact. For missing extensions, disclose substitution and prevent fidelity-sensitive export. Relayout from logical anchors, bump font epoch and discard obsolete geometry. Never swap a composing input mid-preedit.
- Probe actual worker 2D context creation, bitmap transfer and receipt. For CPU raster output, convert premultiplied pixels to straight sRGB RGBA8 once, zero RGB at alpha zero and clamp rounded `channel * 255 / alpha`. Wathaeq's straight output skips conversion. Validate checked `w * h * 4`, stride and bounds. Copy into independent `ImageData`, paint to worker-owned `OffscreenCanvas` and call [transferToImageBitmap](https://developer.mozilla.org/en-US/docs/Web/API/OffscreenCanvas/transferToImageBitmap). Transfer ownership. Main-thread Canvas2D draws and closes every bitmap, including stale and failed frames. Retain the DOM canvas in the shell so a dead worker cannot strand it.
- If capability probing or a live transfer fails, request repaint with an owned tight RGBA `ArrayBuffer` transfer. Create `Uint8ClampedArray` and `ImageData` for `putImageData` in backing-store coordinates. Never JSON-encode pixels. Allow two outstanding frame credits per session, return each exactly once on consumption or discard. Cap each surface at 4 MP and live frame cache at 32 MiB initially. Tile larger views. Include outstanding, cached and scratch allocations in admission checks. Lower resolution visibly on pressure. Enforce separate engine decode and WASM memory ceilings.
- A single invertible transform maps document units through crop, rotation, zoom, scroll and CSS origin to screen, then DPR to physical pixels. Use the inverse for hits, the CSS transform for DOM overlays and integer device edges for tiles. Observe resize, DPR and zoom changes. Use fixed-point scale keys or exact scale bits so adjacent fractional zoom values cannot alias. A frame key includes session, generation, revision, view, scale, content identity, options and font epoch.

## 5. Arabic input, selection and accessible DOM

Use an anchored, focusable native textarea for the active plain-text editing span, with explicit language, direction and a programmatic label. Keep the canvas as a visual layer with `aria-hidden=true`. Show native preedit and caret at the worker's CSS caret rectangle, suppress duplicate ink in that region and restore the shaped view after acknowledgement. The worker owns committed layout. DOM focus and candidate windows remain attached during scrolling. Use the formula bar, cell editor, slide notes, shape label and search box through the same input controller. Disable spellcheck and remote suggestions for private content where supported.

```rust
struct Boundary { utf16: u32, utf8: u32 }
struct TextPoint { block: u32, byte: u32, affinity: Affinity }
struct Selection { anchor: TextPoint, focus: TextPoint }
struct TextWindow { target: Target, rev: u32, start_byte: u32,
                    text: String, stops: Vec<Boundary>, selection: Selection }
struct Composition { id: u32, base: TextWindow, draft: String }
enum InputState { Idle, Composing(Composition), AwaitingAck(Op), Conflict }
```

Build stops for extended grapheme clusters with the same pinned Unicode segmentation as `nosos-text`. Start at (0,0), accumulate `encode_utf16().count()` and UTF-8 lengths, include the terminal stop and offset into the original block. Segment the paragraph before windowing to avoid breaking context. Never normalize, strip harakat or reorder logical text. For `بِ😀A` the boundaries are (0,0), (2,4), (4,8), (5,9). Binary-search the table in either direction. Reject invalid UTF-16 strings and out-of-window ranges. Snap a collapsed position to one stop by affinity, expand a non-empty selection outward then restore anchor/focus order from `selectionDirection`. Delete an entire adjacent cluster. Rebuild stops after edits, including marks that merge with previous text. Distinguish bidi carets with equal byte positions using `Affinity`. Use shaped `Line::hit`, `visual_step` and `selection` for visual movement and disjoint rectangles. Logical replacement uses ordered byte endpoints.

```mermaid
sequenceDiagram
    participant D as Native input
    participant S as Overlay controller
    participant W as Document worker
    D->>S: compositionstart
    S->>S: Freeze target, selection, revision and base string
    loop While composing
        D->>S: beforeinput, compositionupdate, input
        S->>S: Update only native draft and caret
    end
    D->>S: compositionend and final input in browser order
    S->>S: Reconcile actual value once by composition ID
    alt Cancelled or unchanged
        S->>D: Restore selection without mutation
    else Changed
        S->>W: Apply one grapheme-safe replacement at base revision
        alt Revision still valid
            W-->>S: Applied with new caret and layout patch
            S->>D: Restore direction and selection
        else Stale target
            W-->>S: Conflict and fresh text window
            S->>D: Preserve draft and offer retry or discard
        end
    end
```

Track the composition token across browsers that deliver the final input before or after end. Reconcile at end of event sequence against the actual value, deduplicate trailing identical input and process a distinct subsequent edit separately. Derive the changed range using common complete grapheme prefixes and suffixes, including a changed preceding cluster. Ignore shortcut handling during composition. Prefer native cancel/finish on blur, keep unresolved drafts visible and block save or navigation until resolved. Use cancellable `beforeinput` for normal intents and an `input` diff fallback. Route paste as bounded plain text, newline conversion once at the engine boundary and undo through the journal. Retain unacknowledged drafts in tab memory.

### Semantic projection

Publish bounded `Patch { rev, view, upserts, removed, focus, status }` keyed by stable logical IDs. Keep focused nodes mounted during virtualization. Apply text via DOM text nodes only. Mount matching semantic content and frame together, and provide paged keyboard navigation beyond the current viewport. Remove duplicate announcements of the active input, restore prior focus on modal exit and issue concise localized polite status or urgent error announcements.

| App | Accessible interaction | Engine integration point |
|---|---|---|
| Nosos @ `c478dc8` | Article, paragraphs, headings when known, table cells, named editor and selection | `layout_for_editing` maps body lines to `DocPos`. Block tracked-change loss. |
| Wathaeq @ `8c2936d` | Page list, outline, bounded reading text, search results, organizer buttons. Announce image-only pages. | `Document::page_text`, `EditSession` and proposed region renderer. Signature presence alone is unverified. |
| Jadawel @ `12c0e94` | Virtual grid, row and column counts, merged spans, active descendant and formula input | `GridLayout`, `EditSession` and injected clocks for graph and evaluation. |
| Rosoom @ `85cd614` | Named page, node and connector outline, keyboard move and resize | `DiagramSession` and `viewport_report` surface partial renders. |
| Shara2e7 @ `2053a6d` | Slide list, object names, notes and presenter controls | `DeckSession`, isolated slide rendering and separate private presenter DOM. |

## 6. Recovery, privacy and release evidence

The shell records immutable source or blank parameters, release, pack IDs, committed operations, deterministic inputs, saved revision, selection and view. Reserve journal capacity before sending each operation. Use a proposed 8 MiB journal cap. At capacity require a verified lossless checkpoint with equivalent history or an explicit save and reopen, keeping the source and pending draft accessible. Never compact through a lossy writer. This protects against worker failures while the tab lives. Reload, process loss and collaborative offline durability need a separately authorized regional SDK store.

```mermaid
sequenceDiagram
    participant S as Supervisor
    participant W as Worker generation N
    participant R as Worker generation N plus 1
    S->>W: Apply operation at revision k
    W--xS: Runtime trap or watchdog timeout
    S->>S: Freeze input, quarantine pending operation, terminate N
    S->>R: Handshake and reinstall pinned fonts
    S->>R: Reopen original copy and replay acknowledged operations
    R-->>S: Revision k and state fingerprint
    alt Replay matches
        S->>R: Restore viewport and selection
        S->>S: Offer pending draft for explicit reapply
    else Repeated fault or divergence
        S->>S: Stop automatic retries and offer original plus recovery copy
    end
```

Catch rejected initialization, `WebAssembly.RuntimeError`, worker `error` and `messageerror` outside WASM. A worker panic may abort without unwinding. Initial watchdog policy allows 15 seconds for bootstrap, 30 seconds for open or export, 5 seconds for a tile or edit, and 10 seconds for a calculation with a stricter internal deadline. Refresh only on measurable progress with a hard ceiling of twice the original interval. Tune from CI fixtures. Suspend the watchdog while hidden and reprobe on resume. Invalidate generation before termination. Clear leases, callbacks and pending writes. Never retry a disk write, password, export, presentation start or network side effect. Reprompt for encrypted documents. Include an opaque state fingerprint in the acknowledgement patch for each commit. Verify canonical state fingerprints locally after replay, excluding layout, random IDs and timestamps unless captured. One automatic restart per fault episode, then a manual retry or read-only recovery. Surface “Edits restored / استُعيدت التعديلات” only after verification. When a worker cannot recover, offer the original and an explicit local recovery bundle of acknowledged edits and pending drafts with a sensitive-content warning. No silent uploads.

### Telemetry

Install `maktab-telemetry` once per realm. Use `tracing` spans for launch, pack verification, open, apply, render, save, trap and replay. Allowlist event names, engine, release, duration bucket, byte bucket, queue depth, mode, outcome and typed error code. Bind `request_id`, `op_id`, `tenant_id`, `workspace_id`, `doc_id`, `actor_id` and `region`. Local scope uses ephemeral correlation IDs and absent regional values. Propagate correlation through the envelope. Emit structured, sanitized console events only in web builds. Map raw exceptions to codes at the boundary before formatting. Drop arbitrary engine messages, JS stacks, text, filenames, URLs, search terms, formulas, passwords, OTPs, tokens, cookies, capabilities, Vault keys, identifiers from documents and document hashes. Allow only public manifest hashes. Test sentinel leakage from both realms. Native rotating JSON logging belongs to S00-02. No remote sink on the global host.

### Regional and cross-epic invariants

The region chooser navigates directly to an allowlisted regional BFF without passing return URLs or identity. Use existing Hamza Labs OIDC with S256 and host-only `__Host-maktab_session` there, with a KSA-local identity override for regulated tenants. Share and Sign links go directly to their home region with `private, no-store`. Never cache restricted previews, issue source bytes to a watermarked viewer or offer local export against policy. Future regional integration keeps immutable originals, CRDT, preservation manifest and native projection separate. SDK adapters handle IDB/OPFS outbox, stale-epoch branches, selective undo, presence/follow cancellation on local input and sticky anchors. Deletion orphans an anchor. Keep unsupported Suggesting, signing, collaboration and protected export actions unavailable until their capability and preservation gates pass.

### Platform guardrails

Enforce the [eight platform catches](../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

### Delivery order and validation

1. [S01-01-leptos-shell-bilingual-rtl-and-cf-worker](../stories/epic-01-web-wasm/S01-01-leptos-shell-bilingual-rtl-and-cf-worker.md)
2. [S01-02-wasm-worker-protocol-and-font-loader](../stories/epic-01-web-wasm/S01-02-wasm-worker-protocol-and-font-loader.md)
3. [S01-03-nosos-web-editor-and-arabic-ime-overlay](../stories/epic-01-web-wasm/S01-03-nosos-web-editor-and-arabic-ime-overlay.md)
4. [S01-04-wathaeq-web-viewer-organizer-and-tiling](../stories/epic-01-web-wasm/S01-04-wathaeq-web-viewer-organizer-and-tiling.md)
5. [S01-05-jadawel-web-grid-clocks-and-formula-bar](../stories/epic-01-web-wasm/S01-05-jadawel-web-grid-clocks-and-formula-bar.md)
6. [S01-06-rosoom-shara2e7-web-editors-and-presenter](../stories/epic-01-web-wasm/S01-06-rosoom-shara2e7-web-editors-and-presenter.md)

Write failing tests first. GitHub Actions owns all Rust builds and checks, including the S00-02 matrix, wasm-bindgen browser tests, fuzzing of wire and input boundaries, dependency policy, Clippy and CodeQL. Run browser integration on Chromium, Firefox and WebKit with picker and pixel paths forced independently. Pin fonts, viewport, DPR, locale and fixture revisions. Compare semantic and caret geometry exactly with declared raster tolerance for antialiasing. Pair synthetic events with real Arabic keyboard, IME and screen reader checks. Archive only synthetic fixtures and sanitized metrics. Release requires both size gates, cross-origin request audit, trap replay evidence and bilingual keyboard parity.

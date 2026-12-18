# S01-02 — WASM worker protocol, rendering and font loader

## Metadata

| ID | Wave | Priority | Dependencies | Estimated effort |
|---|---|---|---|---|
| S01-02 | 1 · Web and WASM | P0 | S00-01 through S00-03, S01-01 | 8–11 engineering days |

[System design](../../system-design/01-web-wasm-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Preservation and parity](../../spec/02-collab-and-docusign-parity.md)

## User story and bilingual UX

**EN** — As a local editor I want only the selected application to load. I can see “Loading fonts”, “Retry” or “Recover edits” and keep working if a worker fails.

**AR** — أريد تحميل التطبيق الذي اخترته فقط. تظهر لي رسائل «جارٍ تحميل الخطوط» و«إعادة المحاولة» و«استعادة التعديلات» إذا تعذّر فتح الملف أو توقّف المحرّر.

## Exact affected crates and files

Proposed Maktab paths are relative to the workspace root. Brace lists enumerate individual files.

- `crates/maktab-protocol/src/{web.rs,web/frame.rs,web/pack.rs,web/patch.rs}`. `crates/maktab-web/src/{session,supervisor,font_cache,compositor,recovery}.rs`.
- `crates/maktab-wasm/Cargo.toml`, `crates/maktab-wasm/src/{lib,dispatch,fonts,pixels,limits}.rs`, `crates/maktab-wasm/js/{bootstrap,nosos,wathaeq,jadawel,rosoom,shara2e7}.mjs`. Five independent feature builds.
- `crates/maktab-wasm/tests/{wire,fonts,pixels,replay}.rs`, `tests/web/{workers.spec.ts,fixtures/pack-rtl.json,fixtures/trap.mjs}`, `scripts/web/build-workers.mjs` and `.github/workflows/web.yml`.
- Read-only baseline `Nosos/nosos-text/src/{lib,registry}.rs` at `c478dc8`. Consume S00-01's new runtime registration and manifest contract. The current static font table alone cannot satisfy this story.

## TDD test plan — write first

Land these failing cases before the production changes. Run Rust checks only in GitHub Actions through S00-02. Exercise Chromium, Firefox and WebKit with synthetic documents, pinned fonts, locale, DPR and viewport. Record manual Arabic IME and screen-reader results alongside automated evidence.

1. **Unit.** Round-trip every request and response with golden wire vectors. Fuzz invalid tags, truncated envelopes, mismatched attachments, duplicate operation IDs, checked dimensions, opaque, translucent and alpha-zero colors. Simulate quota denial, corrupt hashes, decompression overflow, stale schema and ambiguous acknowledgements.
2. **Browser/WASM.** Boot all five entry points independently with test adapters, then real adapters as they land. Capture module graphs and verify only one feature build loads. Force bitmap success, missing worker canvas, transfer failure and RGBA fallback. Flood resize and delayed replies. Count live frame credits and disposed bitmaps.
3. **Arabic IME and RTL golden.** Compare Carlito and Noto Naskh glyph IDs, advances, clusters and caret stops with the S00-01 native fixture for `العَرَبِيَّة A12 ٣٤`. Deliver a late font while composing. Verify logical selection survives relayout without duplicate commit.
4. **Security and budget.** Reject arbitrary URLs, stale manifests, altered cache bytes, oversized decoded fonts, unexpected attachments and compression bombs before registration. Assert no embedded TTF, native logging, system fonts, shared memory or sibling modules. Measure ≤750 KiB shell and ≤4 MiB cold first document including ~374 KiB Base. Verify warm zero-fetch hit.
5. **Worker-crash recovery.** Inject real WASM unreachable, bootstrap rejection, message decoding failure and watchdog expiry. Trap before and after acknowledgement, while saving and during replay. Assert one automatic restart, stale generation isolation, acknowledged operations applied once and visible pending draft on ambiguity.

## Concrete technical design and implementation order

```rust
struct Envelope<T> {
    v: u16, session: [u8; 16], generation: u32, request: u32,
    rev: u32, view: u32, body: T,
}
struct Op { id: [u8; 16], command: Command }
enum Request {
    Hello { engine: Engine, release: [u8; 32], bitmap: bool },
    Install(PackRef), Open { format: Format, len: u32 }, New { rtl: bool },
    Apply(Op), Paint(Viewport), Hit(Point), Describe(Window), Export(Format),
    Cancel(u32), Release(u32), Close,
}
struct PackRef { schema: u16, id: PackId, version: u32, br_len: u32,
                 raw_len: u32, br_sha256: [u8; 32], raw_sha256: [u8; 32] }
trait EngineSession {
    fn open(&mut self, format: Format, bytes: &[u8]) -> Result<Meta, Code>;
    fn apply(&mut self, op: &Op) -> Result<Patch, Code>;
    fn paint(&mut self, view: Viewport, limits: &Limits) -> Result<Surface, Code>;
    fn describe(&self, window: Window) -> Result<Patch, Code>;
    fn export(&self, format: Format) -> Result<Vec<u8>, Code>;
}
```

1. Build one single-threaded module per engine with an exclusive feature and hashed bootstrap. Reject feature unions. Resolve modules and packs only through the pinned manifest. Map `SessionPort` to a dedicated Worker. Negotiate `Hello → Ready` before input transfer. Use a ≤256 KiB binary header with explicit tags plus a typed transferable attachment. Validate length, protocol, session, generation, request, revision and payload kind. Preserve u64 IDs as bytes. Return `Failed { code, retryable }` on invalid input.
2. Load verified opaque Brotli-9 bytes from IndexedDB `maktab-fonts-v1/packs` by schema, pack, version and SHA-256. Coalesce concurrent reads. Rehash on hit, evict corruption and retry once from an allowlisted hashed asset. Cache only public packs, fall back to memory on quota or privacy denial. Check compressed and decoded limits and hashes, then atomically install Carlito Regular and Noto Naskh Arabic Regular. Keep UI WOFF2 separate. Load optional weight, serif, mono, symbols and emoji packs by ID. A missing Base blocks dependent layout. Report substitution, invalidate font epoch and relayout around logical anchors after optional changes.
3. Serialize `Apply` by base revision. Stage mutations and return `Applied { id, next, patch }`. Cache duplicate results, reject ID collisions. Hold one outstanding edit and collapse paints by view. Chunk expensive loops between event turns. Return `Frame` and `Semantics` for matching revisions. An old view invalidates a frame but cannot erase an acknowledged mutation.
4. Probe `OffscreenCanvas` 2D and `transferToImageBitmap` end to end. Convert premultiplied RGBA8 once for `ImageData`. Transfer the bitmap, draw and close it even on discard. Fall back to a copied straight RGBA8 buffer with checked tight stride and `putImageData`. Transfer no WASM memory. Cap at two frame credits, 4 MP per surface and 32 MiB live frame cache. Return `Release` per lease and tile excess work.
5. Keep an immutable original and bounded 8 MiB acknowledged operation log in the tab, reserving capacity before mutation. Prompt to checkpoint or save and reopen before exhaustion. Catch JS worker failures outside WASM and supervise foreground progress. Invalidate the generation, terminate, recreate once, reinstall pinned packs, reopen a fresh copy and replay acknowledged operations with original logical inputs. Check revision and local state fingerprint. Restore selection and viewport or show a manual recovery option with original and journal. Hold unacknowledged edits for explicit retry. Never repeat file writes, prompts or other side effects.

## Tracing and telemetry rules

Emit `worker.start`, `pack.verify`, `render.frame`, `worker.trap` and `worker.replay` with engine, generation, public pack ID, manifest SHA-256, byte length, source, mode, duration bucket, replay count and typed failure. Never emit document fingerprints, arbitrary font names or raw JS stack traces.

Use the S00-02 `tracing` console subscriber in each web realm with `request_id`, `op_id`, `region`, `tenant_id`, `workspace_id`, `doc_id` and `actor_id`. Use ephemeral request and operation IDs and leave unavailable identity fields empty. Emit only allowlisted enums and bounded counters. No file appender, global telemetry endpoint, raw exceptions, paths, document text, user identifiers, credentials, cookies, OTPs, capabilities or Vault keys. Assert redaction with injected sentinels in both realms.

### Platform guardrails

Enforce the [eight platform catches](../../spec/00-master-platform-spec.md) in the dependency and routing tests. Reject any newly introduced native or signing path outside these boundaries.

- **Region and trust.** Keep `me-ksa` data, previews, keys and telemetry in KSA, using Riyadh and Jeddah with domestic S3, never R2. Use approved CranL or OCI/GCP/Azure regional plans, exclude Fly GCC and unverified AWS Bahrain/UAE. Saudi regulated signing requires domestic DGA licensing and Nafath. AATL alone is insufficient. Keep keys with external HSM/CSC providers and exclude the `cms 0.2.3` private-key builder using `rsa <0.10`.
- **Activation and auth.** One isolated activation per file, never multiple CLI arguments for Rosoom or Shara2e7. Regional BFF handles web OAuth. Native RFC 8252 redirects use verified mobile links, desktop loopback or registered reverse-domain fallback, never `maktab://`.
- **Build and fidelity.** Require S00-01 converged `nosos-text` and `rosoom-render` pins, external fonts and target-gated `tracing-appender` in Wathaeq and Jadawel. Preserve Wathaeq's bounded region tiles, streaming scan assembly requirement and revision-aware verification gate. Never infer validity from signature presence.

## Acceptance criteria

- [ ] Each route instantiates only its own single-threaded worker. Malformed requests cannot mutate state.
- [ ] Cold, warm, corrupt, offline and quota-denied pack fixtures pass. Arabic layout matches the native fixture.
- [ ] Bitmap and fallback paths agree within one channel value on opaque composited goldens. No frame leaks after 1,000 view changes.
- [ ] Trap tests recover acknowledged edits once or visibly stop with a recovery option. Both compressed-size gates pass for each delivered adapter.

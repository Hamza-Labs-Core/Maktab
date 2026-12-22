# S06-06 — Shared PDF export over Wathaeq

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** A PDF export is saved to the device by default. Saving it to the server happens only if the person shares it.

## Metadata

| Field | Plan |
|---|---|
| Epic | 6 · Maktab Drive and collaboration |
| Status | Proposed implementation plan · P0 |
| Dependencies | S06-01–02 and S06-05, pinned render engines, font packs, sandbox and Sign draft intake. |
| Scope | Regional API and workers, SDK, Leptos, cloud Slint, SwiftUI and Compose |
| Design | [Epic 6](../../system-design/06-drive-sharing-search-design.md) · frozen specs 00–02 |

## User Story

**EN** — As an author, I want one action to export a reviewed version to PDF and save it, open it in Wathaeq or prepare it for signature.

**AR** — بصفتي مؤلفًا، أريد تصدير الإصدار الذي راجعته إلى ملف PDF بنقرة واحدة وحفظه أو فتحه في وثائق أو إعداده للتوقيع.

## Affected Crates/Files

Proposed paths in Maktab, with crate paths relative to `crates/`.

- `maktab-server/migrations/06_06_shared.sql` and `maktab-server/src/drive/{exports,pdf_worker,sign_handoff}.rs`
- `maktab-protocol/src/export.rs` and `maktab-collab/src/print/{nosos,jadawel,shara2e7,rosoom}.rs`, `maktab-sdk/src/export.rs`
- `maktab-web/src/drive/`, `maktab-slint/ui/drive/`, `maktab-mobile-core/src/drive.rs`, `apps/{ios,android}/Drive/` and Arabic/English resources
- `maktab-server/tests/epic06_06.rs` and `maktab-sdk/tests/epic06_06.rs`

## Concrete Technical Design

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `app.tenant_id`, `app.workspace_id` and `app.region` via parameterized `set_config(...,true)` from trusted session routing. Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles with minimum grants and locked search path. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

### PostgreSQL migration 06_06

```sql
CREATE TABLE pdf_exports (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, export_id uuid NOT NULL,
 actor_id uuid NOT NULL, source_item uuid NOT NULL, source_version uuid NOT NULL,
 folder_id uuid NOT NULL, destination text NOT NULL
 CHECK (destination IN ('drive','wathaeq','sign')),
 request_mac bytea NOT NULL, renderer_rev text NOT NULL, font_pack_rev text NOT NULL,
 options_cipher bytea NOT NULL, acl_epoch bigint NOT NULL, op_id uuid NOT NULL,
 state text NOT NULL CHECK (state IN
 ('queued','rendering','validating','published','handoff','done','failed','cancelled')),
 output_item uuid, output_version uuid, output_sha256 bytea,
 page_count integer CHECK (page_count>0), envelope_id uuid, error_code text,
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,export_id),
 UNIQUE (tenant_id,workspace_id,actor_id,op_id),
 FOREIGN KEY (tenant_id,workspace_id,source_item,source_version) REFERENCES versions,
 FOREIGN KEY (tenant_id,workspace_id,folder_id) REFERENCES drive_items,
 FOREIGN KEY (tenant_id,workspace_id,output_item,output_version) REFERENCES versions,
 CHECK ((output_item IS NULL)=(output_version IS NULL)),
 CHECK ((output_item IS NULL)=(output_sha256 IS NULL)),
 CHECK ((output_item IS NULL)=(page_count IS NULL)),
 CHECK (output_sha256 IS NULL OR octet_length(output_sha256)=32),
 CHECK (state NOT IN ('published','handoff','done') OR output_version IS NOT NULL),
 CHECK (envelope_id IS NULL OR destination='sign'),
 CHECK (destination<>'sign' OR state<>'done' OR envelope_id IS NOT NULL)
);
CREATE INDEX export_source ON pdf_exports
 (tenant_id,workspace_id,source_item,source_version);
SELECT drive_rls('pdf_exports');
```

### Shared rendering contract

```rust
trait PrintAdapter {
    fn paginate(&self, input: &FrozenVersion, opts: &PrintOptions, fonts: &FontPack,
                sink: &mut dyn PageSink) -> Result<PageReport, ExportError>;
}
trait PageSink {
    fn page(&mut self, page: PrintPage) -> Result<(), ExportError>;
}
trait PdfComposer: PageSink {
    fn finish(self, limits: wathaeq_core::Limits) -> Result<Vec<u8>, ExportError>;
}
trait ExportDestination {
    async fn deliver(&self, job: ExportId, verified: VerifiedPdf)
        -> Result<DeliveryReceipt, ExportError>;
}
```

`FrozenVersion` contains the authorized immutable version, native projection, verified manifest, stable frontier, engine and font-pack digests. `PrintPage` describes media box in points, logical reading order, clipped vector paths, positioned glyph clusters with Unicode text, image resources and transforms. Normalize finite coordinates into PDF's bottom-left origin once, preserve aspect ratios and page rotation. Record unsupported content by source locator. Require clean conflict-free projections for Sign.

| Adapter and verified starting point | Proposed page policy |
|---|---|
| `Nosos@c478dc8/nosos-core/src/layout.rs:36,910` | Consume layout pages, glyphs, lines, tables and images. Preserve sections, margins, footnotes and bidi order. Reject truncated pages. Explicitly select reviewed revision display. |
| `Jadawel@12c0e94/crates/jadawel-render/src/lib.rs:115` | Add print pagination over display lists with print area, fit-to-width, repeated headers, merged ranges and RTL sheet order. Use pinned displayed values. Exclude hidden rows by default, never execute external formulas. |
| `Shara2e7@2053a6d/render/src/lib.rs:14` | One slide per page in deck order, native aspect, static final state, notes and hidden slides excluded by default. Use cancellable raster rendering only for disclosed unsupported effects. |
| `Rosoom@85cd614/rosoom-render/src/lib.rs:271` | Map visible canvas pages, connectors, labels, clipping and z-order into page bounds with explicit scale or poster tiling. Use its text engine and bounded raster fallback. |

These renderers do not already expose a shared PDF writer. Add adapters in Maktab. Pin versioned font packs and shaping. Subset only licensed embeddable fonts with deterministic glyph mapping, Type 0/CID resources, ToUnicode maps and ActualText for complex clusters. Test Arabic joining and logical text extraction. Fail missing required glyphs, truncation and unapproved fallback. Never silently rasterize a whole contract or drop an unsupported object.

### Wathaeq composition and validation

1. In a network-free sandbox validate decompression, page, pixel, object, CPU and memory limits before and during layout. Use the stricter of engine budgets and job limits. Start with 512 MiB resident, 60 seconds CPU, 1,000 pages and 64 MiB output pending workload tests. Abort cleanly on cancellation. No remote fonts, links fetched, macros or PDF active content.
2. Use `Wathaeq@8c2936d/wathaeq-core/src/writer.rs:232–254,323–404,425,511`. Start `PdfBuilder::new()`, reserve Pages and Catalog via `try_alloc_id`, add resources and page streams with `PdfVal` and `try_add_object`, embed bounded images via `try_embed_image_xobject`. Attach Parent, MediaBox, Contents and Resources, fill Kids/Count and catalog with `set_object`, then `set_catalog_id` and `finish_compact(limits)`. Budget the builder **and** final Vec in memory. A page sink bounds adapter scratch space only. A larger job needs a separately validated streaming writer or a clear limit error.
3. Make object order, subset tags, compression settings, font digests, options and timestamps deterministic for the frozen input. Reopen bytes with the restricted parser, verify page count, dimensions, required text and absence of forbidden content. Check representative bounded tiles. Compute SHA-256 over the final bytes and verify after staging. Store it as restricted provenance alongside the renderer and font revisions. Address the object through the workspace HMAC, never a global digest URL. A new PDF is unsigned. Never compact, flatten or rewrite an existing signed PDF. Open or hand off original signed bytes through revision-aware verification instead.

### REST endpoints, states and delivery

`POST I/versions/{v}/pdf-exports {destination,folder,options,reviewed_version?}` → 202 `{export_id,state}`. Clients offer **حفظ في Drive / Save to Drive**, **فتح في وثائق / Open in Wathaeq**, **إرسال للتوقيع / Send for signature**. Seal live edits first and display the exact selected version and destination. If reviewed_version is supplied require it equal v. A changed live head cannot silently replace v. Require history access for old versions, source read and export permission, destination Editor, same tenant/workspace and allowed audience. Reject tile links, Vault inputs, unauthorized downgrades and unresolved Sign reviews. Use a caller-restricted output location by default and confirm any wider destination audience.

`GET W/pdf-exports/{id}` returns owner-scoped progress, bilingual errors, page count and gated destination reference. `DELETE W/pdf-exports/{id}` cancels unpublished work. Require current source access, actor binding and destination rights for each action. Return 409 after publication. Retry a transient failure under the same job and op_id, reject changed options with the same key. New options or source require a new job.

- Queue job and outbox atomically. Lease and transition queued → rendering → validating. Reserve bounded capacity through the Drive quota protocol against the source item and job ID before staging. On timeout, cancellation or revocation release reservations and orphaned staging. Recheck rights and input fingerprint under lock before publication. Create immutable output item/version, charge actual new bytes, mark published and enqueue handoff in one transaction. Reuse the output on retries. A failed handoff leaves the accessible PDF intact with a retry action.
- **Drive** returns the new PDF item and version. **Wathaeq** opens that exact version via an authenticated SDK document reference. A later edit creates another version. **Sign** requires authorized envelope creation independent of Signer. Recheck access at handoff, call regional `POST /v1/sign/envelopes` with a stable job key, workspace-scoped output version, digest, page count, source provenance and review receipt. Sign independently verifies the hash, pins bytes and returns a Draft ID. Persist it before marking done. Recover ambiguous timeouts by the same idempotency key. Sending, consent, recipients, assurance and incremental signing remain explicit Epic 8 actions. Never send automatically.
- Hold output references during transfer and signing retention. On purge remove expired job metadata and output-only job references after preserving required provenance in the destination manifest and audit. Source deletion never deletes an independent PDF. For protected signed evidence follow Sign retention even after source deletion.

### Visual diff algorithm at the integration boundary

Keep the ordered immutable version pair and both stable locators. Align Nosos blocks by identity, then apply bounded Myers edits over original logical graphemes and compare formatting separately. Align Jadawel sheets and axes by stable IDs, merge sparse cell keys and compare formulas, typed values and styles independently. One ordered hunk stream drives inline and side-by-side views. Recheck read access on both versions. Never substitute the live head or a normalized search string for a review input. Export the reviewed target ID only. Exclude the visual redline overlay from the output PDF unless a separate marked copy is explicitly requested.

## TDD & Security/Isolation Test Plan

1. Establish approved per-engine page and tile goldens for an Arabic contract with mixed digits, RTL budget sheet, transparent slide and connector-heavy diagram. Verify searchable logical text, media boxes, page count, font subsets and deterministic SHA-256 across repeat runs on the pinned worker.
2. Fail closed on malformed images, unsupported fonts, missing glyphs, external content, truncation, memory limits and cancellation. Test already signed PDF input stays byte-identical and never enters compact rendering.
3. Race head changes, ACL removal and quota contention against staging and handoff. Compare reviewed version, published bytes, Wathaeq-opened version and Sign draft digest. Inject hash mismatch and a lost Sign acknowledgement. Require zero sends, one draft at most and no duplicate PDF or charge.

Start with failing fixtures in GitHub Actions. Implement the smallest passing slice, then refactor against the same fixtures. Run the following Epic 6 regression suite on the integrated branch for each story. Use test doubles for pending dependencies and repeat against real adapters before release.

- Under the runtime role, reuse UUIDs across two tenants and sibling workspaces. Reject mixed FKs, unscoped reads, wrong region and stale pooled connection state. Revoke a warm permission between enqueue and delivery. No subsequent bytes, events or metadata may escape.
- Race A→B against B→A with a barrier. Assert one conflict and closure equals an independent parent walk. Race two 60-byte quota reservations against 100 free bytes. Only one succeeds. Replay and expiry leave exact counters.
- Assert `إِدَارَة ١۲` and `اداره 12` normalize identically. Keep original UTF-8 highlight boundaries. Never apply this fold to content equality or identity checks.
- Verify Arabic RTL and English LTR, mixed bidi, both digit sets, keyboard and screen reader equivalents on web, cloud desktop and mobile. Block non-KSA storage, mail, telemetry and backup targets for `me-ksa`.

CI only, no local Rust builds. Cover Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android, Clippy, cargo-deny, fuzzing, CodeQL and regional PostgreSQL integration tests.

### Platform release gates

Apply the eight frozen platform checks to every dependent build.

1. Saudi regulated Sign requires domestic DGA-licensed custody, Nafath and document-bound consent. Label standard electronic acceptance separately.
2. Activate Shara2e7 and Rosoom files individually. A second positional CLI path can overwrite a file.
3. Keep signing keys external. Exclude the `cms 0.2.3` private-key builder path pulling `rsa <0.10`.
4. Use CranL regional MVP deployments or approved OCI/GCP/Azure enterprise regions. Exclude Fly.io GCC and unverified AWS Bahrain/UAE.
5. Target-gate the `tracing-appender` dependency itself off `wasm32` in Wathaeq and Jadawel.
6. Converge `nosos-text@c478dc8` and `rosoom-render@85cd614`. Load versioned shared font packs on demand.
7. Use RFC 8252 verified mobile links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` and fallback `dev.hamzalabs.maktab:/auth/callback`. Never put credentials in `maktab://`.
8. Require bounded PDF region tiles, streaming scan assembly and revision-aware cryptographic verification for Wathaeq. Never infer verification from a summary flag.

## Tracing & File Logging

Instrument `export.freeze`, `pdf.compose`, `export.publish`, `sign.draft`. Allow only engine revision, page count, destination kind, budget outcome in addition to the shared fields.

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

## Acceptance Criteria

- [ ] Each of four source engines exports a verified bilingual PDF through one Wathaeq composition path.
- [ ] The three destinations receive the exact frozen output. Sign creates only a hash-bound draft.
- [ ] Failed or revoked jobs publish no unauthorized artifact. Retries preserve quota, provenance and idempotency.
- [ ] Bilingual client fixtures, isolation, redaction and platform gates pass in CI.

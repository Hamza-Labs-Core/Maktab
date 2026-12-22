# S06-03 — Arabic and English search and the Templates Gallery

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** Already built, and kept as it is. It searches shared documents. Local files are searched on the device by each app.

## Metadata

| Field | Plan |
|---|---|
| Epic | 6 · Maktab Drive and collaboration |
| Status | Proposed implementation plan · P0 |
| Dependencies | S06-01–02, sandboxed extraction and versioned native format adapters. |
| Scope | Regional API and workers, SDK, Leptos, cloud Slint, SwiftUI and Compose |
| Design | [Epic 6](../../system-design/06-drive-sharing-search-design.md) · frozen specs 00–02 |

## User Story

**EN** — As a bilingual author, I want to find permitted files despite spelling and digit variants and start a document from a localized template.

**AR** — بصفتي كاتبًا بالعربية والإنجليزية، أريد العثور على الملفات المتاحة لي رغم اختلاف الإملاء والأرقام وإنشاء مستند من قالب بلغتي.

## Affected Crates/Files

Proposed paths in Maktab, with crate paths relative to `crates/`.

- `maktab-server/migrations/06_03_arabic.sql` and `maktab-server/src/drive/{search,indexer,templates}.rs`
- `maktab-protocol/src/search.rs` and `maktab-sdk/src/search.rs`, `maktab-web/src/gallery.rs`, `maktab-collab/src/extract.rs`
- `maktab-web/src/drive/`, `maktab-slint/ui/drive/`, `maktab-mobile-core/src/drive.rs`, `apps/{ios,android}/Drive/` and Arabic/English resources
- `maktab-server/tests/epic06_03.rs` and `maktab-sdk/tests/epic06_03.rs`

## Concrete Technical Design

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `app.tenant_id`, `app.workspace_id` and `app.region` via parameterized `set_config(...,true)` from trusted session routing. Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles with minimum grants and locked search path. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

### PostgreSQL migration 06_03

```sql
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE TABLE search_chunks (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 version_id uuid NOT NULL, part integer NOT NULL CHECK (part>=0),
 field text NOT NULL CHECK (field IN ('title','body')),
 locator jsonb NOT NULL, original_text text NOT NULL, folded text NOT NULL,
 normalizer_rev integer NOT NULL, source_revision bigint NOT NULL,
 ar tsvector GENERATED ALWAYS AS (to_tsvector('pg_catalog.arabic'::regconfig,folded)) STORED,
 en tsvector GENERATED ALWAYS AS (to_tsvector('pg_catalog.english'::regconfig,folded)) STORED,
 PRIMARY KEY (tenant_id,workspace_id,item_id,version_id,part),
 FOREIGN KEY (tenant_id,workspace_id,item_id,version_id) REFERENCES versions
);
CREATE INDEX search_ar ON search_chunks USING gin(ar);
CREATE INDEX search_en ON search_chunks USING gin(en);
CREATE INDEX search_trgm ON search_chunks USING gin(folded gin_trgm_ops);
CREATE TABLE templates (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, template_id uuid NOT NULL,
 edition integer NOT NULL CHECK (edition>0), item_id uuid NOT NULL, version_id uuid NOT NULL,
 category text NOT NULL, title_ar text NOT NULL, title_en text NOT NULL,
 description_ar text NOT NULL, description_en text NOT NULL, published_at timestamptz NOT NULL,
 retired_at timestamptz, publisher_id uuid NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,template_id,edition),
 FOREIGN KEY (tenant_id,workspace_id,item_id,version_id) REFERENCES versions
);
SELECT drive_rls('search_chunks'), drive_rls('templates');
```

### Extraction and normalization

```rust
trait SearchAdapter {
    fn chunks(&self, source: &FrozenVersion, limits: Limits) -> Result<Vec<Chunk>, IndexError>;
    fn fold(&self, text: &str) -> (String, Vec<(usize, usize)>);
}
trait Gallery {
    fn instantiate(&self, tx: &mut ScopedTx, request: CloneEdition) -> Result<ItemId, DriveError>;
}
```

Use `Wathaeq@8c2936d/wathaeq-core/src/search.rs:30,98` via `wathaeq_core::normalize_for_search` on both index and request. It groups combining marks, applies NFC and Unicode case fold, removes tatweel and tashkeel, maps `أ إ آ ٱ → ا`, `ى ئ → ي`, `ة → ه`, `ؤ → و` and both `٠١٢٣٤٥٦٧٨٩` and `۰۱۲۳۴۵۶۷۸۹` to ASCII. Preserve original spelling. Each output **byte** maps to an original half-open range. For literal match [s,e) highlight [map[s].0,map[e−1].1) in the original. For stem-only hits show the escaped passage with no fabricated exact span.

Queue a revision-keyed index event on committed head, rename or restore. Extract visible text in logical order from paragraphs, displayed cell values, slides, diagram labels or PDF text in a network-free sandbox. Exclude hidden or policy-redacted material, comments and secrets. Never execute formulas or OCR via an external service. Partition at block boundaries into ≤8 KiB UTF-8 chunks with stable app locators, reserve part zero for file title. Check truncation and report partial indexing. At publish lock and compare live head, revision and eligibility, replace prior rows atomically, discard stale attempts. Remove on purge and suppress on Trash immediately. Reindex all changed revisions after normalizer upgrades. Test that the regional database provides the Arabic Snowball configuration and `pg_trgm` before rollout.

### ACL-first query and REST endpoints

`POST W/search {q,app?,folder?,cursor?,limit?}` requires a principal with Drive search rights. Reject blank after folding and inputs above 256 scalars. Bound pages to 50 items. Under a single snapshot compute eligible file IDs using the S06-02 resolver, including group, restriction and Trash checks. Require searchable native read, exclude link-only sessions. Never accept the allowed set from the client. For large scopes stream IDs through a transaction-local keyed relation. The array below represents those IDs for a bounded batch. Materialize only authorized current rows **before** matching, scoring, counting, faceting or generating suggestions. Bind `$1..$5` to tenant, workspace, allowed IDs, folded query and active normalizer revision.

```sql
WITH permitted AS MATERIALIZED (
 SELECT c.* FROM search_chunks c JOIN drive_items i
 USING (tenant_id,workspace_id,item_id)
 WHERE c.tenant_id=$1 AND c.workspace_id=$2 AND c.item_id=ANY($3::uuid[])
 AND c.version_id=i.head_id AND c.source_revision=i.revision
 AND c.normalizer_rev=$5 AND NOT i.vault AND i.trashed_at IS NULL
), q AS (
 SELECT plainto_tsquery('pg_catalog.arabic',$4) a,
        plainto_tsquery('pg_catalog.english',$4) e
), hits AS (
 SELECT item_id,version_id,part,
 (CASE WHEN field='title' THEN 2 ELSE 1 END) *
 (ts_rank_cd(ar,q.a)+ts_rank_cd(en,q.e)+word_similarity($4,folded)
  + CASE WHEN strpos(folded,$4)>0 THEN 1 ELSE 0 END) AS score
 FROM permitted CROSS JOIN q
 WHERE ar @@ q.a OR en @@ q.e OR strpos(folded,$4)>0
 OR (char_length($4)>=3 AND word_similarity($4,folded)>=0.6)
)
SELECT DISTINCT ON (item_id) item_id,version_id,part,score FROM hits
 ORDER BY item_id,score DESC,part;
```

Merge batch winners by score descending then item UUID ascending before pagination. Return `{item,version,locator,snippet,next_cursor}` with escaped bidi-isolated text. Bind cursor MAC to actor, filters, query MAC, epoch, index revision and last key. Reject stale epochs and reauthorize winners before release. Do not expose excluded counts or global autocomplete. The materialization barrier can prevent base GIN use. Measure plans with sparse and broad grants. For broad searches build local indexed authorized subsets or reuse strictly epoch-bound authorized partitions. Never optimize by globally ranking a top K then filtering.

### معرض القوالب / Templates Gallery

`GET W/templates?locale=&category=&app=` and `GET W/templates/{id}/editions/{n}` return localized title, description, app, edition and gated preview for published readable sources. Seed curated bilingual examples into each workspace through the same review pipeline (contract, budget, pitch deck, flowchart). `POST I/templates` publishes a sanitized, pinned edition as Owner, `DELETE W/templates/{id}/editions/{n}` retires it. Restrict source history access to explicitly publishable editions. Never make a live user's document public.

`POST W/templates/{id}/editions/{n}/instantiate {folder,name}` → 201 new item and first version. Verify latest source rights, edition, destination Editor and quota at commit. Copy sanitized content to fresh document and CRDT identities. Drop source ACLs, discussions, external references, signatures and revision history. Inherit only destination rights. Retired or revoked templates stop preview and cloning. Existing copies remain independent. Offer RTL and LTR browsing, localized categories, keyboard activation and accessible previews.

### Visual diff algorithm at the integration boundary

Keep the ordered immutable version pair and both stable locators. Align Nosos blocks by identity, then apply bounded Myers edits over original logical graphemes and compare formatting separately. Align Jadawel sheets and axes by stable IDs, merge sparse cell keys and compare formulas, typed values and styles independently. One ordered hunk stream drives inline and side-by-side views. Recheck read access on both versions. Never substitute the live head or a normalized search string for a review input. Template comparisons use the pinned edition. Search offsets cannot stand in for native revision anchors.

## TDD & Security/Isolation Test Plan

1. Golden-test alef variants, final ya, taa marbuta, harakat, tatweel, Persian and Arabic-Indic digits, mixed Latin case, ß expansion and composed accents against Wathaeq. Exercise Arabic stemming, English plurals, typo and literal two-digit matches.
2. Insert a hidden perfect hit alongside a permitted weak match. Check plans and instrument scoring inputs. Hidden rows must never reach matching, counts, hints or snippets. Move under a restriction mid-page. A stale cursor or delayed indexing job cannot resurrect a result.
3. Seed Arabic and English templates. Retire or revoke during preview and clone, exhaust destination quota and replay a successful clone. Verify fresh identities, safe content and no inherited source discussions.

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

Instrument `index.publish`, `search.authorize`, `search.rank`, `template.clone`. Allow only index revision, elapsed bucket, returned count, clone outcome in addition to the shared fields.

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

## Acceptance Criteria

- [ ] Both scripts and digit families find the expected authorized files with correct original byte ranges.
- [ ] Ranking and pagination see authorized current rows only. Stale indexing loses to newer heads.
- [ ] Bilingual templates create independent quota-accounted documents under destination permissions.
- [ ] Bilingual client fixtures, isolation, redaction and platform gates pass in CI.

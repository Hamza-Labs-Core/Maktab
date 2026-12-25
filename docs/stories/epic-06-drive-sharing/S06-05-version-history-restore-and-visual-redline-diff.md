# S06-05 — Version history, restore and visual redline comparison

> **Changed 2026-12-25 — [live documents](../../spec/04-live-documents-history-and-agents.md).** A version is a position in the document's history, not four stored files, and restoring no longer starts a new epoch. See S09-02 and S09-03.

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** Version history covers a document while it is shared. Restoring also updates the owner's local file, which keeps its own copy of the version it replaces.

## Metadata

| Field | Plan |
|---|---|
| Epic | 6 · Maktab Drive and collaboration |
| Status | Proposed implementation plan · P0 |
| Dependencies | S06-01–02 and S06-04, CRDT snapshot barrier, preservation manifests and stable identities. |
| Scope | Regional API and workers, SDK, Leptos, cloud Slint, SwiftUI and Compose |
| Design | [Epic 6](../../system-design/06-drive-sharing-search-design.md) · frozen specs 00–02 |

## User Story

**EN** — As a contract reviewer, I want to compare any two saved versions and restore an earlier state without losing later edits.

**AR** — بصفتي مراجع عقود، أريد مقارنة أي إصدارين محفوظين واستعادة إصدار سابق دون فقدان التعديلات اللاحقة.

## Affected Crates/Files

Proposed paths in Maktab, with crate paths relative to `crates/`.

- `maktab-server/migrations/06_05_version.sql` and `maktab-server/src/drive/{history,restore,diff}.rs`
- `maktab-protocol/src/history.rs` and `maktab-collab/src/diff/{nosos,jadawel}.rs`, `maktab-sdk/src/history.rs`
- `maktab-web/src/drive/`, `maktab-slint/ui/drive/`, `maktab-mobile-core/src/drive.rs`, `apps/{ios,android}/Drive/` and Arabic/English resources
- `maktab-server/tests/epic06_05.rs` and `maktab-sdk/tests/epic06_05.rs`

## Concrete Technical Design

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `app.tenant_id`, `app.workspace_id` and `app.region` via parameterized `set_config(...,true)` from trusted session routing. Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles with minimum grants and locked search path. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

### PostgreSQL migration 06_05

```sql
CREATE TABLE version_labels (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 version_id uuid NOT NULL, label text NOT NULL CHECK (length(btrim(label)) BETWEEN 1 AND 120),
 actor_id uuid NOT NULL, created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,version_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,version_id) REFERENCES versions
);
CREATE TABLE comparisons (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 comparison_id uuid NOT NULL, actor_id uuid NOT NULL,
 base_id uuid NOT NULL, target_id uuid NOT NULL, acl_epoch bigint NOT NULL,
 algorithm_rev integer NOT NULL, state text NOT NULL
 CHECK (state IN ('queued','running','ready','failed','cancelled')),
 result_cipher bytea, expires_at timestamptz NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,item_id,comparison_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,base_id) REFERENCES versions,
 FOREIGN KEY (tenant_id,workspace_id,item_id,target_id) REFERENCES versions,
 CHECK ((state='ready')=(result_cipher IS NOT NULL))
);
CREATE INDEX history_page ON versions (tenant_id,workspace_id,item_id,seq DESC);
CREATE INDEX comparison_expiry ON comparisons (tenant_id,workspace_id,expires_at);
SELECT drive_rls('version_labels'), drive_rls('comparisons');
```

### Snapshot and restore protocol

S06-01 supplies append-only `versions` keyed by (tenant, workspace, item, version), a unique per-item sequence, parent_version, restored_from, frontier and four immutable blob references. The Drive head denotes the most recently sealed state. Live room operations can be ahead. Auto-seal dirty rooms every five minutes or 500 accepted operations (initial tuning), on close, before restore and at explicit review/export barriers. Ask the Epic 5 room owner to fence the epoch, drain acknowledged writes and record a contiguous durable cut. Pin original bytes, full checkpoint plus required tail, preservation manifest and native projection. Include schema, dependencies, stable IDs, font digests and protected-region hashes. Verify cold reconstruction through the frontier before publish. For unchanged native files require byte identity. Reject incomplete or lossy projections with an actionable warning.

```rust
trait VersionHistory {
    async fn seal(&self, cut: DurableCut, reason: Reason) -> Result<VersionId, HistoryError>;
    async fn restore(&self, cmd: Restore, expected: HeadFence) -> Result<NewHead, HistoryError>;
}
trait VisualDiff {
    fn compare(&self, base: &Projection, target: &Projection, limits: DiffLimits)
        -> Result<Vec<Hunk>, DiffError>;
}
enum HunkKind { Insert, Delete, Replace, Move, Format, Formula, Value, Structure, Unavailable }
```

1. Require Editor with restore permission, current protection checks on all affected regions and read access to the source version. Reject signed immutable artifacts, legal policy blocks and stale head, epoch or frontier. Stage and verify the selected state separately. Never import arbitrary historical WAL into the live room.
2. Acquire a short room fence and seal all unversioned edits, abort on concurrent changes since the preview. Under workspace and item locks verify the fence and authorization again. Append seq+1 with a new UUID, parent set to the preserved current head and restored_from set to the chosen version. Reuse immutable blobs or reserve quota for refreshed state. Keep ACLs, holds, active locks and discussions current. Never move head backward or rewrite earlier rows.
3. Atomically publish the new head, checkpoint, fresh document epoch, revision, audit and outbox. On failure leave the old room usable. On success RESET sessions and re-resolve anchors, invalidate search and previews. Archive unsent previous-epoch edits in an authorized recovery branch. Allow reviewed reapplication as fresh operations. Do not automatically merge stale edits. Retain named, held and signing-pinned states and all reachable history until policy-approved purge. Compaction cannot sever a version's reconstruction inputs.

### REST endpoints

- `GET I/versions?before_seq=&limit=` → descending metadata, actor, label, timestamp, reason and both lineage pointers. `GET I/versions/{v}` → gated immutable preview. Require current Editor or Owner by default, or explicit organization history permission plus Viewer. No share sessions. Check each version against current redaction policy.
- `POST I/versions {label,expected_frontier}` → 201 named checkpoint. `POST I/versions/{v}/restore {expected_epoch,expected_frontier}` with `If-Match` head revision → 201 `{head,parent,restored_from,doc_epoch}`. Stale state → 409 and refreshed preview. Never restore a version from another item.
- `POST I/comparisons {base,target}` → 202 comparison ID for any ordered pair, including nonadjacent and identical versions. `GET I/comparisons/{id}?mode=inline|side_by_side&cursor=` → status, localized summary and bounded pages of shared hunks with both locators. `DELETE I/comparisons/{id}` cancels and evicts. Bind results and cursors to actor, workspace, item, ordered IDs, policy, algorithm and epoch. Recheck on dispatch, publish and each page. Expire encrypted results after 15 minutes. Authorize fresh before opening either original or handing the reviewed target to export.

### Visual diff algorithm and interaction

Reconstruct two read-only projections with pinned schemas, rendering packs and permission masks in an isolated worker. Hash canonical typed subtrees to skip equality, retaining distinctions such as whitespace, direction, diacritics, digit forms, decimal scale, formulas and formatting. Never compare folded search strings. Use stable IDs, deterministic tie breaks by source order then ID, and classify ambiguous ancestry as replacement. Produce ordered hunks `{id,kind,left_locator?,right_locator?,before?,after?,author_if_known?,warning?}`. Generate hunk IDs from the ordered version pair, algorithm revision, kind and stable coordinates. Reverse comparison swaps insertions and deletions. Comparing a version to itself yields an empty list.

**Nosos** — Start from `Nosos@c478dc8/nosos-core/src/lib.rs:78–131` (runs, paragraph/table/break blocks, sections) plus the CRDT identity and suggestion sidecar. Match block IDs, use a longest increasing subsequence over surviving old positions to isolate moves. For imports without shared IDs, anchor unique equal block hashes in order and apply bounded Myers diff between anchors. For changed paragraphs, tokenize logical Unicode words, punctuation and whitespace, then run Myers over extended grapheme clusters inside replacement spans. Diff run and paragraph properties independently over aligned spans. Recurse through table cells and include headers, footnotes and tracked suggestions. Never split a combining sequence or reverse logical Arabic text. Render red deletion strikes, labeled green insertions, move arrows and format cards with textual equivalents. A comparison cannot accept or reject live suggestions.

**Jadawel** — `Jadawel@12c0e94/crates/jadawel-core/src/model.rs:738` stores sparse positional cells. Translate via each snapshot's SheetId/RowId/ColId maps first. Align sheets and axes by ID, classify insertion, deletion, rename, reorder and merge extent changes. Merge-join the sorted union of populated cell identities. Compare typed literal, bound formula AST with absolute/relative flags, original expression, cached value or error, style, protection and conflict candidates independently. Distinguish a changed formula with equal result from an unchanged binding whose address shifted. Do not execute external or volatile formulas. Group adjacent same-kind changes by row and contiguous column runs, never bridge gaps or sheet boundaries. Show both A1 addresses and virtualize sparse grids. Treat unknown computed values as unavailable. Missing axis identity warrants an explicit positional-comparison warning.

**Other engines** — Pair slides, diagram pages and PDF slots by stable ID. Compare scene/object properties and bounded same-scale rendered tiles, highlight changed bounds, show added/deleted pages and offer an inline overlay or paired views. Flag unavailable semantics and renderer drift. A pixel comparison cannot establish signature validity.

Default budgets per worker start at 256 MiB, 10 seconds CPU and 10,000 emitted hunks. Sort alignment costs O(n log n), sparse merge O(populated cells) after ordering. Cap Myers O((N+M)D) by edit distance and memory. On budget exhaustion emit a labeled whole-block or range replacement with counts and drill-down, or explicit incomplete status. Never claim equality after truncation. Refuse Sign review confirmation on incomplete evidence.

**جنبًا إلى جنب / Side by side** synchronizes panes by hunk ID with independent scroll override. Keep baseline and target labels explicit in RTL. **ضمن النص / Inline** presents both changes in context. Support change filters, previous/next keyboard navigation, screen reader descriptions, zoom and single-pane mobile switching. Preserve the selected hunk across modes. Show a restore confirmation naming the source and the preserved current head. Send the selected immutable target ID to PDF export.

## TDD & Security/Isolation Test Plan

1. Save auto, named and concurrent edits, restore A over C after B. Assert D.parent=C, D.restored_from=A, exact cold reconstruction of A through D and stable prior blob digests. Crash before commit and after commit before RESET. Retry once. Replay an old client journal only to a recovery branch.
2. Golden-test identical, reversed and nonadjacent pairs, Arabic diacritic-only edits, a mixed RTL contract with tracked formatting, repeated paragraphs, tables and moved blocks. Verify logical spans, synchronized panes and screen reader labels.
3. Compare sparse 500k-cell sheets with inserted axes, moved formulas, equal results from different formulas, changed results from equal formulas, hidden or protected ranges and conflicts. Bound memory and require explicit incomplete output on budget exhaustion.
4. Revoke between comparison pages, forge a target from another item, attempt signed-file restore and deny restoration across protected cells. Ensure authorization failure yields no cached hunk.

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

Instrument `snapshot.seal`, `version.restore`, `diff.compute`, `diff.page`. Allow only edit distance bucket, hunk count, fallback kind, document epoch in addition to the shared fields.

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

## Acceptance Criteria

- [ ] A restore appends a fresh head. Every earlier state and any unsent recovery edits remain recoverable under current policy.
- [ ] Any two authorized versions support side-by-side and inline review. Nosos and Jadawel expose attributable semantic changes with stable locators.
- [ ] Both viewing modes agree on hunk order. Truncation, unavailable data and lost access are never shown as no changes.
- [ ] Bilingual client fixtures, isolation, redaction and platform gates pass in CI.

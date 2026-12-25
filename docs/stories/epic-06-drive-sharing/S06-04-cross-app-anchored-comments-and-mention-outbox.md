# S06-04 — Anchored discussions and mention delivery

> **Changed 2026-12-25 — [live documents](../../spec/04-live-documents-history-and-agents.md).** Each comment action is an entry in the document's one history. The tables are filled from it. See S09-06.

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** Comments and mentions work on shared documents. There is no Drive screen to add them to.

## Metadata

| Field | Plan |
|---|---|
| Epic | 6 · Maktab Drive and collaboration |
| Status | Proposed implementation plan · P0 |
| Dependencies | S06-01–02, collaboration snapshot and deletion events, regional mail and authenticated WebSocket delivery. |
| Scope | Regional API and workers, SDK, Leptos, cloud Slint, SwiftUI and Compose |
| Design | [Epic 6](../../system-design/06-drive-sharing-search-design.md) · frozen specs 00–02 |

## User Story

**EN** — As a reviewer, I want comments to follow their targets and mentions to notify teammates without sharing the document.

**AR** — بصفتي مراجعًا، أريد أن تتبع التعليقات مواضعها وأن تصل إشعارات الإشارة إلى زملائي دون منحهم صلاحية الاطلاع على المستند.

## Affected Crates/Files

Proposed paths in Maktab, with crate paths relative to `crates/`.

- `maktab-server/migrations/06_04_cross.sql` and `maktab-server/src/drive/{comments,mentions,digests}.rs`
- `maktab-protocol/src/comments.rs` and `maktab-collab/src/anchors.rs`, `maktab-sdk/src/comments.rs`
- `maktab-web/src/drive/`, `maktab-slint/ui/drive/`, `maktab-mobile-core/src/drive.rs`, `apps/{ios,android}/Drive/` and Arabic/English resources
- `maktab-server/tests/epic06_04.rs` and `maktab-sdk/tests/epic06_04.rs`

## Concrete Technical Design

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `app.tenant_id`, `app.workspace_id` and `app.region` via parameterized `set_config(...,true)` from trusted session routing. Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles with minimum grants and locked search path. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

### PostgreSQL migration 06_04

```sql
CREATE TABLE comment_threads (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 thread_id uuid NOT NULL, author_id uuid NOT NULL, base_version uuid NOT NULL,
 anchor jsonb NOT NULL CHECK (jsonb_typeof(anchor)='object'),
 anchor_state text NOT NULL CHECK (anchor_state IN ('attached','orphaned')),
 resolved_at timestamptz, resolved_by uuid, revision bigint NOT NULL DEFAULT 1,
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,thread_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,base_version) REFERENCES versions,
 CHECK ((resolved_at IS NULL)=(resolved_by IS NULL))
);
CREATE TABLE comments (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 thread_id uuid NOT NULL, comment_id uuid NOT NULL, author_id uuid NOT NULL,
 op_id uuid NOT NULL, body_cipher bytea NOT NULL, created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,thread_id,comment_id),
 UNIQUE (tenant_id,workspace_id,op_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,thread_id) REFERENCES comment_threads
);
CREATE TABLE mentions (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 thread_id uuid NOT NULL, comment_id uuid NOT NULL, recipient_id uuid NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,item_id,thread_id,comment_id,recipient_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id,thread_id,comment_id) REFERENCES comments
);
CREATE TABLE document_mutes (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 actor_id uuid NOT NULL, muted_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (tenant_id,workspace_id,item_id,actor_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items
);
CREATE TABLE digest_members (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, event_id uuid NOT NULL,
 item_id uuid NOT NULL, thread_id uuid NOT NULL, comment_id uuid NOT NULL,
 recipient_id uuid NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,event_id,item_id,thread_id,comment_id,recipient_id),
 FOREIGN KEY (tenant_id,workspace_id,event_id) REFERENCES outbox,
 FOREIGN KEY (tenant_id,workspace_id,item_id,thread_id,comment_id,recipient_id) REFERENCES mentions
);
SELECT drive_rls('comment_threads'), drive_rls('comments'), drive_rls('mentions'),
 drive_rls('document_mutes'), drive_rls('digest_members');
```

### Anchor contract

```rust
enum Anchor {
    Text { block: BlockId, start: StickyIndex, end: StickyIndex, suggestion: Option<SuggestionId> },
    Cells { sheet: SheetId, from: (RowId, ColId), to: (RowId, ColId) },
    Slide { slide: SlideId, shape: ShapeId },
    Diagram { page: PageId, target: NodeOrEdgeId },
    Pdf { slot: PageSlotId, bbox: [f32; 4] },
}
trait AnchorAdapter {
    fn resolve(&self, anchor: &Anchor, at: &Frontier) -> Result<AnchorState, AnchorError>;
    fn reattach(&self, old: &Thread, replacement: Anchor, at: &Frontier)
        -> Result<Anchor, AnchorError>;
}
trait MentionDelivery {
    async fn flush(&self, claim: LeaseId) -> Result<DeliveryOutcome, DeliveryError>;
}
```

Persist tagged schema version, base frontier and affinity with the anchor. The collaboration adapter owns durable IDs, including Yrs equivalents for Loro sticky positions. Do not persist transient viewport coordinates. Validate tagged data against the item's engine and snapshot before accepting a thread.

| Engine | Binding and deletion rule |
|---|---|
| Nosos | StickyIndex endpoints around the original character identities, excluding insertions at the outside edges. Resolve a proposal by suggestion ID. Losing the block, suggestion or all target characters orphans the thread even when sticky positions collapse to a neighbor. |
| Jadawel | Resolve sheet and both stable row/column endpoints before rendering the current range. An inserted axis shifts presentation. A missing endpoint or sheet orphans. Personal sort and filter views never rewrite anchors. |
| Shara2e7 | Bind SlideId and ShapeId. Translate transforms on that shape. A duplicate receives a new ID. |
| Rosoom | Use PageId and typed NodeId or EdgeId. Moving a node or rerouting its edge preserves the thread. Deletion or replacement orphans it. |
| Wathaeq | Use PageSlotId and finite unrotated crop-box fractions [x0,y0,x1,y1] with 0≤min<max≤1. Reproject through rotation, zoom and crop transforms. A lost page or unmappable crop orphans. |

On each durable delete, compaction, reconnect or restore, resolve against the correct document epoch before display. Persist `orphaned` by revision compare-and-swap and notify active viewers. Never snap to nearest text, address or object. A stale adapter returns pending refresh, never a guessed location. Keep the original anchor and thread visible in an orphan tray until explicit reattach with live target validation. Resolution and attachment are independent. A resolved thread can be orphaned.

### REST endpoints and rights

- `GET I/threads?state=&after=` returns authorized threads, attachment state, revision and paginated chronological replies (time then ID). Viewer with comment visibility required. No link-only tile access.
- `POST I/threads {version,frontier,anchor,body,mentions}` → 201 thread with first comment. `POST I/threads/{thread}/comments {body,mentions}` → 201 reply. Require Commenter, validate visible target and structured mention spans at UTF-8 boundaries. Bound plain text to 8 KiB and 20 distinct recipients, escape markup, isolate mixed-direction names. Resolve submitted IDs against the permitted directory. Offline writes include epoch and op_id, deny revoked retries and return a reattach conflict for deleted targets.
- `POST I/threads/{thread}/resolve`, `/reopen` and `/reattach` under the same thread path require current revision and thread author with Commenter or Editor+. Reattach includes new anchor and frontier. `PUT I/mute` and `DELETE I/mute` update only the caller's preference. Muting suppresses personal notifications while keeping shared discussion state synchronized.

### @mentions and transactional delivery

A mention never writes ACLs or sends an invite. Reject ineligible recipients with a generic localized validation error before posting. Let an Owner initiate a separate explicit invite. Commit comment, deduplicated mention rows, immediate `thread.changed` and personal `mention.created` events and digest membership together. Skip self and muted notification targets. Room broadcasts carry opaque IDs and revision only. Recheck recipient read, mute, session generation and live thread at delivery. Fetch content through the authorized API.

Coalesce email by tenant, workspace, recipient and five-minute UTC window (`floor(epoch_seconds/300)`). Use HMAC of this tuple as `outbox.dedupe` for topic `mention.digest`. Compute window under the workspace lock using the database clock. Insert on conflict reuse the same row, link members, set due_at to the exclusive end. If a dispatcher already sealed a window, enqueue the next window. Claim under the same serialization order, freeze members and commit the lease before network I/O.

```sql
WITH pick AS (
 SELECT tenant_id,workspace_id,event_id FROM outbox
 WHERE tenant_id=$1 AND workspace_id=$2 AND topic='mention.digest'
 AND due_at<=now() AND (lease_until IS NULL OR lease_until<=now())
 AND done_at IS NULL AND dead_at IS NULL
 ORDER BY due_at,event_id LIMIT 1 FOR UPDATE SKIP LOCKED
)
UPDATE outbox o SET lease_id=$3, lease_until=now()+interval '60 seconds',
 attempts=attempts+1 FROM pick p
 WHERE (o.tenant_id,o.workspace_id,o.event_id)=(p.tenant_id,p.workspace_id,p.event_id)
 RETURNING o.event_id,o.attempts;
```

Before each handoff reauthorize each member, remove muted, revoked and deleted items. Finish empty batches without email. Send one localized metadata-only message with regional authenticated links, no names, excerpts, attachments or bearer links. Submit a stable provider idempotency key per event. Mark done only with matching lease_id. Retry transient errors with exponential backoff and jitter, dead-letter after eight attempts. Reconcile uncertain sends via provider receipt before retry. Delivery is at least once with idempotent consumption. Purge digest members before mentions and cancel empty pending messages.

### Visual diff algorithm at the integration boundary

Keep the ordered immutable version pair and both stable locators. Align Nosos blocks by identity, then apply bounded Myers edits over original logical graphemes and compare formatting separately. Align Jadawel sheets and axes by stable IDs, merge sparse cell keys and compare formulas, typed values and styles independently. One ordered hunk stream drives inline and side-by-side views. Recheck read access on both versions. Never substitute the live head or a normalized search string for a review input. Thread overlays use each side’s original locator. A missing target stays orphaned and comparison never mutates a thread.

## TDD & Security/Isolation Test Plan

1. Write per-engine goldens for insertion, move, rotation, deletion, duplicate and replacement. Replay concurrent edits and compaction in different orders. Require identical final target or orphan. Fuzz wrong engine tags, NaN and inverted rectangles.
2. Race reattach and resolve with stale revision. Verify only one mutation wins. Reconnect an offline reply twice. Reject a revoked commenter and prevent markup injection, directory enumeration and implicit membership.
3. Freeze time at 12:04:59 and 12:05:00 UTC. Assert two digest windows, immediate authorized events and no duplicate recipient. Kill a worker after mail acceptance, reclaim its lease and reconcile. Mute or revoke one document between claim and send and inspect remaining links.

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

Instrument `anchor.resolve`, `comment.post`, `digest.flush`. Allow only anchor kind, resolution state, batch size, attempt in addition to the shared fields.

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

## Acceptance Criteria

- [ ] All five engines retain anchors through movement and surface lost targets for manual reattachment.
- [ ] Thread resolve, reopen, mute and offline replay are revision-safe and permission checked.
- [ ] Mentions never change access. Immediate events and five-minute regional digests respect mute and revocation at dispatch.
- [ ] Bilingual client fixtures, isolation, redaction and platform gates pass in CI.

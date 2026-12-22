# S06-01 — Drive schema, tenant isolation and blob storage

> **Changed 2026-12-22 — [sharing only](../../spec/03-sharing-only.md).** Already built, and kept as it is. The tables now hold shared documents only. Folders have no screen, and the 10-document limit is added in S06-07.

## Metadata

| Field | Plan |
|---|---|
| Epic | 6 · Maktab Drive and collaboration |
| Status | Proposed implementation plan · P0 |
| Dependencies | Regional database, identity, KMS and storage adapters. Coordinate the shared organization and workspace migration with the platform team. |
| Scope | Regional API and workers, SDK, Leptos, cloud Slint, SwiftUI and Compose |
| Design | [Epic 6](../../system-design/06-drive-sharing-search-design.md) · frozen specs 00–02 |

## User Story

**EN** — As a workspace owner, I want to organize files and recover deleted folders for 30 days without exposing data or exceeding quota.

**AR** — بصفتي مالك مساحة عمل، أريد تنظيم الملفات واستعادة المجلدات المحذوفة خلال ٣٠ يومًا دون كشف البيانات أو تجاوز حد التخزين.

## Affected Crates/Files

Proposed paths in Maktab, with crate paths relative to `crates/`.

- `maktab-server/migrations/0601_drive.sql` and `maktab-server/src/drive/{tree,quota,blobs,trash}.rs`
- `maktab-protocol/src/drive.rs` and `maktab-crypto/src/blob.rs`, `maktab-sdk/src/drive.rs`
- `maktab-web/src/drive/`, `maktab-slint/ui/drive/`, `maktab-mobile-core/src/drive.rs`, `apps/{ios,android}/Drive/` and Arabic/English resources
- `maktab-server/tests/epic06_01.rs` and `maktab-sdk/tests/epic06_01.rs`

## Concrete Technical Design

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `maktab.tenant_id`, `maktab.workspace_id` and `maktab.region` via parameterized `set_config(...,true)` from trusted session routing (unified `maktab.*` GUC namespace across all epics). Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles (`maktab_drive_app`, `maktab_drive_purge`, `maktab_drive_admin`) with column-scoped minimum grants and per-database locked search path; runtime login roles are `NOINHERIT`, non-owners and members of only their single service role. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes and is dropped at the end of the migration. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

### PostgreSQL migration 06_01

```sql
CREATE TABLE organizations (
 tenant_id uuid PRIMARY KEY, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE workspaces (
 tenant_id uuid NOT NULL REFERENCES organizations, workspace_id uuid NOT NULL,
 home_region text NOT NULL CHECK (home_region IN ('me-ksa','eu','us','ae')),
 acl_epoch bigint NOT NULL DEFAULT 1 CHECK (acl_epoch > 0),
 quota_bytes bigint NOT NULL CHECK (quota_bytes >= 0),
 used_bytes bigint NOT NULL DEFAULT 0 CHECK (used_bytes >= 0),
 reserved_bytes bigint NOT NULL DEFAULT 0 CHECK (reserved_bytes >= 0),
 PRIMARY KEY (tenant_id,workspace_id),
 CHECK (used_bytes <= quota_bytes - reserved_bytes)
);
CREATE FUNCTION freeze_home() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.tenant_id,NEW.workspace_id,NEW.home_region) IS DISTINCT FROM
    (OLD.tenant_id,OLD.workspace_id,OLD.home_region) THEN
   RAISE EXCEPTION 'immutable workspace binding';
 END IF;
 RETURN NEW;
END; $$;
CREATE TRIGGER fixed_home BEFORE UPDATE ON workspaces
 FOR EACH ROW EXECUTE FUNCTION freeze_home();

CREATE TABLE drive_items (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 parent_id uuid, kind text NOT NULL CHECK (kind IN
 ('folder','nosos','jadawel','shara2e7','rosoom','wathaeq','file')),
 name text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 255),
 owner_id uuid NOT NULL, boundary text NOT NULL DEFAULT 'inherit'
 CHECK (boundary IN ('inherit','restricted')),
 vault boolean NOT NULL DEFAULT false, head_id uuid, doc_epoch bigint NOT NULL DEFAULT 1,
 revision bigint NOT NULL DEFAULT 1, trashed_at timestamptz, purge_after timestamptz,
 legal_hold boolean NOT NULL DEFAULT false,
 PRIMARY KEY (tenant_id,workspace_id,item_id),
 FOREIGN KEY (tenant_id,workspace_id) REFERENCES workspaces,
 FOREIGN KEY (tenant_id,workspace_id,parent_id) REFERENCES drive_items,
 CHECK (parent_id IS NULL OR parent_id <> item_id),
 CHECK (parent_id IS NOT NULL OR kind='folder'),
 CHECK (kind <> 'folder' OR head_id IS NULL),
 CHECK ((trashed_at IS NULL) = (purge_after IS NULL)),
 CHECK (purge_after IS NULL OR purge_after = trashed_at + interval '720 hours')
);
CREATE UNIQUE INDEX one_root ON drive_items (tenant_id,workspace_id) WHERE parent_id IS NULL;
CREATE INDEX children ON drive_items (tenant_id,workspace_id,parent_id,item_id);
CREATE INDEX purge_due ON drive_items (tenant_id,workspace_id,purge_after) WHERE purge_after IS NOT NULL;
CREATE TABLE item_ancestors (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, ancestor_id uuid NOT NULL,
 descendant_id uuid NOT NULL, depth integer NOT NULL CHECK (depth BETWEEN 0 AND 128),
 PRIMARY KEY (tenant_id,workspace_id,ancestor_id,descendant_id),
 UNIQUE (tenant_id,workspace_id,descendant_id,depth),
 FOREIGN KEY (tenant_id,workspace_id,ancestor_id) REFERENCES drive_items,
 FOREIGN KEY (tenant_id,workspace_id,descendant_id) REFERENCES drive_items,
 CHECK ((depth=0) = (ancestor_id=descendant_id))
);
CREATE TABLE blobs (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL,
 blob_id bytea NOT NULL CHECK (octet_length(blob_id)=32),
 object_id uuid NOT NULL, dek_id uuid NOT NULL, key_version integer NOT NULL,
 salt bytea NOT NULL CHECK (octet_length(salt)=32), purpose text NOT NULL,
 object_version bigint NOT NULL, storage_mac bytea NOT NULL CHECK (octet_length(storage_mac)=32),
 size_bytes bigint NOT NULL CHECK (size_bytes >= 0),
 state text NOT NULL CHECK (state IN ('ready','deleting')),
 PRIMARY KEY (tenant_id,workspace_id,blob_id),
 UNIQUE (tenant_id,workspace_id,object_id),
 UNIQUE (tenant_id,workspace_id,storage_mac), UNIQUE (tenant_id,workspace_id,dek_id,salt),
 FOREIGN KEY (tenant_id,workspace_id) REFERENCES workspaces
);
CREATE TABLE uploads (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, op_id uuid NOT NULL,
 actor_id uuid NOT NULL, item_id uuid NOT NULL, reserved bigint NOT NULL CHECK (reserved>=0),
 expires_at timestamptz NOT NULL, request_mac bytea NOT NULL,
 state text NOT NULL CHECK (state IN ('open','committed','expired')),
 PRIMARY KEY (tenant_id,workspace_id,op_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items
);
CREATE TABLE versions (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 version_id uuid NOT NULL, parent_version uuid, restored_from uuid,
 seq bigint NOT NULL CHECK (seq>0), author_id uuid NOT NULL, op_id uuid NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now(), frontier bytea NOT NULL,
 kind text NOT NULL CHECK (kind IN ('import','auto','named','restore','export','template')),
 original bytea NOT NULL, snapshot bytea NOT NULL, manifest bytea NOT NULL, projection bytea NOT NULL,
 PRIMARY KEY (tenant_id,workspace_id,item_id,version_id),
 UNIQUE (tenant_id,workspace_id,item_id,seq), UNIQUE (tenant_id,workspace_id,op_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items,
 FOREIGN KEY (tenant_id,workspace_id,item_id,parent_version) REFERENCES versions,
 FOREIGN KEY (tenant_id,workspace_id,item_id,restored_from) REFERENCES versions,
 FOREIGN KEY (tenant_id,workspace_id,original) REFERENCES blobs,
 FOREIGN KEY (tenant_id,workspace_id,snapshot) REFERENCES blobs,
 FOREIGN KEY (tenant_id,workspace_id,manifest) REFERENCES blobs,
 FOREIGN KEY (tenant_id,workspace_id,projection) REFERENCES blobs,
 CHECK ((kind='restore') = (restored_from IS NOT NULL))
);
ALTER TABLE drive_items ADD CONSTRAINT own_head
 FOREIGN KEY (tenant_id,workspace_id,item_id,head_id) REFERENCES versions
 DEFERRABLE INITIALLY DEFERRED;
CREATE TABLE outbox (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, event_id uuid NOT NULL,
 topic text NOT NULL, dedupe bytea NOT NULL, payload_cipher bytea NOT NULL,
 due_at timestamptz NOT NULL, attempts integer NOT NULL DEFAULT 0,
 lease_id uuid, lease_until timestamptz, done_at timestamptz, dead_at timestamptz,
 PRIMARY KEY (tenant_id,workspace_id,event_id),
 UNIQUE (tenant_id,workspace_id,topic,dedupe),
 FOREIGN KEY (tenant_id,workspace_id) REFERENCES workspaces
);
CREATE INDEX outbox_due ON outbox (tenant_id,workspace_id,due_at)
 WHERE done_at IS NULL AND dead_at IS NULL;
CREATE FUNCTION drive_scope(t uuid,w uuid) RETURNS boolean
 LANGUAGE sql STABLE AS $$
 SELECT t = nullif(pg_catalog.current_setting('maktab.tenant_id',true),'')::pg_catalog.uuid
    AND w = nullif(pg_catalog.current_setting('maktab.workspace_id',true),'')::pg_catalog.uuid
$$;
ALTER TABLE organizations ENABLE ROW LEVEL SECURITY;
ALTER TABLE organizations FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_only ON organizations
 USING (tenant_id=nullif(pg_catalog.current_setting('maktab.tenant_id',true),'')::pg_catalog.uuid)
 WITH CHECK (tenant_id=nullif(pg_catalog.current_setting('maktab.tenant_id',true),'')::pg_catalog.uuid);
ALTER TABLE workspaces ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspaces FORCE ROW LEVEL SECURITY;
CREATE POLICY home_only ON workspaces
 USING (drive_scope(tenant_id,workspace_id)
        AND home_region=pg_catalog.current_setting('maktab.region',true))
 WITH CHECK (drive_scope(tenant_id,workspace_id)
        AND home_region=pg_catalog.current_setting('maktab.region',true));

CREATE FUNCTION drive_rls(rel regclass) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY',rel);
 EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY',rel);
 EXECUTE format('CREATE POLICY drive_only ON %s USING
   (drive_scope(tenant_id,workspace_id) AND EXISTS
    (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id,w.workspace_id)))
   WITH CHECK (drive_scope(tenant_id,workspace_id) AND EXISTS
    (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id,w.workspace_id)))',rel);
END; $$;
REVOKE ALL ON FUNCTION drive_rls(regclass) FROM PUBLIC;
SELECT drive_rls('drive_items'), drive_rls('item_ancestors'), drive_rls('blobs'),
 drive_rls('uploads'), drive_rls('versions'), drive_rls('outbox');
```

### Tree, Trash and charging

Create a workspace, its undeletable restricted root and depth-zero row atomically. Only trusted tree commands can write parent or closure rows. Each new item gets itself plus all parent ancestors at depth + 1. Validate folder type, live path, root invariants and max depth 128. Use the workspace row `FOR UPDATE` to serialize all tree and quota writers under READ COMMITTED. For move require Owner on the moving root and Editor on the destination, forbid crossing workspace or Vault boundaries, show changed inherited access before confirmation. Reject self/descendant destinations via closure lookup. With `$1,$2,$3,$4` = tenant, workspace, moving root, destination, replace only exterior paths in the same transaction.

```sql
DELETE FROM item_ancestors e USING item_ancestors a, item_ancestors d
 WHERE a.tenant_id=$1 AND a.workspace_id=$2 AND a.descendant_id=$3 AND a.depth>0
 AND d.tenant_id=$1 AND d.workspace_id=$2 AND d.ancestor_id=$3
 AND (e.tenant_id,e.workspace_id,e.ancestor_id,e.descendant_id)
     =($1,$2,a.ancestor_id,d.descendant_id);
UPDATE drive_items SET parent_id=$4, revision=revision+1
 WHERE tenant_id=$1 AND workspace_id=$2 AND item_id=$3;
INSERT INTO item_ancestors
 SELECT $1,$2,a.ancestor_id,d.descendant_id,a.depth+1+d.depth
 FROM item_ancestors a CROSS JOIN item_ancestors d
 WHERE a.tenant_id=$1 AND a.workspace_id=$2 AND a.descendant_id=$4
 AND d.tenant_id=$1 AND d.workspace_id=$2 AND d.ancestor_id=$3;
UPDATE workspaces SET acl_epoch=acl_epoch+1 WHERE tenant_id=$1 AND workspace_id=$2;
```

Trash marks the selected root only. An item with **any** trashed ancestor including itself is hidden from normal paths, links, sync and search. Keep closure and charges. Increment epoch, revoke subtree links and pending invites permanently. Owners see tombstones through a separate Trash action with explicit ownership checks. Before 720 hours, clear the tombstone under lock if its parent is live and writable, otherwise require a permitted new folder and the same move checks. Preserve independently trashed descendants. At expiry a leased sweeper locks again, skips any held subtree, active snapshot pins or signing retention, and retries after holds clear. Preserve nested tombstones until their own deadlines. Delete dependent records child first, null heads, remove versions as a set, closure and items. Only the purge role may delete versions. Grant no version UPDATE. A restore racing purge has one winner. Keep minimal audit evidence under retention.

### Blob protocol

Issue `POST I/uploads {max_bytes}` → 201 `{op_id,expires_at}`, `PUT I/uploads/{op}/content` streams through regional ingress, `POST I/uploads/{op}/commit` with expected head → 201 version. Require Editor, enforce policy size limits and reject excess with 413. Reserve an upper bound including all four artifacts and generated bytes before staging. If an estimate grows, reserve the difference first or abort. One conditional update and upload insert in one transaction, no row means insufficient quota (409 `quota_exceeded`).

```sql
UPDATE workspaces SET reserved_bytes=reserved_bytes+$3
 WHERE tenant_id=$1 AND workspace_id=$2 AND $3>=0
 AND $3<=quota_bytes-used_bytes-reserved_bytes RETURNING reserved_bytes;
```

Maintain two workspace-private identifiers so deduplication survives randomized encryption.

- Compute `blob_id = HMAC-SHA-256(K_dedup[workspace,purpose], SHA-256(bytes))` over exact content bytes (client ciphertext for Vault). A stable key per workspace and representation prevents cross-purpose reuse. Never expose digest, dedup status or object existence. Rewrap keys on KEK rotation. Secret replacement needs an explicit reference migration.
- Use Epic 4's Standard envelope for managed bytes. Reserve a fresh 32-byte salt with the key broker before encryption. Derive a per-write key from the regional KMS-wrapped workspace DEK via HKDF-SHA256. Bind tenant, workspace, immutable random object ID, object version, purpose and schema into the authenticated MKS1 header. AES-256-GCM chunks ≤4 MiB use distinct index nonces and authenticated header plus index. For Vault retain the client envelope unchanged inside any storage encryption. Verify original context on every read, including restores reusing an immutable object.
- Address private physical storage as `storage_mac = HMAC-SHA-256(workspace_address_key, SHA-256(sealed_bytes))` under a workspace prefix with a key separate from dedup. Validate exact lengths, tags, durable upload and digest before committing the pointer. No storage I/O inside the quota lock.

On commit lock workspace, upload and item, verify actor, lease, head, rights and staged sizes. Insert unique ready blobs once, charge only newly stored content bytes (track encryption overhead separately), release the entire reservation, append version, advance head, mark committed and queue indexing in one transaction. Versions can share a blob of the same purpose. Reject deleting blobs until GC finishes. Reap expired reservations exactly once, reconcile orphan objects after a grace period against live leases and committed rows. On last reference removal check **all** four version FKs and retention pins under the same lock, mark deleting and enqueue object deletion. After confirmed deletion free used bytes exactly once. Reconcile counters against ready plus deleting blobs and open reservations. Never count Trash as free space.

### Rust contracts and additional REST endpoints

```rust
trait DriveTree {
    fn move_item(&self, tx: &mut ScopedTx, cmd: MoveItem) -> Result<Revision, DriveError>;
    fn trash(&self, tx: &mut ScopedTx, cmd: Trash) -> Result<Deadline, DriveError>;
}
trait BlobStore {
    async fn stage(&self, lease: Lease, bytes: ByteStream) -> Result<Staged, DriveError>;
    fn finalize(&self, tx: &mut ScopedTx, parts: VersionParts) -> Result<VersionId, DriveError>;
}
```

`GET W/items?parent=&after=` returns authorized children with opaque cursor. `POST W/items {parent,kind,name}` creates a folder or an empty file pending upload for an Editor. `PATCH I {name?,parent?}` requires revision and Editor for rename or Owner for move. `DELETE I` trashes as Owner. `GET W/trash`, `POST I/restore {parent?}` and `GET W/quota` return owner-visible recovery candidates, restored revision and member-visible counters respectively. `GET I/content` streams the authorized projection via the online gateway, checking every bounded range. Keep all data routes closed until S06-02 is wired.

### Visual diff algorithm at the integration boundary

Keep the ordered immutable version pair and both stable locators. Align Nosos blocks by identity, then apply bounded Myers edits over original logical graphemes and compare formatting separately. Align Jadawel sheets and axes by stable IDs, merge sparse cell keys and compare formulas, typed values and styles independently. One ordered hunk stream drives inline and side-by-side views. Recheck read access on both versions. Never substitute the live head or a normalized search string for a review input. Pin all four version references throughout a comparison and its authorized lifetime.

## TDD & Security/Isolation Test Plan

1. Migrate clean PostgreSQL and assert forced policies on every relation. Exercise cross-item head and restore FKs, blocked home_region changes, missing folder and root move rejection. Property-test random create, move and purge sequences including depth 129.
2. Advance a fake clock to 719 and 720 hours, race restore with purge, hold a child and restore an ancestor with a nested tombstone. Assert hidden descendants stay hidden and held content remains charged.
3. Upload identical bytes twice concurrently and in two other workspaces. Assert one local charge and distinct cross-workspace MACs. Corrupt ciphertext, interrupt upload before and after commit, replay finalization, lose a deletion acknowledgement and reconcile counters.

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

Instrument `tree.move`, `quota.reserve`, `blob.finalize`, `trash.purge`. Allow only depth, byte bucket, dedup flag, hold result in addition to the shared fields.

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

## Acceptance Criteria

- [ ] Every Drive relation denies out-of-scope writes and reads. A workspace cannot change region.
- [ ] Moves preserve closure. Trash is recoverable for 30 days with retention holds honored.
- [ ] Concurrent finalize, expiry and garbage collection preserve references, charges and exact version heads.
- [ ] Bilingual client fixtures, isolation, redaction and platform gates pass in CI.

# Epic 6 — Maktab Drive, sharing, search and document review

> **Changed 2026-12-22.** Maktab offers document sharing, not a cloud drive. [Sharing only](../spec/03-sharing-only.md) wins wherever this page promises storage or file syncing.

**Status** — Proposed system design and migration plan. No production code or database changes.  
**Product surface** — Drive / الملفات · Share / مشاركة · Search / بحث · Comments / التعليقات · Version history / سجل الإصدارات · Export PDF / تصدير PDF

A reviewer can find an Arabic contract, follow a discussion to the correct passage, compare two immutable versions and hand the reviewed bytes to Sign. Every step checks the same regional authority. A workspace boundary follows the document through the database, storage, room, job, notification and PDF handoff.

## 1. Scope and dependencies

This plan implements [the platform freeze](../spec/00-master-platform-spec.md), [the Saudi deployment requirements](../spec/01-ksa-me-residency-compliance.md) and [collaboration and Sign parity](../spec/02-collab-and-docusign-parity.md). It uses [regional infrastructure](03-cloud-infra-ksa-system-design.md), [identity, encryption and Vault](04-auth-crypto-vault-system-design.md), [collaboration](05-collab-crdt-system-design.md) and [Sign](08-maktab-sign-system-design.md). The proposed module paths and Rust contracts below describe future implementation. Source references identify existing APIs at the pinned revisions.

| Delivery slice | Primary responsibility |
|---|---|
| [S06-01](../stories/epic-06-drive-sharing/S06-01-drive-postgres-schema-rls-and-hmac-blob-store.md) | Drive schema, tenant isolation and blob storage |
| [S06-02](../stories/epic-06-drive-sharing/S06-02-acl-resolver-direct-invites-and-share-link-gateway.md) | Effective permissions, invitations and the share gateway |
| [S06-03](../stories/epic-06-drive-sharing/S06-03-arabic-english-acl-search-and-templates-gallery.md) | Arabic and English search and the Templates Gallery |
| [S06-04](../stories/epic-06-drive-sharing/S06-04-cross-app-anchored-comments-and-mention-outbox.md) | Anchored discussions and mention delivery |
| [S06-05](../stories/epic-06-drive-sharing/S06-05-version-history-restore-and-visual-redline-diff.md) | Version history, restore and visual redline comparison |
| [S06-06](../stories/epic-06-drive-sharing/S06-06-shared-pdf-export-pipeline-over-wathaeq.md) | Shared PDF export over Wathaeq |

### Component boundaries

```text
Leptos / cloud Slint / SwiftUI / Compose
  → maktab-sdk → regional axum API → identity and effective permissions
                                    → PostgreSQL primary (scope, closure, versions, outbox)
                                    → scoped blob broker → regional KMS and object storage
                                    → maktab.collab.v1 room owner (frontier and epoch fence)
Regional outbox → lease and reauthorize → isolated extraction / comparison / PDF worker
                                       → room notifications / regional mail broker
                                       → immutable PDF intake → Sign draft
```

Keep UI state and encrypted offline intents in the SDK. Local optimistic changes are provisional. On reconnect present pending conflicts, lock revoked caches and reconcile by operation receipt before retry. Editors retain native formats. The room owns mutable CRDT state and durable ordering. Drive owns tree placement, grants, immutable checkpoint references and retention. A parsing worker receives bounded authorized input and sends typed output through its broker. It gets no network, database credentials or KMS keys. Redis accelerates fan-out only.

| Action | Minimum authority | Extra condition |
|---|---|---|
| List or preview | Viewer | Live path, no visibility above a restriction |
| Search | Viewer | Searchable standard content and principal session |
| Discuss | Commenter | Readable anchor and current epoch |
| Write or name a version | Editor | Verified cut and protected-region checks |
| Move, delete or share | Owner | Destination Editor for move |
| Compare or restore | History permission for each input | Restore additionally requires Editor and current locks |
| Create PDF | Native read plus export permission | Destination Editor and reviewed source |
| Prepare envelope | Authorized sender | Reviewed PDF digest and allowed destination |
| Participate in signing | Separate Sign authorization | Assigned recipient and ceremony verification |

### Deployment and migration contract

Run the six numbered PostgreSQL DDL blocks in order on each regional primary, one transaction per migration. The organization and workspace definitions below are the canonical shared key contract. Bind existing platform tables to this migration once. Avoid duplicate table creation. Use a migration-owned trusted schema, pre-provision the locator role, install approved extensions and validate all RLS catalog flags before granting runtime access. The later SQL blocks with bind parameters are handler statements. The Rust examples specify interfaces and domain types for the planned modules.

Every workspace-owned FK includes tenant and workspace. Where an object belongs to one item include item too. IDs supplied by the regional identity or Sign service are opaque and checked through that service under the same scope. Never join by an unscoped UUID. Keep RLS and principal-level decisions separate. The locator has one narrow exception for blind token routing. It cannot return content.

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `app.tenant_id`, `app.workspace_id` and `app.region` via parameterized `set_config(...,true)` from trusted session routing. Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles with minimum grants and locked search path. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

## 2. Drive schema, tenant isolation and blob storage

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
 SELECT t = nullif(current_setting('app.tenant_id',true),'')::uuid
    AND w = nullif(current_setting('app.workspace_id',true),'')::uuid
$$;
ALTER TABLE organizations ENABLE ROW LEVEL SECURITY;
ALTER TABLE organizations FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_only ON organizations
 USING (tenant_id=nullif(current_setting('app.tenant_id',true),'')::uuid)
 WITH CHECK (tenant_id=nullif(current_setting('app.tenant_id',true),'')::uuid);
ALTER TABLE workspaces ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspaces FORCE ROW LEVEL SECURITY;
CREATE POLICY home_only ON workspaces
 USING (drive_scope(tenant_id,workspace_id)
        AND home_region=current_setting('app.region',true))
 WITH CHECK (drive_scope(tenant_id,workspace_id)
        AND home_region=current_setting('app.region',true));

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

## 3. Effective permissions, invitations and the share gateway

### PostgreSQL migration 06_02

```sql
CREATE TABLE acl_entries (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, item_id uuid NOT NULL,
 subject_kind text NOT NULL CHECK (subject_kind IN ('user','group','workspace')),
 subject_id uuid NOT NULL, role smallint NOT NULL CHECK (role BETWEEN 0 AND 3),
 signer boolean NOT NULL DEFAULT false, CHECK (role>0 OR signer),
 PRIMARY KEY (tenant_id,workspace_id,item_id,subject_kind,subject_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items,
 CHECK (subject_kind <> 'workspace' OR subject_id=workspace_id)
);
CREATE INDEX by_subject ON acl_entries (tenant_id,workspace_id,subject_kind,subject_id,item_id);
CREATE TABLE invites (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, invite_id uuid NOT NULL,
 item_id uuid NOT NULL, issuer_id uuid NOT NULL, email_mac bytea NOT NULL,
 email_cipher bytea NOT NULL, token_mac bytea NOT NULL UNIQUE CHECK (octet_length(token_mac)=32),
 role smallint NOT NULL CHECK (role BETWEEN 0 AND 3), signer boolean NOT NULL,
 expires_at timestamptz NOT NULL, accepted_by uuid, revoked_at timestamptz,
 PRIMARY KEY (tenant_id,workspace_id,invite_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items,
 CHECK (role>0 OR signer)
);
CREATE TABLE share_links (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, link_id uuid NOT NULL,
 item_id uuid NOT NULL, token_mac bytea NOT NULL UNIQUE CHECK (octet_length(token_mac)=32),
 audience text NOT NULL CHECK (audience IN ('restricted','workspace','anyone')),
 role smallint NOT NULL CHECK (role BETWEEN 1 AND 3), tiles_only boolean NOT NULL,
 passcode_phc text, otp_required boolean NOT NULL, expires_at timestamptz NOT NULL,
 generation bigint NOT NULL DEFAULT 1 CHECK (generation>0), revoked_at timestamptz,
 PRIMARY KEY (tenant_id,workspace_id,link_id),
 FOREIGN KEY (tenant_id,workspace_id,item_id) REFERENCES drive_items,
 CHECK (NOT tiles_only OR role=1), CHECK (audience<>'anyone' OR role=1)
);
CREATE TABLE link_challenges (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, challenge_id uuid NOT NULL,
 link_id uuid NOT NULL, generation bigint NOT NULL, browser_mac bytea NOT NULL,
 email_mac bytea NOT NULL, code_mac bytea NOT NULL, attempts smallint NOT NULL DEFAULT 0
 CHECK (attempts BETWEEN 0 AND 5), expires_at timestamptz NOT NULL, consumed_at timestamptz,
 PRIMARY KEY (tenant_id,workspace_id,challenge_id),
 FOREIGN KEY (tenant_id,workspace_id,link_id) REFERENCES share_links
);
CREATE TABLE link_sessions (
 tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, session_mac bytea NOT NULL,
 link_id uuid NOT NULL, generation bigint NOT NULL, actor_id uuid, identity_mac bytea,
 expires_at timestamptz NOT NULL, revoked_at timestamptz,
 PRIMARY KEY (tenant_id,workspace_id,session_mac),
 FOREIGN KEY (tenant_id,workspace_id,link_id) REFERENCES share_links
);
SELECT drive_rls('acl_entries'), drive_rls('invites'), drive_rls('share_links'),
 drive_rls('link_challenges'), drive_rls('link_sessions');

-- Pre-provision drive_locator as an isolated NOINHERIT NOBYPASSRLS role.
ALTER POLICY drive_only ON share_links TO PUBLIC
 USING (current_user <> 'drive_locator' AND drive_scope(tenant_id,workspace_id)
 AND EXISTS (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id,w.workspace_id)));
ALTER POLICY drive_only ON invites TO PUBLIC
 USING (current_user <> 'drive_locator' AND drive_scope(tenant_id,workspace_id)
 AND EXISTS (SELECT 1 FROM workspaces w WHERE drive_scope(w.tenant_id,w.workspace_id)));
GRANT SELECT(tenant_id,workspace_id,link_id,token_mac) ON share_links TO drive_locator;
GRANT SELECT(tenant_id,workspace_id,invite_id,token_mac) ON invites TO drive_locator;
GRANT SELECT(tenant_id,workspace_id,home_region) ON workspaces TO drive_locator;
CREATE POLICY find_link ON share_links FOR SELECT TO drive_locator
 USING (token_mac=decode(nullif(current_setting('app.lookup_hex',true),''),'hex'));
CREATE POLICY find_invite ON invites FOR SELECT TO drive_locator
 USING (token_mac=decode(nullif(current_setting('app.lookup_hex',true),''),'hex'));
```

### Resolve a single authority

```rust
trait Authorizer {
    fn resolve(&self, tx: &mut ScopedTx, actor: &Actor, item: ItemId)
        -> Result<Effective, Denied>;
    fn require(&self, tx: &mut ScopedTx, authority: &Authority, action: Action)
        -> Result<Permit, Denied>;
}
trait ShareGate {
    async fn redeem(&self, input: Redemption) -> Result<OpaqueSession, GateError>;
    async fn check(&self, session: &SessionRef, action: Action) -> Result<Permit, Denied>;
}
```

1. Validate active account or explicitly invited guest, issuer binding and tenant policy. Reject missing self row, invalid closure, any trashed ancestor or wrong region before grants. Read primary `acl_epoch` and active group membership. Identity changes must synchronously fence former memberships, including guests. Deny on unavailable policy state.
2. Walk self to root by ascending depth. Include the first `restricted` item then stop. `inherit` continues. Direct item ownership gives Owner (4) on that item. Treat ancestor ownership as an inherited 4 up to the boundary. Match user, active groups and workspace entries (members only). Take max of Editor (3), Commenter (2), Viewer (1), none (0) and OR `signer` separately. A restricted item retains its explicit owner. Transfer requires current owner, confirmed active successor and atomic owner replacement. No implicit administrator read.
3. Viewer reads current native content unless policy forbids download. Commenter adds discussions, Editor changes content and snapshots. Owner manages grants, links and deletion. History and export require separate policy checks. Signer alone opens only an assigned Sign ceremony after its own verification, never grants Drive read, editing, sending or signing another envelope. A link session uses its own cap and cannot union privileges with a logged-in session.
4. Cache by region, tenant, workspace, principal, item, authority kind and epoch. Increment workspace `acl_epoch` in the same transaction as ACL, group, membership, owner, boundary, move, Trash, restore or link changes. Publish invalidation via outbox and kick affected rooms. Read epoch from primary before use even on cache hits. Lock shared for final release decisions and exclusive for mutating transactions. No positive cache on an unavailable primary.

### Direct invites and sharing REST endpoints

`GET I/permissions` returns effective role, signer, source and epoch with hidden ancestors redacted. Owner-only `PUT I/permissions/{kind}/{id} {role,signer}`, `DELETE I/permissions/{kind}/{id}`, `PATCH I/access {boundary}` and `POST I/transfer {successor}` return the new epoch. Validate group and subject scope.

`POST I/invites {email,role,signer,expiry}` → 202. Bind to a verified mailbox with the identity service's canonicalization, encrypted address and keyed lookup. Use a separate random 32-byte one-time invite secret. A leased mail worker mints it at delivery, stores only its MAC and rotates it on a new send. Regional `GET /invite/{token}` is inert. Authenticated `POST /v1/invites/accept` receives the token in the body. Lock and check issuer authority, live item, matching verified identity, expiry and unused state. Upsert direct rights without downgrading existing grants, record acceptance and bump epoch atomically. `DELETE I/invites/{id}` cancels pending invitations. Removing accepted access requires ACL removal.

`POST I/links {audience,role,expires_at,passcode?,otp_required,tiles_only}` → 201 regional URL once. `PATCH I/links/{id}` rotates policy or secret, `DELETE I/links/{id}` revokes. Owner only. Each policy change increments generation and invalidates challenges and sessions. No signer or history grant. File links apply to one file. For a folder link, check current closure on every child listing and request. Require the linked root on the live path with no intervening restricted boundary, including the requested child. Apply the link cap to each allowed descendant, suppress blocked counts and revoke access on a move out. Never authorize a sibling by ID. A tiles-only folder session receives only the permitted listing and marked tiles. Restricted requires authenticated existing access bounded by min(current role, link role). Workspace requires active membership. Anyone permits guest Viewer. Enforce organization caps and verified identity for writes.

### Regional /s/:token gateway

- Generate 32 CSPRNG bytes, encode canonical unpadded base64url. Store only HMAC-SHA-256 under a purpose-separated regional key. Redact raw paths at ingress, disable referrers, third-party assets and caching. `GET /s/:token` serves an inert shell, strip address via history replacement. POST secrets from memory to `/v1/share/challenge` or `/v1/share/redeem`. Never consume on GET. For invites and links a dedicated locator connection sets **only** transaction-local `app.lookup_hex` to the computed MAC, selects the matching routing IDs, then ends. No service role inherits locator. The minimal workspace grant permits the policy subquery. Forbid setting scope on locator connections and restrict their prepared statements to the two MAC lookups. Run all real checks in a new scoped transaction on this region. Uniform errors for invalid, expired and revoked tokens.
- Verify optional salted Argon2id PHC passcode under bounded concurrency (initial profile 64 MiB, three iterations, one lane, benchmark in CI). Rate-limit by network, link and recipient. When required, send a random eight-digit code via regional mail after passcode and audience checks. Bind keyed code MAC to challenge, verified mailbox where required, generation, browser nonce and link. Expire at min(now + **10 minutes**, link expiry). Invalidate prior challenge on resend. Lock for comparison, commit failed attempts even on denial, stop at five, consume once atomically with session creation. OTP does not prove membership.
- Issue random opaque host-only Secure HttpOnly SameSite cookie, keep its MAC server-side and scope to one link. Expire by min(15 minutes, link expiry), require re-gating thereafter. `GET /v1/share/view`, `GET /v1/share/tiles/{page}/{z}/{x}/{y}` and permitted content, range and WS operations must load session plus current link from primary. Require equal generation, unexpired live session/link, current audience, item, authority and allowed action. On revoke mark revoked, increment generation and epoch, enqueue disconnect and purge. Gate each incoming and outgoing frame and bounded stream chunk, including warm caches and retries. A disconnect message only accelerates cleanup. No long-lived presigned URLs. No new release after revoke commits. Already delivered bytes cannot be recalled.
- Tiles-only sessions are Viewer. Render bounded server-side tiles with a baked-in diagonal pseudonymous session mark and timestamp before encoding. Cache only privately within region keyed by session, generation, version and tile. Reject source, text layer, thumbnail bypass, ranges, offline sync, print, download, copy API, export and editing. Disable UI controls and print styles. Screenshots remain possible.

## 4. Arabic and English search and the Templates Gallery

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

## 5. Anchored discussions and mention delivery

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

## 6. Version history, restore and visual redline comparison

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

## 7. Shared PDF export over Wathaeq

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

## 8. Operations, failure recovery and release

### Transaction and delivery invariants

- For each command lock workspace, affected items in sorted order, then dependent rows. For a room operation first obtain the room fence outside the database transaction, then verify it under lock. Use short transactions. Enforce a bounded lock timeout and retry serialization conflicts with the same receipt key. Never wait on storage, identity or mail inside a write lock.
- Publish domain effects and durable outbox together. A regional scheduler enumerates approved workspace routes from the control plane. Each consumer claims due rows in that scope with `FOR UPDATE SKIP LOCKED`, bounded leases and unique completion receipts. Use the digest lease pattern for all topics. Revalidate generation and policy after delays. Reject stale results by revision, retry transient failures with jitter, and dead-letter exhausted work with a reason code. On restart reconcile leases, staging inventory, counters and event receipts. No worker has general RLS bypass.
- A stale search index can omit a hit. It cannot make a removed document visible. A failed mail provider cannot roll back a discussion. A failed compare or export never changes the source head. A lost revoke event cannot extend a permission. Require fresh primary authorization before releasing bytes. Client-facing denials remain generic.
- Purge order follows FKs. Cancel work, release expired pins, remove comparison jobs, labels, gallery editions, index rows, digests, mentions, replies, threads, mutes, invite and link dependents, grants, expired upload and export records. Keep held evidence and active references. Then remove heads, versions, closure and tree rows under the Trash protocol. Blob deletion is asynchronous and idempotent. Reconcile regional backup retention with deletion markers before restored data can be served.

### Rollout and recovery

Enable by regional feature flag. First verify scoped reads with synthetic tenants and denial fixtures, then enable mutation commands, rooms, indexing and digest workers, then comparison and PDF handoff. Backfill closures from validated parent walks, quarantine cycles or missing ancestors and reconcile aggregate storage counts. Shadow-compare resolver decisions against a reference walk before serving links. Keep search rebuilds versioned and switch only after authorization parity. On rollback stop new claims and isolate failing features, keep append-only versions and receipts, and fall back to direct primary checks. Never disable RLS to restore availability.

For `me-ksa` test quarterly Riyadh → Jeddah recovery of complete workspaces, KMS wraps, pending outbox, ACL epochs, indexes and verified signed evidence. Target growth RPO ≤5 minutes and RTO ≤60 minutes, enterprise ≤1 minute and ≤30 minutes. Invalidate sessions and re-establish revocation state before serving from a restored primary. Maintain bilingual privacy notice, consent, correction, export and deletion flows with holds. Route anomalies to the domestic incident process supporting the 72-hour notification workflow. Apply the legal and procurement gates in spec 01 before launch.

### Observability

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

Track authorization failures, outbox oldest age, orphan staging age, quota drift, closure mismatches, indexing lag, digest retry counts, incomplete comparisons and export failures by region. Page on any scope violation, wrong-region endpoint, digest mismatch or inconsistent counter. Audit who changed access, restored a version or prepared a Sign draft with operation, policy decision and opaque resource IDs. Keep evidence separate from diagnostic files.

### Verification plan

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

### End-to-end release scenario

Create identically named files in two workspaces. Grant one reviewer access through a parent. Compare two mixed Arabic/English Nosos revisions, reattach a deleted anchor and restore the earlier revision as a third head. Repeat with a Jadawel row insertion that changes an address without changing formula binding. Verify the PDF handed to Wathaeq and Sign has the selected digest. Revoke while a search cursor, room, tile request, comparison page and digest are pending. Verify every new release is denied, inaccessible results disappear, mail excludes the document and the previous version lineage remains intact for its owner.

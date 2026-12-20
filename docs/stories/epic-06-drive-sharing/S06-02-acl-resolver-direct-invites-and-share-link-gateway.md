# S06-02 — Effective permissions, invitations and the share gateway

## Metadata

| Field | Plan |
|---|---|
| Epic | 6 · Maktab Drive and collaboration |
| Status | Proposed implementation plan · P0 |
| Dependencies | S06-01, regional identity and mail, room actor and gateway authorization hooks. |
| Scope | Regional API and workers, SDK, Leptos, cloud Slint, SwiftUI and Compose |
| Design | [Epic 6](../../system-design/06-drive-sharing-search-design.md) · frozen specs 00–02 |

## User Story

**EN** — As a document owner, I want to grant exactly the access a reviewer needs and revoke it during a live review.

**AR** — بصفتي مالك المستند، أريد منح المراجع الصلاحيات التي يحتاجها فقط وسحبها أثناء المراجعة المباشرة.

## Affected Crates/Files

Proposed paths in Maktab, with crate paths relative to `crates/`.

- `maktab-server/migrations/06_02_acl.sql` and `maktab-server/src/drive/{acl,invites,links,tiles}.rs`
- `maktab-protocol/src/sharing.rs` and `maktab-crypto/src/share.rs`, `maktab-sdk/src/sharing.rs`, `workers/edge-gateway/src/blob.rs (EU/US only)`
- `maktab-web/src/drive/`, `maktab-slint/ui/drive/`, `maktab-mobile-core/src/drive.rs`, `apps/{ios,android}/Drive/` and Arabic/English resources
- `maktab-server/tests/epic06_02.rs` and `maktab-sdk/tests/epic06_02.rs`

## Concrete Technical Design

### Regional execution and authorization

Use `https://{regional-host}/v1/workspaces/{w}` as `W` and `W/items/{i}` as `I`. Resolve `me-ksa → me.maktab.hamzalabs.dev`, `eu → eu.`, `us → us.`, reserve `ae.` for UAE launch. Reject wrong hosts before data access. TLS 1.3, `Cache-Control: private, no-store`, host-only `__Host-maktab_session` with CSRF and Origin checks, or 5-minute Ed25519 access tokens bound to DPoP. Reuse `auth.hamzalabs.dev` OIDC for standard accounts with identity-layer disclosure. Enforce pinned local OIDC/SAML/Nafath for regulated Saudi organizations. Require MFA for admin and signing operations.

Within a short transaction on the regional primary, set `app.tenant_id`, `app.workspace_id` and `app.region` via parameterized `set_config(...,true)` from trusted session routing. Check the workspace exists. No client SQL or caller-controlled settings. Separate non-owner, NOSUPERUSER, NOBYPASSRLS service roles with minimum grants and locked search path. Revoke public schema creation. `drive_rls` is the S06-01 migration-only helper that enables and forces tenant, workspace and region RLS for reads and writes. RLS isolates workspaces. The service also resolves the actor's current item rights before reading contents, dispatching work and returning results. Treat principal IDs as immutable regional identity references, validate membership and groups in scope. Serialize authorization and mutation by locking the workspace first, then items in UUID order. Re-read rights after locking. End transactions on all paths.

Bind mutation `Idempotency-Key` (UUID `op_id`) to actor, operation, target and keyed canonical request digest. The platform receipt store persists outcome IDs atomically with effects. Replay only after fresh authorization. Return 409 on key reuse with different input or stale `If-Match` revision, 404 for hidden or absent resources, 403 for a disallowed action on a visible resource, 422 for invalid data, 429 with Retry-After for rate limits. Never return raw storage URLs. Errors carry stable codes with Arabic and English messages. Queue only encrypted references with the business commit. Workers re-enter the same scope and check live authorization. Emit a transactional audit event for sensitive transitions.

For `me-ksa` use Riyadh PostgreSQL, search, queues, sandbox, KMS, S3, mail, previews and telemetry with encrypted Jeddah DR. Block R2, foreign analytics, external content processors and CDN caching there. EU/US may use their own R2 behind online authorization. The global host serves anonymous static assets only. Encrypt server-readable data with AES-256-GCM envelopes. Private Vault stores opaque client ciphertext with opaque names and manifests. Exclude it from server parsing, direct public sharing, indexing, server comments, comparison, templates and PDF jobs. Allow authorized ciphertext history and client-assisted recovery without disclosing Vault keys.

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

### Visual diff algorithm at the integration boundary

Keep the ordered immutable version pair and both stable locators. Align Nosos blocks by identity, then apply bounded Myers edits over original logical graphemes and compare formatting separately. Align Jadawel sheets and axes by stable IDs, merge sparse cell keys and compare formulas, typed values and styles independently. One ordered hunk stream drives inline and side-by-side views. Recheck read access on both versions. Never substitute the live head or a normalized search string for a review input. A link session must never authorize historical hunks. Evict results on a changed permission epoch.

## TDD & Security/Isolation Test Plan

1. Table-test all four roles and signer-only across nested restrictions, explicit guest, group removal, expired identity, link caps and transfer. Drop invalidation messages and assert the primary fence still denies access. Move a file out of a linked folder and check both restricted descendants and the moved file stay hidden.
2. Simulate scanner GET, mismatched email, duplicate invite acceptance, revoked issuer and two concurrent OTP redemptions. Advance to exactly ten minutes, verify lockout, resend invalidation and one successful consumer.
3. Revoke during a WS stream, warm tile hit and blob range transfer. Assert no next frame or chunk, including on a partitioned gateway. Inspect encoded pixels for watermark and deny every alternate full-fidelity route.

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

Instrument `acl.resolve`, `invite.accept`, `link.redeem`, `gateway.check`. Allow only decision code, epoch, generation, channel in addition to the shared fields.

Emit structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` (opaque IDs, absent fields null), outcome and latency. On native/server use a nonblocking rotating daily JSON file sink with restricted permissions, bounded retention and shutdown flush. Gate the dependency and sink with `cfg(not(target_arch = "wasm32"))`. WASM uses sanitized in-memory events only. Exclude request bodies, content, names, queries, addresses, raw URLs, tokens, cookies, passwords, OTPs, share capabilities, keys and Vault material including in errors, SQL binds and proxy logs. Inject canaries and inspect rotated files in CI. Keep security decisions in a separate regional hash-chained audit trail for at least 12 months per policy.

## Open wiring

- `Gate::settle` is not called by any HTTP handler yet, because the `/v1/share/challenge` and `/v1/share/redeem` routes are not mounted. When they are, each handler must end its gateway transaction through `Gate::settle` and commit on a refusal too. A rollback would erase the counted failed attempt, the back-off and the audit record. The integration test `a_refused_gateway_step_persists_only_when_it_is_settled` pins this behaviour.

## Revocations across a database restore

Every revocation appends an entry to the regional object-locked revocation ledger (`RevocationLedgerSink`) inside its own transaction, after the epoch bump and before the commit. A failed append fails the change. The entry names the change (`AclRevocation`). Entries are written by `PermissionsService::delete`, `PermissionsService::put` when it lowers a grant (role or signer), `PermissionsService::set_boundary` when it restricts an item, `PermissionsService::accept_transfer`, `PermissionsService::cancel_transfer`, `PermissionsService::offer_transfer` when it replaces an offer to someone else, `InviteService::cancel`, `LinkService::revoke`, `LinkService::patch` when it rotates the secret or narrows the link, and `IdentityFence::remove_member`, `remove_group`, `remove_group_member` and `put_member` when it deactivates a member, brings their end date forward or turns one into a guest, `PgStorageTx::set_workspace_policy` when it takes a permission out of the organization ceiling, `DriveTreeService::move_item` and `trash`, `DriveTrashService::restore` into another folder, and `DriveTrashService::purge_due`. `tests/restore_access.rs` makes each of them after a backup, restores and reconciles, and checks that nobody has more access than before; it fails when a new function writes a table access is decided from, or calls one that does, without being listed there. ME-KSA and AE have no blob gateway and write none.

Each change also records the entry's id in `drive_ledger_applied` (migration `0607_restore_reconcile_fence`) in the same transaction, so a restored database holds the ids of exactly the ledgered changes its backup has.

After a restore, the workspaces the ledger names are fenced (`workspaces.reconcile_pending`): the restore path marks them, and startup fences any workspace whose database lacks a ledgered change. A fenced workspace refuses every read and every access change with a retryable `unavailable`, and the database refuses any move of its ACL epoch. The blob gateway's reconcile (`reconcile_after_restore`) then makes every ledgered change the database has not recorded again, in the ACL itself, and cancels every pending invitation and ownership transfer of the workspace (a restored one could give removed access back; owners send them again). It deletes or lowers grants, restricts items, gives transferred items to their new owner, removes or deactivates members, groups and memberships, brings end dates forward, narrows the organization ceiling, and revokes links. It moves items to the folder they were moved to (or, if that folder is missing, to the workspace root, restricted), and puts trashed and permanently deleted items in the Trash, the deleted ones without any grant or link. It records them, raises the epoch, revokes the ledgered access rows and lifts the fence, in one transaction. A later, unrelated ACL change does not bring revoked access back. See `docs/runbooks/r2-blob-gateway-dr-restore.md`.

## Acceptance Criteria

- [ ] Direct, inherited, restricted and signer-only decisions match the role matrix.
- [ ] Invites require the intended verified identity. A scanner GET has no side effects. Passcode and OTP requirements compose.
- [ ] Revocation fences live and cached channels immediately. Tiles-only clients obtain only watermarked pixels.
- [ ] Bilingual client fixtures, isolation, redaction and platform gates pass in CI.

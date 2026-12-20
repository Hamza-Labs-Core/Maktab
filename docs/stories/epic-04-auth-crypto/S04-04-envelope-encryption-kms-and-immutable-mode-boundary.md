# S04-04 — Standard envelope encryption and immutable object mode

## Metadata

[System design](../../system-design/04-auth-crypto-vault-system-design.md) · Epic 4 · Proposed implementation plan · Paths below are planned within Maktab.

- **Wave** · 4A, P0, estimated 7–9 engineering days.
- **Depends on** · S00-02 region and telemetry contracts, S04-01 authenticated actor and S04-03 binding policy for enterprise tenants. Provides typed storage boundary for S04-05 quarantine and S04-06 Vault.
- **Scope** · TLS 1.3, Standard workspace keys, tenant authorization, authenticated storage, rotation and fail-closed mode enforcement.
- **Status** · **Not done.** In review as PR #14. The regional KMS/HSM backends are selected by configuration name only (`kms://<region>/<provider>/<key>`; no real KMS or HSM is contacted, `LocalKms` is a refused-in-production stand-in), and the scanner, sandbox, HSM signer and WORM backends this story feeds (S04-05) are likewise names only. The story is not done until those backends are real and exercised.

## User/Security Story

As a workspace owner, I want every Standard version and derivative encrypted with regional keys and contextual integrity. An administrator cannot silently turn a Vault file into a server-readable item by editing metadata or scheduling a job.

## Affected Crates/Files

- `crates/maktab-protocol/src/{objects,acl}.rs`, `crates/maktab-crypto/src/{envelope,kdf,wire}.rs`.
- `crates/maktab-server/src/{authz/policy,storage/kms,storage/blobs,storage/rotation,drive/versions}.rs`, `migrations/0404_storage.sql` and `tests/{rls_isolation,envelope}.rs` under the server crate.
- `crates/maktab-sdk/src/drive/mode.rs`, `workers/edge-gateway/src/blobs.rs` for EU/US only and domestic KMS/S3 deployment configuration.

> Implementation note (PR #14). The storage schema is `migrations/0605_storage.sql`, applied
> after `0603_share_hardening.sql`. It adds no second workspace, item, closure or version table: the
> mode lives in `drive_items.encryption_mode`, envelope pointers in `blobs`, the single
> grant generation in `workspaces.acl_epoch`. Its SQL assertions are
> `tests/sql/0605_storage_test.sql` and the PostgreSQL path is
> `crates/maktab-server/src/storage/pg.rs` (`tests/storage_pg.rs`).
>
> Sharing is the one model of S06-02 (PR #22): `acl_entries`, `workspace_members`,
> `group_members`, share links and `drive::acl::resolve_path`. This story adds no `doc_acl`
> and no second resolver. `authz/policy.rs` maps the role that resolver returns to rights
> and intersects it with the organization ceiling. The creator grant is ownership
> (`drive_items.owner_id`); Owner is never an `acl_entries` row. That model has no explicit
> deny rows and no per-grant expiry, so task 3 below is met by removing or lowering a
> grant, by a restricted boundary and by invite and membership expiry. Link visitors are
> served by the S06-02 share gateway under a link session, not by this policy.
>
> The Drive blob path holds no key. `drive::blobs` asks the key broker
> (`storage::pg::PgWorkspaceKeys`) for the generation each `blobs.dek_id` names, so blobs
> sealed before a rotation stay readable, and it reserves `(dek_id, salt)` in
> `write_reservations` before sealing (`tests/storage_drive_pg.rs`).
>
> The EU/US ciphertext-only edge gateway of this list is not built here. It is the gateway
> of S03-01 (PR #12): `workers/edge-gateway/src/blob.ts` with its regional `wrangler.eu.toml`
> and `wrangler.us.toml`, backed by `crates/maktab-server/src/drive/gateway`. S04-04 reuses
> that gateway and does not fork it; `me-ksa` has no global worker.

## Concrete Technical Design

```rust
enum EncryptionMode { Standard, Vault }
struct ObjectScope { tenant_id: TenantId, workspace_id: WorkspaceId, object_id: ObjectId,
    version: u64, purpose: Purpose, schema_ver: u16 }
struct StandardRead { scope: ObjectScope, acl_generation: u64, dek_id: KeyId }
struct VaultCiphertext(Vec<u8>);
trait KeyBroker {
    fn unwrap(&self, grant: &StandardRead) -> Result<Zeroizing<[u8; 32]>, KeyError>;
}
```

Only the authorization module constructs StandardRead. Use separate checked write capabilities for quarantine and Standard publication. Vault readers can return opaque ciphertext only. Workers receive scoped, short-lived job authorization. Parser children never receive KMS access.

### SQL, authorization and API

1. Create `workspaces(tenant_id,workspace_id,home_region,acl_generation,PRIMARY KEY(tenant_id,workspace_id))`, `workspace_keys(tenant_id,workspace_id,dek_id,generation,kek_ref,kek_version,wrapped_dek,status)` unique by workspace/generation and by dek_id. Enforce one active write generation per workspace. Constrain approved regional key references.
2. `objects(tenant_id,workspace_id,object_id,encryption_mode,head_version)` has composite PK over the three IDs and unique tuple including mode. Use non-null enum, immutable triggers and restricted SQL grants on mode, scope and home region. `object_versions(scope_ids,mode,version,purpose,schema_ver,dek_id,salt,blob_ref,sealed_digest,state)` references the full parent including mode and same-workspace key. Standard requires wrapped-key reference and unique `(dek_id,salt)`, Vault forbids a server DEK. Include scope and version in derivative/queue foreign keys. Prevent parent deletion and ID reuse from changing mode.
3. `doc_acl(scope_ids,principal_type,principal_id,allow_bits,deny_bits,expires_at)`, `group_members(tenant_id,group_id,actor_id)` and `item_ancestors(tenant_id,workspace_id,ancestor_id,descendant_id,depth)` use matching tenant constraints. Require active membership or explicitly authorized guest/link scope. Org Owner/Admin manage policy under recent MFA without implicit content read. Evaluate direct, group and permitted ancestor grants, then subtract explicit denies and intersect policy, link generation, expiry, watermark/download limits and mode. Viewer reads, Commenter adds comments, Editor edits and accepts suggestions subject to locks, Owner manages ACL. Signer is an independent envelope capability. Mentions grant nothing.
4. Force RLS with transaction-local authenticated tenant/actor/workspace and non-owner roles without bypass. All caches include regional scope and generation. Increment generation and invalidate jobs, sockets, share tickets and pending access on ACL change or move. Recheck at read, publication and stream renewal. Return `404` for invisible objects.
5. `POST /workspaces/{id}/objects` requires explicit mode and `Idempotency-Key`. Reject reuse with different body. Require `If-Match` on new version writes. Reject mismatched mode with `409` and stale head with `412` after authorization. Use `Cache-Control: private, no-store`, exact Origin + `X-CSRF-Token` for cookie mutations or `Authorization: DPoP …` and proof for native. Resolve mode from DB on every service path. Never infer from filename or client flags.

### Wire and key lifecycle

Use a nonexportable regional KMS KEK to wrap one random 256-bit workspace DEK per generation with authenticated context `[region,tenant_id,workspace_id,dek_id,generation,"standard"]`. Store only the wrapped key and KMS key version. Unwrap after policy checks through a scoped broker. Keep plaintext keys in zeroizing memory for at most 60 seconds, invalidate on disable and never cache across workspaces. Deny new work on key disable or unavailable authorization. Separate blob-address, session, signing and audit keys.

Define `A = CBOR([tenant_id,workspace_id,object_id,version,purpose,schema_ver])` using deterministic arrays, 16-byte UUIDs, unsigned integers and fixed purpose codes. Derive a per-write AES key via HKDF-SHA256 with workspace DEK, fresh 32-byte salt and `CBOR(["maktab.standard.key.v1",region,dek_id,A])` as info. Enforce unique `(dek_id,salt)` before writing. Encrypt each ≤4 MiB chunk with AES-256-GCM, 16-byte tag and 96-bit nonce `0x00000000 || u64be(index)`. A write has at most 16,384 chunks, including one for empty data. Reserve a salt and the complete write dimensions before encryption. For streams of unknown length, seal bounded staging segments as separate writes and verify final length before promotion. Use a fresh salt for any rewrite. Retry only identical sealed bytes.

Wire header `H=["MKS1",region,dek_id,salt,A,count,total_len]` precedes ordered `[index,ciphertext,tag]` records. Authenticate `CBOR([H,index])` as AAD. Reconstruct expected context from authorized database rows and pinned versions, validate bounds, order, lengths, object digest and tags before publishing. Reject truncation, extra records, mismatched key generation or missing tag. Stage ciphertext privately, then atomically publish the verified manifest pointer. Derive opaque storage names with `HMAC-SHA256(workspace_address_key,SHA-256(sealed_bytes))`. No global equality oracle. See [NIST SP 800-38D](https://csrc.nist.gov/pubs/sp/800/38/d/final).

Assign distinct purpose codes to original, CRDT update, snapshot, preservation manifest, projection, preview, tile, extraction, attachment, export, signed PDF and quarantine. Encrypt stored derivatives, outboxes and backups. Isolate the Standard-only searchable Postgres index with RLS, encrypted regional volumes/WAL/backups and an authenticated indexing role. Search necessarily exposes terms to authorized regional database processing. It is not a zero-knowledge index. Rotate KEKs by verified rewrap with atomic pointer swap. Rotate DEKs by new writes on a new generation, verified background re-encryption with fresh salts, then retire after inventory, backup retention and hold review.

Proposed v1 purpose IDs in the order listed above are 1 through 12. A thumbnail uses preview purpose and its own object ID. Allocate unique scoped IDs for distinct renditions. Authenticate expected header values from the authorized version before decoding. Keep logical version immutable while swapping physical envelopes by compare-and-swap. Stage unpublished ciphertext separately and collect abandoned writes. Wrapped DEKs never enter blobs. Map KMS failures to retryable `503` without plaintext fallback.

For `me-ksa` enforce KSA ingress, S3, KMS/HSM, encrypted volumes, logs, backups and Jeddah DR with no global worker. EU/US gateways authorize scoped ciphertext access only. No cross-region move. A permitted mode change is an explicitly confirmed client-side export into a fresh object with new history and keys. Standard destination always enters quarantine. Never downgrade on restore, rollback or Sign.

## TDD & Security/Abuse Test Plan

Write failing vectors and migration tests first. Implement policy, key broker, codec, publication and rotation in that order.

- Check independent AES-GCM/HKDF and deterministic CBOR vectors on native and WASM. Cover empty, final partial and multi-chunk data. Mutate every AAD field, salt, count, order, purpose, key reference and tag individually. Require zero publication. Simulate salt collisions and interrupted retries.
- Exercise SQL and API with two tenants sharing local IDs, reused pooled connections, missing scope, group denial, restricted folder inheritance, stale links, viewer exports, signer-only edit and revoked jobs. Verify no unauthorized KMS call.
- Attempt mode changes via direct SQL, move, restore, old client, job replay and MIME mismatch. Reject Vault for all Standard derivatives, FTS and Sign, including after rollback.
- Rotate KEK and DEK during concurrent uploads, crash before pointer swap and restore from domestic backup. Validate byte-identical originals, hold-aware old-key retention, denied disabled keys and no remote fallback.

## Tracing & Redacted File Logging

Record `storage.authorize`, `kms.unwrap`, `envelope.open` and `rotation.commit` via `skip_all`, coarse sizes, duration, outcome and opaque request_id, region, tenant_id, workspace_id, doc_id, actor_id, op_id when available. Daily rotating restricted JSON in `MAKTAB_LOG_DIR` on native/server, sanitized WASM console only. Keep KSA services domestic. Seed canaries for KMS responses, headers, object paths, keys, wrapped keys, salts, plaintext, capabilities, tokens, passwords, cookies and OTPs. Reject leaks in traces, audit and failure output.

## Platform integration gates

Apply the [frozen platform constraints](../../spec/00-master-platform-spec.md) and [KSA boundary](../../spec/01-ksa-me-residency-compliance.md) in CI. Use GitHub Actions only for Rust verification across Linux, macOS, Windows, WASM, iOS and Android, including Clippy, cargo-deny, fuzz and CodeQL. Keep native logging dependencies out of WASM, including Wathaeq and Jadawel. Preserve Nosos text `c478dc8`, Rosoom rendering `85cd614` and on-demand external fonts. Keep Wathaeq tiles bounded, scans streamed and signature checks revision-aware.

Route native OAuth through verified mobile links, ephemeral desktop loopback or `dev.hamzalabs.maktab:/auth/callback`. Isolate each file activation, especially Shara2e7 and Rosoom. Keep Saudi regulated signing with a domestic DGA-licensed provider and external HSM, excluding the `cms 0.2.3` legacy RSA builder. Use approved regional infrastructure, excluding unverified Fly.io GCC and AWS Bahrain/UAE. Exercise Arabic RTL and English LTR flows, mixed bidi, both digit sets and keyboard access. These are compatibility checks, with no engine or provider changes in this story.

## Acceptance Criteria

- [ ] Every stored Standard representation is encrypted under the correct regional workspace generation and authenticated scope. Tampering fails closed.
- [ ] RLS, ACL and generation checks hold across API, gateway and worker contexts. No mutation or compatibility path changes object mode.
- [ ] Rotation, restore, outage, logging and cross-region rejection tests pass without plaintext fallback or loss of held data.

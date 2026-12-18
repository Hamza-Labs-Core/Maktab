# S04-06 — Private Vault E2EE, HPKE and recovery kits

## Metadata

[System design](../../system-design/04-auth-crypto-vault-system-design.md) · Epic 4 · Proposed implementation plan · Paths below are planned within Maktab.

- **Wave** · 4C, P0 before Vault availability, estimated 12–18 engineering days plus independent cryptographic review.
- **Depends on** · S04-01/02 regional sessions, S04-03 organization policy, S04-04 immutable mode and S04-05 transport quotas, audit and client parser profiles.
- **Scope** · Client cryptography, trusted-device enrollment, opaque regional sync, recovery and explicit enterprise escrow. Wire v1 is a proposed interoperability profile for review and test vectors.

## User/Security Story

As a Vault owner, I can share encrypted versions with verified devices and recover access offline. The service cannot read document content, substitute an unapproved recipient, silently escrow my keys or send a private document to search, preview or Sign.

## Affected Crates/Files

- `crates/maktab-crypto/src/vault/{wire,keys,hpke,manifest,recovery,escrow}.rs` and `tests/vault_vectors.rs`.
- `crates/maktab-sdk/src/vault/{roster,sync,local_store,unlock}.rs`, `crates/maktab-web/src/vault/`, `crates/maktab-desktop/src/vault.rs`, `crates/maktab-mobile-core/src/vault.rs` and native protected-storage bridges.
- `crates/maktab-server/src/vault/{opaque,grants}.rs`, `migrations/0406_vault.sql`, `tests/{vault_boundary,vault_recovery}.rs` under the server crate. Keep private-key, recovery and plaintext code out of server features.

## Concrete Technical Design

```rust
struct DevicePublic { kid: KeyId, receive: [u8; 32], author: [u8; 32] }
struct EpochSecret(Zeroizing<[u8; 32]>);
struct Grant { recipient: KeyId, enc: [u8; 32], sealed_epoch: Vec<u8> }
struct SignedManifest { canonical: Vec<u8>, signature: [u8; 64] }
enum VaultError { UntrustedRoster, Revoked, InvalidManifest, Authentication, StaleHead, Locked }
```

Secrets are non-Debug, non-serializable outside explicit local wrapping/export routines and wiped on lock, logout or cancellation. Treat zeroization in managed browser memory as best effort. Protect local caches with independent device storage keys. No background unlock or plaintext outbox.

### SQL and transport

Use `vault_devices(tenant_id,actor_id,kid,receive_pub,author_pub,status)`, `vault_rosters(tenant_id,workspace_id,object_id,revision,prev_hash,signed_bytes)`, `vault_grants(scope_ids,epoch,recipient_kid,enc,sealed_epoch,grant_set_hash,signature)` and `vault_versions(scope_ids,version,epoch,parent_hash,manifest,signature,ciphertext_ref)`. Use scoped primary keys, unique revision/version and one grant per recipient per epoch. Composite foreign keys include `encryption_mode='vault'` and tenant/workspace/object. Force RLS and intersect live ACL, binding, device and signed roster permissions. No server DEK, plaintext title, MIME, snippet, content digest or private key columns.

1. Create with explicit immutable `vault` mode. Require authenticated regional TLS 1.3, `Origin` and `X-CSRF-Token` for cookie writes or `Authorization: DPoP …` and proof for native. `PUT /vault/objects/{id}/versions/{v}` requires `Content-Type: application/octet-stream`, `If-Match` on signed parent head and `Idempotency-Key`. Use `If-None-Match: *` for genesis. Return `Cache-Control: private, no-store`. Only signed roster management can change verified recipients.
2. Validate public canonical framing, scope, authorized author signature, grant-set commitment, current epoch and ciphertext length/hash. Stage opaque chunks, then atomically advance the head, append audit and notify by opaque ID. Bound manifest to 1 MiB, grants to 1,024 recipients and chunks to 16,384 per version. Reject stale head with `412` and retain encrypted local branch. A successful upload conveys no plaintext scan assurance.
3. Deny all Vault entry points to server FTS, OCR, thumbnails, previews, watermarking, plaintext collaboration, public links, export, content notifications, webhook bodies and Sign. Encrypt filenames, comments, CRDT updates, all four preservation parts, local search index, offline edits and thumbnails locally. Serve generic labels while locked. Apply local security budgets before parsing authenticated plaintext. No server-assisted conversion. A separately authorized client export warns about loss of confidentiality and creates a new Standard object through quarantine.

### Client wire protocol

Use deterministic CBOR arrays with definite lengths, shortest integers, UUIDs as 16 bytes and explicit versioned domain strings. Reject noncanonical encoding, duplicates, unknown suites, trailing bytes and oversized lengths. All random values come from the OS or browser CSPRNG. Use reviewed libraries, independent key pairs for each purpose and constant-time verification.

1. Each device generates X25519 receiving and Ed25519 authorship keys locally. Pin an owner trust key on creation. Verify member keys out of band or through an already trusted device, then pin owner-signed, monotonic roster revisions containing roles, key IDs, public keys, recovery recipients and previous roster hash. Never accept arbitrary server-supplied replacements. Bind initial trust by QR/fingerprint or verified offline kit. Detect rollback against local high-water marks and compare signed heads across devices. A new device needs a trusted checkpoint. A server can withhold or fork history until devices compare.
2. Generate a fresh random 32-byte object epoch secret `E` per object and membership epoch. For each permitted device or recovery recipient seal `E` using [RFC 9180 HPKE](https://www.rfc-editor.org/rfc/rfc9180.html) Base mode with DHKEM(X25519, HKDF-SHA256) `0x0020`, HKDF-SHA256 `0x0001` and ChaCha20-Poly1305 `0x0003`. Use `info=CBOR(["maktab.grant.v1",region,tenant,workspace,object,epoch,recipient_kid])` and roster hash as AAD. Sign the ordered grant set including `enc` and ciphertext with the authorized owner's Ed25519 key. Reject invalid DH outputs and untrusted recipient or signer keys.
3. For every write generate a new 32-byte salt. Define `ctx=[region,tenant,workspace,object,version,purpose,schema_ver,epoch,roster_hash,author_kid,parent_hash]`. Use [HKDF-SHA256](https://www.rfc-editor.org/rfc/rfc5869.html) with IKM `E`, salt and `info=CBOR(["maktab.vault.key.v1",ctx])` to derive 32 bytes. Encrypt at most 4 MiB per chunk with [XChaCha20-Poly1305](https://doc.libsodium.org/secret-key_cryptography/aead/chacha20-poly1305/xchacha20-poly1305_construction), random 16-byte prefix plus big-endian u64 index as nonce, and `CBOR(["maktab.vault.chunk.v1",ctx,salt,prefix,index,count,total_len])` as AAD. Include one authenticated chunk for empty input. Never reuse a key/nonce pair for changed plaintext.
4. Sign `CBOR(["maktab.vault.manifest.v1",ctx,salt,prefix,count,total_len,ordered_ciphertext_hashes,grant_set_hash])` with Ed25519 (SHA-256 hashes cover ciphertext including tags). Store manifest bytes, detached 64-byte signature, grants and chunks. Verify active roster, author permission at that revision, signature, parent, complete lengths/order and hashes before local release, then authenticate each chunk. Advance heads by compare-and-swap. Keep divergent offline writes encrypted for explicit reconciliation. On removal deny server access immediately, freeze writes until the owner distributes a new epoch excluding removed recipients and rotate compromised recovery keys. Historical copies and old epoch secrets cannot be recalled.

Define hashes over canonical bytes using SHA-256. Order grants lexicographically by raw recipient key ID, sign `CBOR(["maktab.vault.grants.v1",scope,epoch,roster_hash,grants])` with scope `[region,tenant,workspace,object]`. Hash that signed record for the manifest commitment. Use 32 zero bytes for genesis parent and otherwise the SHA-256 of the previous signed manifest record. Handle owner succession through a separately signed roster transition. Fresh sessions verify the owner trust anchor independently of the server. Store fork evidence locally without displaying unverified data.

### Recovery and enterprise policy

Before first durable use generate an independent X25519 recovery recipient locally. Export version, scope, recovery private key, trusted owner fingerprint and checkpoint as a checksummed offline QR/text kit. Confirm a test unwrap before enrollment. Never upload the private kit. Keep a current signed roster checkpoint separately. Enroll the kit public key as a recovery recipient for every covered epoch. A kit plus authorized ciphertext access permits local recovery, followed by device approval and key rotation. Retain historical signed grants for recovery of older versions. Never reissue them to newly added members without explicit history access. The kit alone grants no server session. Recovery of document access does not confer the old author's signing identity. For sole-owner continuity preauthorize a separate offline recovery signing key in the roster and include its seed in the protected kit. Limit that key to signing an owner succession record.

Optional [WebAuthn PRF](https://www.w3.org/TR/webauthn-3/#prf-extension) uses a separate regional, user-verified credential, a random per-credential input and HKDF domain `maktab.unlock.v1` to wrap local device secrets with XChaCha and fresh nonce. Never reuse IdP credentials or transmit PRF output. If unavailable fall back to protected device storage or kit. Optional enterprise recovery requires explicit disclosure and signed enrollment before upload. Split a separate escrow X25519 private key locally with a reviewed 2-of-3 Shamir implementation, seal indexed shares separately to three independent custodians and erase the original. Include its public recipient in the signed grants. Verify two distinct matching-generation shares on an authorized offline workstation, reconstruct in memory, verify public key, regrant to approved devices, wipe and rotate. No server-held quorum. Escrow changes the trust model. Without a surviving key, kit or quorum, data is unrecoverable.

Use offline kit v1 with deterministic CBOR payload, checksum for transcription errors and a versioned text encoding. Treat the kit as a bearer decryption secret. Display once with explicit offline-storage warning, require a restore challenge and prohibit telemetry, automatic clipboard and cloud backups. On loss, rotate recovery recipients and rekey future epochs from a surviving trusted device. Do not promise deletion of previous copies. Escrow shares carry signed scope, scheme version, generation, threshold, custodian IDs and distinct nonzero indices. Authenticate custodian approvals independently. Never provision escrow retroactively without owner-visible signed enrollment and new grants.

Disclose visible membership, sizes, timing and relationships. A compromised client, malicious web bundle, authorized recipient or escrow quorum can reveal content. Pin release integrity, use restrictive same-origin CSP with no third-party scripts and document residual browser trust. Require approved KSA-local identity, storage, audit, escrow custodians and recovery operations for regulated `me.` organizations. Server-side account reset cannot recreate content keys.

## TDD & Security/Abuse Test Plan

Create failing independent native/WASM golden vectors first, then implement codec, trust enrollment, encryption, opaque sync and recovery. Use published HPKE vectors and independent XChaCha/HKDF/Ed25519 implementations. Require external protocol review before enabling creation.

- Round-trip zero, partial, multi-chunk and bilingual documents. Mutate scope, version, purpose, epoch, roster, parent, recipient, enc, field order, tag, author signature and chunk count independently. Reject unsupported suites, noncanonical payloads, truncation and substitutions before use.
- Exercise unverified device insertion, revoked author, stale replay, divergent heads, key loss, offline writes during removal and membership rotation. A removed recipient cannot unwrap future epochs. Document the old-copy limitation in the test.
- Simulate clean-device recovery from kit, wrong scope, bad checksum, owner succession, unavailable PRF and wrong credential. Test all three valid custodian pairs, one share, duplicated index, mixed generations, invalid public key and no recovery material.
- Seed unique Arabic/English canaries in every private field. Inspect synthetic network captures, DB, blobs, queues, storage caches, search, notifications, exceptions and audit. Assert no plaintext or private secrets, no server parser/KMS/Sign invocation and no default-mode fallback after migration or rollback.

## Tracing & Redacted File Logging

Use `skip_all` on enrollment, lock, verify, rekey and recovery. Allow fixed outcomes and opaque request_id, region, tenant_id, workspace_id, doc_id, actor_id, op_id only when available. Native/server daily rotating restricted JSON under `MAKTAB_LOG_DIR`, domestic for KSA services. Sanitized WASM console only. Disable dumps, analytics and debug serialization for secrets. Reject logs containing filenames, content, ciphertext payloads, PRF input/output, kits, shares, keys, tokens, cookies, passwords, OTPs, capabilities or provider assertions.

## Platform integration gates

Apply the [frozen platform constraints](../../spec/00-master-platform-spec.md) and [KSA boundary](../../spec/01-ksa-me-residency-compliance.md) in CI. Use GitHub Actions only for Rust verification across Linux, macOS, Windows, WASM, iOS and Android, including Clippy, cargo-deny, fuzz and CodeQL. Keep native logging dependencies out of WASM, including Wathaeq and Jadawel. Preserve Nosos text `c478dc8`, Rosoom rendering `85cd614` and on-demand external fonts. Keep Wathaeq tiles bounded, scans streamed and signature checks revision-aware.

Route native OAuth through verified mobile links, ephemeral desktop loopback or `dev.hamzalabs.maktab:/auth/callback`. Isolate each file activation, especially Shara2e7 and Rosoom. Keep Saudi regulated signing with a domestic DGA-licensed provider and external HSM, excluding the `cms 0.2.3` legacy RSA builder. Use approved regional infrastructure, excluding unverified Fly.io GCC and AWS Bahrain/UAE. Exercise Arabic RTL and English LTR flows, mixed bidi, both digit sets and keyboard access. These are compatibility checks, with no engine or provider changes in this story.

## Acceptance Criteria

- [ ] Native and WASM agree on independent vectors. Only verified recipients can authenticate and decrypt complete versions.
- [ ] Device removal requires new grants before writes. Recovery, owner succession, optional PRF and explicit 2-of-3 escrow pass positive and negative tests.
- [ ] Canary evidence proves isolation from server processing and logs. Loss and metadata limits are disclosed bilingually and review findings are resolved before rollout.

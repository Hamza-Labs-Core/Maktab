# S04-05 — Upload quarantine, five-engine budgets and audit chain

## Metadata

[System design](../../system-design/04-auth-crypto-vault-system-design.md) · Epic 4 · Proposed implementation plan · Paths below are planned within Maktab.

- **Wave** · 4A, P0, estimated 8–12 engineering days.
- **Depends on** · S00-01 engine pins, S00-02 telemetry, S04-01 session identity and S04-04 authorization and envelopes. Expose audit and quota interfaces early for all Epic 4 consumers.
- **Scope** · Standard intake and derivatives, regional rate enforcement and tamper-evident audit. Vault receives transport bounds only.
- **Status** · **Not done.** In review as PR #18. The malware scanner, the engine sandbox, the HSM checkpoint signer and the WORM checkpoint archive are selected by configuration name only: tests run a stand-in scanner and sandbox, checkpoints are signed with a local key and named `worm://<region>/...` without a write-once store behind them. The story is not done until those backends are real and exercised.

## User/Security Story

As a tenant security administrator, I need untrusted uploads isolated until validation completes, bounded processing across all five engines and independently verifiable evidence of privileged actions. File content and identity secrets must stay out of that evidence.

## Affected Crates/Files

- `crates/maktab-protocol/src/{upload,audit}.rs`, `crates/maktab-server/src/{upload/quarantine,worker/supervisor,worker/budgets,middleware/limits,audit/chain,audit/checkpoint}.rs`.
- `crates/maktab-server/migrations/0405_quarantine_audit.sql`, `tests/{quarantine,limits,audit_chain}.rs` and synthetic fixtures per engine.

> Implementation note (PR #18). The schema is `migrations/0606_quarantine_audit.sql`, applied
> after `0601_drive.sql` and `0605_storage.sql` (the `0405` name above predates the single
> storage schema). A `quarantine_uploads` row belongs to one open Drive upload (`uploads`,
> which holds the quota reservation) and to its `drive_items` row including the Standard
> mode. Scan and derive work is queued on the Drive `outbox`. The states, the verdict, the
> job leases and the publication run only through restricted functions; no runtime role
> can write the upload tables. The lease, the verdict, a job's rejection and the
> publication belong to the scanner worker's own role `maktab_scanner` (its own `NOINHERIT`
> login, holding only that role `WITH INHERIT FALSE, SET TRUE`); the Drive request role
> `maktab_drive_app` reserves, receives and withdraws its own receiving upload, and cannot
> take the scanner's steps. Publishing promotes the validated original into `blobs` and moves its bytes from the reservation to
> used bytes. A trigger on `versions` admits a version of a Standard item only when its
> original is the final reference of a published upload of that item and version, and
> `uploads.state = 'committed'` needs that version, so Drive cannot commit an upload that
> did not leave quarantine. The R2 gateway serves a Standard item only from the original
> of a committed version whose blob is ready (a trigger on `drive_blob_authorizations`
> checks every write of a gateway row), and its direct upload is for Vault items only;
> withdrawal and rejection remove a gateway row that no longer names servable bytes. The
> gateway's own trail and Drive sharing records are folded into the regional chain by
> exact event code; an unknown code is refused. Approved auditors read the chain only
> through `audit_read_entries`, which appends an `audit_read` record first. The Postgres adapters are `upload/pg.rs`, `middleware/pg.rs`
> and `audit/pg.rs`. Its SQL assertions are `tests/sql/0606_quarantine_audit_test.sql` and
> `tests/quarantine_pg.rs`.
>
> Follow-up, `migrations/0608_tile_cleanup.sql`: a watermarked tile is collected with its
> document. Purging an item hands its tiles to blob collection, and withdrawing a publication
> marks the item's tiles of that original, so the object is deleted and the bytes given back.
> The scanner's outbox entries (`upload.scan`, `upload.derive`) are closed to the request and
> purge roles; only the restricted functions create, lease or finish them.
- `crates/maktab-crypto/src/audit.rs`, `deploy/cranl/worker/` and `deploy/enterprise-gcc/worker/` sandbox, KMS and WORM policies.

## Concrete Technical Design

```rust
enum Intake { Reserved, Receiving, Quarantined, Scanning, Clean, Published, Rejected, Expired }
enum Engine { Wathaeq, Nosos, Jadawel, Shara2e7, Rosoom }
struct Budget { input_bytes: u64, expanded_bytes: u64, cpu_ms: u32,
    wall_ms: u32, rss_bytes: u64, output_bytes: u64 }
enum Verdict { Complete, Unsafe, LimitExceeded, Incomplete, Unavailable }
struct AuditHead { seq: u64, hash: [u8; 32] }
```

### Regional SQL tables

Use regional tables with forced RLS. `uploads(tenant_id,workspace_id,object_id,version,upload_id,state,engine,declared_bytes,actual_bytes,staging_ref,sealed_digest,acl_generation,expires_at)` references the scoped Standard object. `parse_jobs(tenant_id,workspace_id,upload_id,profile_ver,attempt,lease_until,verdict)` has one live lease per upload and profile. `outbox(tenant_id,op_id,kind,payload_ref)` stores opaque pointers only. Use unique scoped idempotency keys and compare-and-swap transitions. A Vault object cannot satisfy the Standard job FK. Require each declared upload length before encrypting staging chunks. Reject a stream that deviates from the declaration.

### Intake and isolation

1. `POST /workspaces/{id}/uploads` requires `Idempotency-Key`, intended engine, expected length and version. Authorize current Editor or scoped upload capability, reserve quota and return `201` with opaque upload ID. Cookie writes require Origin and CSRF, native requests require DPoP access and proof. TLS 1.3, `Cache-Control: private, no-store` and `X-Content-Type-Options: nosniff` apply throughout.
2. `PUT /uploads/{id}/content` consumes `application/octet-stream`, checks `Content-Length` when present and independently meters actual bytes. Validate `Content-Digest: sha-256=:<base64>:` privately. Stream to restricted immutable encrypted staging with quarantine purpose, abort on mismatch or overflow. Deny direct reads. Return `202` only after atomic quarantine state and outbox insert. `GET /uploads/{id}` returns a sanitized status. Use `413` for size, `415` for unsupported type, `422` for failed validation.
3. Supervisor rechecks tenant, mode, ACL generation, version and sealed digest. Authenticate bytes outside the child. Run offline malware scanner and engine validation in disposable, unprivileged, network-free sandboxes. Deny credentials, inherited sockets, writable persistent mounts, child privilege changes, shell and external relationships. Use read-only runtime, restricted syscalls, cgroup memory/CPU/PID ceilings and bounded pipes. Limit each job to 512 MiB RSS, 10 s CPU, 20 s wall, 16 processes, 64 MiB scratch and 32 MiB output. Kill the entire job on violation. These service ceilings require representative CI measurements.
4. Match allowlisted signature and package structure, reject ambiguous formats, unsafe paths, duplicate entries, symlinks, DTDs, external entities, active scripts/macros and encrypted content unavailable for validation. No formula evaluation or remote fetching. Use checked arithmetic and count actual bytes before allocation. Charge recursive work cumulatively. Force complete lazy slide inspection. Treat truncation, omitted pages, partial rendering, child crash and incomplete scans as unsuccessful. Apply all pinned engine limits in addition to service limits.

| Adapter and pinned source | Input cap | Enforce these limits alongside all stricter engine checks |
|---|---:|---|
| Wathaeq `8c2936d` · `wathaeq-core/src/limits.rs` | 64 MiB | `Limits::attachment()`, 250,000 objects, 1,000 pages, depth 64, stream 32 MiB, total 128 MiB, ratio 100×, 40M image and 16M render pixels, 250,000 ops/page |
| Nosos `c478dc8` · `nosos-core/src/package.rs` | 32 MiB | 1,024 entries, 8 MiB/entry, 32 MiB expanded, 200×, 300,000 XML nodes/part |
| Jadawel `12c0e94` · `crates/jadawel-core/src/security.rs` | 64 MiB | `SecurityLimits::default()`, 4,096 entries, 32 MiB/entry, 128 MiB expanded, 100× from 64 KiB, XML depth 128 and 2M nodes, 256 sheets, 500,000 materialized cells and 64 MiB materialized |
| Shara2e7 `2053a6d` · `core/src/lib.rs` | 32 MiB | 4,096 entries, 16 MiB/part, 64 MiB expanded, 250×, XML 6 MiB and 100,000 nodes/part, 32,768 glyphs and 16,384 points/slide |
| Rosoom `85cd614` · `rosoom-core/src/formats/{mod,drawio,office}.rs` | 8 MiB | XML 2 MiB, 30,000 nodes, depth 64, 512 Office entries, 64 draw.io pages, 5,000 cells/page, 8 MiB cumulative draw.io expansion |

5. Reject unsafe or over-budget content without retry. Scanner outage or infrastructure interruption keeps the file private, with at most two bounded retries. Expire unprocessed staging after 24 hours subject to hold policy. For clean files, recheck authorization and version, seal the unchanged original under final AAD, then atomically publish its pointer, audit event and derivative outbox. Repeat checks on workers. Clean up orphaned staging under lifecycle policy. Send no file to a foreign scanner. Vault uses a separate ciphertext route with quotas and signed framing only. No server parsing, thumbnails, FTS, Sign or clean badge.

### Rate limits

Start with regional token buckets, initially full, capacity equal to one minute of refill. Charge **all** applicable dimensions before expensive work. Allow 10 login starts/min per keyed IP digest and 60/org, 5 failed challenges/min per transaction and per subject digest, 12 refreshes/min per device, 300 API calls/min per actor and 3,000/tenant, 10 upload starts and 128 MiB/min per actor, 512 MiB/min per tenant and two active parse jobs per tenant. Meter bytes as received. Bound the queue to 32 jobs/tenant. Throttle with `429` and `Retry-After` in seconds, use `503` on unavailable authorization, replay or sensitive quota stores. Keep reserved capacity for logout and revocation. Apply challenge budgets only to Maktab-controlled challenges. Upstream passwords and OTP attempts stay under the issuer’s controls. No external limiter or raw IP logs.

Use atomic regional buckets with authoritative time. Reserve before buffering, return unused reservations on cancellation and expire stranded leases. HMAC source identifiers under a rotating regional key. Never trust client-supplied forwarding headers. Limit concurrent unreleased jobs separately from request frequency.

### Audit protocol

Create `audit_head(region,tenant,seq,hash)` keyed by region/tenant, `audit_entries(region,tenant,seq,prev_hash,event_cbor,entry_hash,op_id,event_code)` and `audit_checkpoints(region,tenant,seq,hash,at,kid,signature,archive_ref)`. Use a distinct reserved pre-auth partition. Restrict read access to approved auditors with MFA and audit their reads.

For each regional tenant (separate regional pre-auth partition for unknown tenants), lock `audit_head`, allocate the next gap-free sequence and append in the same transaction as the state change. Use deterministic CBOR arrays, shortest integers, no floats, UTC milliseconds and opaque IDs. Compute `SHA-256(CBOR(["maktab.audit.v1",region,tenant,seq,prev32,time_ms,actor_id,event_code,target_id,outcome,policy_ver,op_id]))` with zero genesis. Uniqueness on `(region,tenant,seq)` and a deduplication key per logical event prevents forks and duplicate retries. Commit denial events separately after rollback. Persist read authorization before releasing sensitive bytes. No free-text payloads.

Grant append through a restricted function only. Every minute or 1,000 records, whichever comes first, independently sign the head tuple (domain, region, tenant, sequence, hash, time) with a dedicated regional HSM key and copy the checkpoint plus sealed segment to separately administered regional WORM storage. Monitor missing checkpoints even during idle periods. Verify sequence, links, signatures, retained public keys and external head at restore and daily. Alert and freeze affected sensitive writes on gaps or stale checkpoints beyond two minutes. The unanchored tail remains vulnerable to privileged rewriting. Keep immutable segments and predecessor anchors at least 12 months in KSA, longer by policy or hold.

Sign deterministic CBOR checkpoint bytes with a dedicated Ed25519 key. Persist key history across rotations. Monitor anchoring lag independently. On mismatch preserve evidence, alert domestic incident responders and reconcile against the last verified WORM segment before reopening. Record login and denial, step-up, binding and membership edits, revocation, ACL, upload outcome, access, key rotation, recovery, export and Sign handoff. No payloads beyond the allowlisted schema.

## TDD & Security/Abuse Test Plan

Write failing state-machine tests, then sandbox contracts and audit verification fixtures. Use synthetic fixtures only.

- For each engine test below, at and over representative ceilings with all other limits held valid. Cover actual expanded size, truncated lazy results, nested resources, unexpected process exit, scanner outage and network/mount denial. Confirm no original, index or preview appears early.
- Race duplicate upload completion, stale lease, changed bytes, revoked ACL and queue replay. Verify one publication or none. Assert Vault never invokes the scanner or parser.
- With virtual time saturate actor, tenant, byte and job limits across replicas. Verify `Retry-After`, recovery after refill, reserved logout and fail-closed store outages.
- Golden CBOR and hash fixtures with independent verifier. Concurrent writers must produce one contiguous chain. Detect edit, deletion, reorder, fork, anchored suffix loss, stale signer and missing heartbeat. Exercise rollback, denied-read audit, Jeddah restore and predecessor-anchor retention.

## Tracing & Redacted File Logging

Use `skip_all` for reserve, scan, parse, promotion, quota and checkpoint. Emit only outcome, engine, bucketed size/time and opaque request_id, region, tenant_id, workspace_id, doc_id, actor_id, op_id when known. Daily rotating restricted JSON in `MAKTAB_LOG_DIR` on native/server, sanitized WASM console only. Keep KSA evidence domestic. Drop child stderr, dump files and arbitrary exception text. Assert no names, bytes, hashes of plaintext, IPs, cookies, OTPs, tokens, passwords, links, capabilities, assertions or key material reach any sink.

## Platform integration gates

Apply the [frozen platform constraints](../../spec/00-master-platform-spec.md) and [KSA boundary](../../spec/01-ksa-me-residency-compliance.md) in CI. Use GitHub Actions only for Rust verification across Linux, macOS, Windows, WASM, iOS and Android, including Clippy, cargo-deny, fuzz and CodeQL. Keep native logging dependencies out of WASM, including Wathaeq and Jadawel. Preserve Nosos text `c478dc8`, Rosoom rendering `85cd614` and on-demand external fonts. Keep Wathaeq tiles bounded, scans streamed and signature checks revision-aware.

Route native OAuth through verified mobile links, ephemeral desktop loopback or `dev.hamzalabs.maktab:/auth/callback`. Isolate each file activation, especially Shara2e7 and Rosoom. Keep Saudi regulated signing with a domestic DGA-licensed provider and external HSM, excluding the `cms 0.2.3` legacy RSA builder. Use approved regional infrastructure, excluding unverified Fly.io GCC and AWS Bahrain/UAE. Exercise Arabic RTL and English LTR flows, mixed bidi, both digit sets and keyboard access. These are compatibility checks, with no engine or provider changes in this story.

## Acceptance Criteria

- [ ] All five adapters enforce the stricter applicable limits. Only verified, authorized, unchanged Standard originals leave quarantine.
- [ ] Quota exhaustion, outages and duplicate jobs remain bounded and isolated. Vault cannot enter the pipeline.
- [ ] Independent verification detects anchored tampering and reports unanchored exposure. Domestic retention, remediation and restore tests pass.

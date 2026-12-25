# S05-02 · Binary WebSocket protocol, WAL compaction and offline journal

> **Changed 2026-12-25 — [live documents](../../spec/04-live-documents-history-and-agents.md).** History is never dropped. Log rows may be pruned only after they are in a verified pack. See S09-01 and S09-02.

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S05-01, regional authorization, database leases and encrypted blob storage |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a collaborator, I can close my device offline, resume on a flaky connection and recover unsent changes even after the server trims history.

**AR** <span lang="ar" dir="rtl">بصفتي مشاركًا في التحرير، أريد إغلاق جهازي دون اتصال واستئناف العمل عند ضعف الشبكة واستعادة التعديلات التي لم تُرسل حتى بعد اختصار سجل الخادم.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-protocol/src/collab/{frame,control,limits}.rs` and `tests/wire_vectors.rs`.
- `crates/maktab-server/src/collab/{socket,room,admission,wal,compactor,checkpoint}.rs` and `crates/maktab-server/migrations/*_collab_log.sql`.
- `crates/maktab-sdk/src/collab/{sync,recovery}.rs`, `src/journal/{sqlite,indexed_db,opfs}.rs` and `crates/maktab-wasm/src/collab_worker.rs`.
- `crates/maktab-server/tests/{room_races,crash_replay}.rs`, `crates/maktab-sdk/tests/offline.rs` and `fuzz/fuzz_targets/collab_frame.rs`.

## Concrete Technical Design

### 1. Implement the shared codec

One binary WebSocket message carries one frame. Negotiate `maktab.collab.v1` over TLS at the workspace home host, one document per socket. Integer fields are unsigned big-endian, UUIDs are 16 network-order octets. Decode slices explicitly, never transmute a Rust struct.

| Offset | Bytes | Meaning |
|---:|---:|---|
| 0 | 2 | magic `4d 4b` (MK) |
| 2 | 1 | version 1 |
| 3 | 1 | kind below |
| 4 | 2 | flags, zero in v1 |
| 6 | 2 | header length 36 (`00 24`) |
| 8 | 16 | doc_id matching the route |
| 24 | 4 | epoch, 0 for initial discovery only |
| 28 | 4 | stream sequence, monotone per connection and direction |
| 32 | 4 | payload_len excluding header |

Total 2 + 1 + 1 + 2 + 2 + 16 + 4 + 4 + 4 = **36 bytes**. Reconnect before sequence wrap. Durable sequence `lsn:u64` is a per-document application log offset, independent of transport sequence, engine counters and PostgreSQL physical WAL positions.

| Kind (hex) | Direction | Body |
|---|---|---|
| 01 HELLO | C→S | CBOR {codec, schema, peer, vector, frontier, last_lsn, generation, capabilities} |
| 02 WELCOME | S→C | CBOR {session, codec, schema, head_lsn, floor_lsn, vector, generation, limits, heartbeat_ms} |
| 03 OFFER | both | CBOR {op_id, peer, base, intent, bytes, sha256, lsn?, actor?, policy_rev} |
| 04 UPDATE | both | raw committed Loro update bytes, or raw Yrs v1 for a Yrs document |
| 05 ACK | S→C | CBOR {op_id, lsn, sha256, vector} |
| 06 NEED | both | CBOR {after_lsn, vector, reason} |
| 07 SNAPSHOT | S→C | CBOR {checkpoint_id, at_lsn, stamp, digest, size, manifest, pending_digest?} |
| 08 RESET | S→C | CBOR {reason, current_epoch, checkpoint_id, floor_lsn} |
| 09 ERROR | S→C | CBOR {op_id?, code, retryable, policy_rev?} |
| 0a PRESENCE | both | CBOR {session, tick, focus, selection?, ghost?, viewport?, following?} |
| 0b PING / 0c PONG | both | CBOR {nonce} |

Control maps use deterministic CBOR, definite lengths and unique UTF-8 keys. An OFFER reserves the **very next** sequence for exactly one UPDATE in that direction. Serialize pairs without interleaving, check length and digest before decode, discard incomplete pairs on disconnect. Only server offers assign actor and LSN. Transfer checkpoints via an authenticated same-region streaming endpoint keyed by checkpoint_id, validating size, digest, scope, codec, epoch and manifest before atomic installation. No bearer URLs in frames.

```rust
struct Header { kind: Kind, doc: Uuid, epoch: u32, seq: u32, payload_len: u32 }
enum Sync { Offline, Negotiating, CatchingUp, Sending, Live, Recovering, Revoked }
enum Admission { Commit { lsn: u64 }, Duplicate { lsn: u64 }, NeedBase, Reject(Code) }
```

Golden header for UPDATE, UUID ending 01, epoch 2, sequence 3, four body bytes (framing fixture only):

```text
4d 4b 01 04 00 00 00 24  00 00 00 00 00 00 00 00
00 00 00 00 00 00 00 01  00 00 00 02 00 00 00 03  00 00 00 04
```

Reject lengths before allocating. Start with 64 KiB controls, 4 KiB presence, 1 MiB updates, nesting depth 32 and independent expanded-operation budgets. Stream larger assets by reference. Heartbeat at 10 s, close after three misses, reconnect with jitter capped at 30 s. Shed presence before pausing writes. Disconnect lagging consumers with a resumable cursor.

### 2. Implement the room admission transaction

1. Check authenticated home host, web Origin/session or native DPoP, role, peer binding and generation. Disallow tile-only and opaque Vault rooms. HELLO negotiates the committed vector and LSN. Freeze a catch-up boundary, replay missing committed pairs in order and drain queued events. A missing range sends NEED. A stale epoch sends RESET.
2. Acquire a 15-second database-clock lease renewed every 5 seconds. Deduplicate by scoped op ID and canonical request hash including actor, peer, epoch, base, intent and raw digest. Reauthorize identical retries before returning the original ACK. Reject mismatched reuse.
3. Check known causal base, peer counter continuity and schema. Reconstruct the intent at base in a disposable fork and compare every decoded primitive including tombstones and shadowed keys. Reject unsupported proof, foreign writes or extra operations. Apply to a current-head fork and check before/after policy footprints. A pending dependency triggers NEED without committing or broadcasting. Every client ID a change writes under, in items, deleted ranges it creates or a checkpoint, must be the peer bound to the connection. A change may delete existing content of other writers, but never clocks the room head does not hold yet. The engine cannot check any of this itself: client IDs are not authenticated inside CRDT bytes.
4. Lock lease and head, recheck owner, expiry, fence, head, epoch, current membership, locks and signature guard. Retry validation if changed. Commit the raw batch, actor, receipt, counter, head and outbox together before ACK and broadcast. Restore from durable state if post-commit promotion fails.
5. Atomically store contiguous inbound rows with cursor. An ACK marks durability only. Prune a local batch after its committed echo or a verified covering snapshot. Rebuild speculative state over committed history after a denial and isolate dependent edits. Distinguish Saved on device / حُفظ على الجهاز from Synced / تمت المزامنة.

### 3. Implement storage and guarded compaction

Use `D = (tenant_id, workspace_id, doc_id)` in every primary or foreign key and each RLS policy. Bind workspace identity from authenticated context. Use immutable blob handles and authenticated encryption scoped to D, epoch, kind and sequence.

```text
rooms(D PK, home_region, codec, schema, epoch, head_lsn, floor_lsn, checkpoint_id,
      manifest_id, acl_generation, policy_rev, writer_fence)
changes(D, lsn, epoch, op_id, peer, actor, base, encrypted_intent, encrypted_raw, digest,
        policy_rev, committed_at, PK(D,lsn), UNIQUE(D,op_id))
receipts(D, op_id, actor, request_hash, epoch, lsn, ack_vector, PK(D,op_id))
checkpoints(D, checkpoint_id, epoch, at_lsn, stamp, blob, pending_blob?, manifest_id,
            digest, status, PK(D,checkpoint_id))
outbox(D, event_id, lsn, encrypted_event, dispatched_at?, PK(D,event_id))
```

Allocate `head_lsn + 1` under row lock with a conditional fence check. Retain receipts across log pruning for the retry horizon, then require snapshot reconciliation for older retries. Never reuse a document LSN across epochs. Keep durable peer high-water marks in checkpoint metadata. A trimmed op cannot be appended again under a fresh ID.

**Full compaction.** Start after 10,000 batches or 64 MiB of tail, configurable after benchmarks. Capture head H and a consistent frozen engine. Export `ExportMode::Snapshot` and `export_pending_updates()` without any intervening edit/import. Ordinary exports omit buffered remote updates. Save `Option<Vec<u8>>` atomically with the snapshot, clearing any older sidecar on None. Restore into a fresh engine, import snapshot then optional sidecar, compare stamps, pending coverage and semantic hash. The authoritative room expects None. Unexpected pending blocks publication and triggers dependency repair. A client checkpoint may legitimately contain Some. Persist local unacknowledged work independently.

Upload encrypted immutable objects, verify read-back, then compare-and-swap the pointer and floor for the captured epoch/fence, preserving rows above H. A failed CAS leaves a collectible staged blob. Archive history needed for named versions, diff, holds or recovery before pruning covered hot rows. Keep a previous verified checkpoint and sufficient tail for rollback. A corrupt checkpoint falls back to that pair or fails closed, never opens an empty room.

**Shallow transition.** Only under an explicit history-retention decision. Fence writes, drain in-flight commits, require no pending remote operations, archive a full old-epoch checkpoint plus required history and choose a valid common frontier F at or before H. Export `ExportMode::shallow_snapshot` at F and verify a fresh restore through H, including anchors, undo boundaries, preserved regions and causal floor. If any reference needs discarded history, remap and verify or abort. Atomically advance epoch and fence, publish the checkpoint and floor, then RESET every old session. A full checkpoint alone never increments the epoch. Abort before publication on any failed check.

**Reconnect and recovery.** Store per-account, region and document an encrypted committed checkpoint, sidecar, contiguous LSN, writer lease, peer counter and ordered outbox `(epoch, local_seq, op_id, base, intent, raw, digest, state)`. Native uses SQLite WAL with durable commits. Web uses one IndexedDB transaction for metadata and payload references, writing and verifying immutable OPFS objects before referencing them. Recover unreferenced files after crashes. Acknowledge local save only after storage completes. On quota exhaustion surface an unsaved state and prevent additional edits until storage recovers or an authorized copy is saved.

On startup restore the committed checkpoint, pending sidecar, contiguous remote tail and speculative local batches in that order. On epoch mismatch, preserve the old base and unsent journal as an access-controlled recovery branch before installing a new head with a fresh peer. Reconcile lost ACKs against receipts. Offer a reviewed semantic diff and reapply selected intents as new authorized operations with new IDs, or keep a permitted separate copy. **Never import pre-floor bytes into a shallow document.** Revocation closes sockets and locks or purges protected cached data per policy. No recovery path bypasses authorization. A saved document always opens with its last good content: bad waiting or stored remote changes are dropped, counted and reported (`DocumentActor::take_resync_request`), and the client then sends NEED from its current vector. Damage to the document's own checkpoint or journal is an error, never hidden.

**Genesis.** Build a genesis only from a published original. Before inserting `collab_sources`, require a link to an upload that passed scanning and was published as a version in the same workspace, checked in the same transaction. S05-01's genesis store has no such link yet and nothing outside tests calls it, so the first caller must add it.

[Loro 1.21.1 checkpoint API](https://docs.rs/loro/1.21.1/loro/struct.LoroDoc.html#method.export_pending_updates) distinguishes imported pending bytes from uncommitted local work. Keep input, checkpoint and journal transactions separate from UI event loops.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Wire.** Round-trip the 36-byte fixture on native and WASM. Fuzz truncation, length overflow, swapped endianness, duplicate keys, reserved flags, document mismatch, expired pairs, codec mismatch and out-of-budget expansion. No malformed frame reaches the log.
2. **Convergence.** Partition three replicas editing mixed bidi `تَقْرِير ٣ A1` with harakat. Reorder and duplicate committed pairs, replay an ACK loss, withhold a predecessor and reconnect. Assert equal semantic hashes, one receipt per operation, contiguous LSNs and no duplicate notification.
3. **Chaos.** Kill immediately before commit, after commit before ACK, during publication and after staging a checkpoint. Expire a lease during validation. Simulate quota failure, interrupted OPFS references, two tabs, sleep, region outage and revoked permissions. No stale writer can advance head.
4. **Compaction.** Checkpoint pending B before A, restore, deliver A and verify the next checkpoint clears the sidecar. Race an append above H. Corrupt the latest blob and verify fallback. Force a shallow cut with an offline suffix and a lost ACK. Preserve the branch, reconcile receipts and require reviewed replay.
5. **Security.** Try mismatched workspace, generation, signature and lock revisions, including extra hidden mutations. Assert zero broadcast, WAL rows and ACKs for refused changes.
6. **Foreign client IDs.** From an authenticated editor, send changes that carry another writer's client ID: as an item, as a collected or deleted range, inside an uploaded checkpoint, and mixed into an otherwise valid change. Also send a delete of clocks nobody has written yet. Assert each is refused with zero broadcast, WAL rows and ACKs, and that the named writer's next edit still commits and reaches every client.
7. **Genesis source.** Try genesis from a file that is still in quarantine, was rejected, was never uploaded, or belongs to another workspace. Assert no genesis, manifest or source row remains.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Span `ws.negotiate`, `room.validate`, `wal.commit`, `journal.flush`, `snapshot.verify`, `epoch.reset` and `recovery.branch`. Record epoch, fence, LSN, frame kind, byte count, pending age, queue depth and retry reason. Alert on cursor gaps and checkpoint failures. Never log payloads, headers containing credentials, URLs or local filenames.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] Native and web codecs agree byte-for-byte. ACK is emitted only after a durable transaction.
- [ ] Reconnect after crash, duplication and lease loss produces exactly one accepted operation and a contiguous committed mirror.
- [ ] Verified full compaction preserves the active epoch, tail and pending sidecar. Shallow cuts force epoch transition and safe recovery.
- [ ] SQLite WAL and IndexedDB/OPFS survive restart. Unacknowledged edits remain recoverable under current access policy.
- [ ] Cross-region fallback, revoked writes and mixed codecs are denied.
- [ ] A change containing another writer's client ID, in items, deleted ranges or a checkpoint, or deleting clocks the room does not hold, is refused with nothing logged or broadcast.
- [ ] Genesis requires a published original in the same workspace. A file that did not pass scanning can never become a collaborative document.
- [ ] English LTR and Arabic RTL labels, errors and shortcuts are accessible across web, desktop and mobile. CI and log-redaction tests pass.

### Platform gates inherited from the master spec

Apply these eight checks to this change and its integration fixtures. Keep unrelated platform work in the owning epic.

1. Route Saudi regulated signing to domestic DGA-licensed infrastructure and Nafath. No foreign AATL substitution.
2. Open files separately in Shara2e7 and Rosoom. A second positional path can overwrite a file.
3. Keep signing keys with external custodians. Exclude the `cms 0.2.3` private-key builder pulling `rsa ^0.9.6` (RUSTSEC-2023-0071).
4. Use the approved CranL regional deployment or approved enterprise OCI/GCP/Azure placement. Exclude Fly.io GCC and unverified AWS Bahrain/UAE. Keep `me-ksa` data, Redis, backups, keys and logs in KSA, with Riyadh primary, Jeddah DR and domestic S3.
5. Gate the `tracing-appender 0.2.6` dependency itself off wasm32 in Wathaeq and Jadawel to exclude `symlink 0.1.0`.
6. Pin `nosos-text@c478dc8` and `rosoom-render@85cd614` consistently. Fetch versioned fonts on demand and keep the TTF bundle out of WASM.
7. Use RFC 8252 verified Universal Links/App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never deliver OAuth tokens to `maktab://`.
8. Require bounded PDF tiles, streaming scan assembly and revision-aware cryptographic verification on mobile. A signature summary alone cannot authorize edits.

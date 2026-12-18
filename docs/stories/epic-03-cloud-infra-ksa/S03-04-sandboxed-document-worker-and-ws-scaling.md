# S03-04 — Sandboxed document processing and stateful WebSocket scaling

## Metadata

| Epic | Priority | Owner | Estimate | Dependencies |
|---|---|---|---|---|
| 3 · Cloud infrastructure | P0 | Runtime, collaboration and SRE | 7–10 engineering days | S00-02/03, S03-02 regional images and PostgreSQL, S03-03 policy for production |

**Status** Implementation plan. [Design](../../system-design/03-cloud-infra-ksa-system-design.md) · [Collaboration](../../spec/02-collab-and-docusign-parity.md)

## User/Ops Story

As an editor I can keep working when a preview fails or my room changes servers. As an operator I can add room capacity without allowing two writers or giving an untrusted document access to tenant services.

## Affected Files/Configs

- `deploy/cranl/{Dockerfile.supervisor,Dockerfile.parser,sandbox/policy.json,planes/me.toml}`
- `crates/maktab-server/src/{jobs/{claim,supervisor}.rs,bin/doc-parser.rs,rooms/{router,lease,actor,presence}.rs}`
- `crates/maktab-server/migrations/0004_room_leases.sql`, `tests/{sandbox,room_failover,ws_load}/`, `.github/workflows/room-chaos.yml`

## Concrete Technical Design

### Worker isolation

Keep the supervisor in a separate regional application with private queue access. The job row holds an opaque ID, workspace, original version, operation, limits profile, generation, attempt and idempotency key. Claim with a short transaction using `FOR UPDATE SKIP LOCKED` and an expiring attempt token. Store no inline document or user-supplied destination. Verify immutable region, access, job type and generation. Resolve only scoped keys via the validated `BlobStore`. Saudi jobs use Riyadh KSA S3 and KMS only. Never route Vault ciphertext to a parser.

```dockerfile
# Dockerfile.parser, a separate immutable job image
FROM scratch
COPY --chown=65532:65532 dist/doc-parser /doc-parser
COPY --chown=65532:65532 dist/fonts/ /fonts/
USER 65532:65532
ENTRYPOINT ["/doc-parser"]
```

Use a verified statically linked parser and a read-only subset of pinned external fonts. Build the supervisor from a digest-pinned CA-equipped runtime with only the supervisor binary. Pin both image digests independently. Images alone cannot enforce sandboxing.

```toml
# Maktab launcher policy, verified against the runtime before readiness
[sandbox]
memory_bytes = 536870912
cpu_quota_us = 100000
cpu_period_us = 100000
pids = 32
wall_seconds = 30
scratch_bytes = 134217728
max_output_bytes = 67108864
network = "none"
concurrency = 1
```

1. Use an isolated runtime or broker that accepts only this fixed profile, with a fresh network namespace, no network interfaces to services, no inherited sockets, no secrets, no host mounts, read-only root, no capabilities, no-new-privileges, disabled core dumps and a tested syscall allowlist. No privileged container or host Docker socket. Enforce cgroup v2 memory, no swap, 1 vCPU, PID cap and tmpfs charged to the 512 MiB limit. Verify actual controls with a canary. If unavailable on CranL, disable processing or use an attested in-country isolated pool.
2. Stream bounded decrypted input through anonymous pipes and validate typed output before publishing. Apply the stricter of platform and engine budgets for compressed expansion, nesting, page count, image pixels, cell count, time and memory across Wathaeq, Nosos, Jadawel, Shara2e7 and Rosoom. Disable external resources, macros and formula execution in imports. Enforce tiled PDF rendering and streaming page assembly. Preserve original, CRDT state, manifest and native projection separately.
3. On timeout or limit kill the entire job group, wipe scratch and discard partial output. Do not retry deterministic format/limit failures. Allow two jittered retries for transient infrastructure faults. Stage valid output with a unique immutable key. Recheck attempt, ACL, home, generation and input version at atomic pointer publication. Stale output remains unreachable for cleanup. Expose bilingual retry or unsupported-format states.

### Room routing and concurrency

One Ryzen 9 API/WS app starts with 4 vCPU and 4 GB DDR5 per [CranL's Pro sizing](https://docs.cranl.com/platform/applications.html). Check ≥3,800 MiB actual limit. Set a 3,200 MiB working budget split into 768 base, 1,536 room state, 512 socket queues and 384 transient MiB. Reject new work at the first reached byte or count cap. Begin with 256 active rooms, 64 peers per room, 2,048 sockets and 256 KiB queued per socket. Account for actual room sizes and evict idle persisted actors before admitting more. Cap API DB pool at 20 per node and reserve five operational slots plus job pools.

1. Upgrade only after regional host, Origin, session/proof, role and workspace validation. Require `maktab.collab.v1` and validate its 36-byte header, declared length, version and document epoch before allocation. Use 10 s pings and reconnect after three missed pongs. Validate permissions and spreadsheet range locks on each mutation.
2. Hash `(home_region, workspace_id, doc_id, node_id)` with a stable length-delimited encoding. Highest score among ready nodes wins with node ID tie-break. Consult existing lease first. A regional ingress forwards internally to the current owner over authenticated transport, at most once. Refresh membership on disagreement, otherwise close with retry jitter. No foreign forwarding. Hashing nominates an owner. PostgreSQL grants authority.
3. Use a durable row keyed by `(workspace_id, doc_id)` with `owner_instance` (fresh boot UUID), `fence bigint` and `expires_at`. Insert fence 1 on first acquisition. Atomically replace only expired or released rows, incrementing fence. Never delete the counter. Renew every 5 s for 15 s on matching live owner and fence using database time. On renewal failure pause writes and resync. Take locks in consistent lease, document and authorization order.

```sql
-- Begin an append or snapshot head-swap transaction. Zero rows aborts it.
SELECT fence FROM room_lease
 WHERE workspace_id = $1 AND doc_id = $2 AND owner_instance = $3
   AND fence = $4 AND expires_at > clock_timestamp()
 FOR UPDATE;
-- Recheck ACL, document epoch and operation identity under locks.
-- Allocate sequence, append durable operation and outbox, then commit.
```

4. Bound transaction time below renewal interval. Deduplicate by workspace, document, peer and operation ID, compare payload digest on duplicate and return the original sequence only for an exact match. Publish and ACK after durable commit. Scope broadcasts by fence, discard stale publishers and use server sequence gaps to request replay. Recover a new actor from authenticated snapshot and committed tail. Pin Loro 1.21.1 behind the agreed engine trait with the S00-03 validated Yrs option. Preserve offline outboxes and branch stale document epochs. A node change alone never changes the document epoch.
5. Redis or NATS carries only ephemeral, authorized regional presence with a 30 s TTL. Coalesce cursor/drag events at 15–20 Hz. Drop presence first, disconnect slow consumers for durable replay before queue overflow. No document content on the bus. Drain by removing readiness, finishing transactions, persisting checkpoint and conditionally releasing lease before reconnect.
6. Scale out after five minutes of ≥70% CPU, ≥80% working memory or p95 durable ACK ≥150 ms. Verify database and plan headroom first. A hot room stays single-writer. Throttle admission and coalesce fan-out if one room saturates. Roll back by draining the new node under the same lease protocol.

## TDD & Chaos/DR Test Plan

| Red test or fault | Expected evidence |
|---|---|
| Five-engine good corpus, unsupported features and limits | Byte-identical unchanged export, preserved manifest, bounded RSS and no output on rejected jobs. |
| Synthetic network, filesystem and resource-limit probes | No DNS, metadata, DB, credentials or host access. Kill at cap, no lingering processes, clean next job. |
| Revoke or replace input mid-render, retry after crash | Zero stale publication. At most one committed output per operation. |
| Pause node A beyond 15 s, acquire on B, then resume A | Old fence cannot append, publish a snapshot or overwrite B. Replay yields one sequence per acknowledged operation. |
| Crash after commit before ACK, kill Redis, partition DB | Retry returns original sequence, cursors expire, DB outage emits no speculative ACK. Offline merge converges. |
| Ten-minute idle/burst proxy test and 30-minute load ramp | Zero missing durable frames after replay. Record memory, p95, queue bounds, fencing and scale trigger. Lower caps if measurements demand. |
| Restore Jeddah behind closed ingress | Fence original plane, invalidate old boot identities, restore snapshot and tail, empty presence, verify deterministic state before opening. |

### Shared release checks

Start with failing tests. Run Rust checks only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzz and CodeQL. Use synthetic fixtures and keep Saudi drill evidence domestic. Check Arabic RTL with mixed digits and harakat plus English LTR for all user-facing states.

Require all eight platform checks in the release manifest. Enforce DGA domestic trust for regulated Saudi signing, isolated single-file Shara2e7/Rosoom activation, external signing without the `cms 0.2.3` vulnerable RSA builder, no Fly GCC or unverified AWS Bahrain/UAE, native-only `tracing-appender` dependency in Wathaeq/Jadawel, Nosos `c478dc8` and Rosoom `85cd614` pins with external fonts, RFC 8252 verified links/loopback or `dev.hamzalabs.maktab:/auth/callback`, and Wathaeq bounded tiles, streaming scans and revision-aware signature checks.

## Tracing & File Logging

Trace `job.claim`, `sandbox.exit`, `room.acquire`, `room.append` and `room.replay`. Record reason enums, memory high-water marks, fence rejection counts, lease age and ACK latency. Supervisor consumes bounded typed status only, never raw parser stdout/stderr. Use `tracing` with `request_id`, `region` and applicable regional opaque `tenant_id`, `workspace_id`, `doc_id`, `actor_id` and `op_id`. Native processes write encrypted-volume JSON files under `MAKTAB_LOG_DIR`, mode 0600, rotating daily or at 64 MiB with seven-day diagnostic retention. Keep Saudi files and alerts in KSA. Exclude PII, IPs, paths, plaintext, credentials, passwords, OTPs, tokens, capabilities and Vault keys. Test redaction with canaries, rotation and full disk. Keep mandatory audit events separately hash-chained and immutable for at least 12 months under approved retention. Block audited changes if evidence cannot be durably recorded.

## Acceptance Criteria

- [ ] A real isolated child proves 512 MiB, 1 vCPU, no network, safe cleanup and no secret inheritance. Unsupported runtimes refuse jobs.
- [ ] Split-brain, duplicate, revocation, drain, slow peer and restore tests show no stale writes or lost acknowledged edits within the active database.
- [ ] Synthetic load report documents measured caps, scale decision and one-room saturation response.
- [ ] Saudi processing, presence and diagnostic evidence stay domestic. Shared checks pass.

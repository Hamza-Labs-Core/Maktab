# S03-01 — Cloudflare static shell and revocable EU/US R2 gateway

## Metadata

| Epic | Priority | Owner | Estimate | Dependencies |
|---|---|---|---|---|
| 3 · Cloud infrastructure | P0 | Edge and Drive | 4–6 engineering days | S00-01/02, regional grant contract with S03-02. Use a fake authorizer until integrated. |

**Status** Implementation plan. [Design](../../system-design/03-cloud-infra-ksa-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Sharing](../../spec/02-collab-and-docusign-parity.md)

## User/Ops Story

As a visitor I can choose my region without identifying myself. As a Drive owner I can revoke a link and know that every subsequent authorization fails, even when a recipient retained a grant or resumes a large download.

## Affected Files/Configs

- `workers/edge-gateway/{wrangler.shell.toml,wrangler.eu.toml,wrangler.us.toml,src/shell.ts,src/blob.ts,src/grant.ts}`
- `crates/maktab-web/src/region_picker.rs`, `crates/maktab-server/src/drive/{grants.rs,authorize_blob.rs}`, `crates/maktab-sdk/src/drive/chunks.rs`
- `workers/edge-gateway/tests/{routes,revocation,stream}.test.ts`, `.github/workflows/edge.yml`

## Concrete Technical Design

### Separate deployments

Render three explicit [Wrangler configurations](https://developers.cloudflare.com/workers/static-assets/binding/). The following are separate files. Pin a tested compatibility date and lockfile. Disable preview URLs, workers.dev, request logging and body capture for all three.

```toml
# wrangler.shell.toml
name = "maktab-shell"
main = "src/shell.ts"
compatibility_date = "2026-01-01"
workers_dev = false
preview_urls = false
routes = [{ pattern = "app.maktab.hamzalabs.dev", custom_domain = true }]
[assets]
directory = "../../crates/maktab-web/dist/public"
binding = "ASSETS"
run_worker_first = true
```

```toml
# wrangler.eu.toml
name = "maktab-blobs-eu"
main = "src/blob.ts"
compatibility_date = "2026-01-01"
workers_dev = false
preview_urls = false
routes = [{ pattern = "blobs.eu.maktab.hamzalabs.dev", custom_domain = true }]
[vars]
REGION = "eu"
AUTH_ORIGIN = "https://eu.maktab.hamzalabs.dev"
[[r2_buckets]]
binding = "BLOBS"
bucket_name = "maktab-eu-private"
jurisdiction = "eu"
```

Generate US with `us` in every regional field, independent keys and bucket. Verify actual [R2 jurisdiction](https://developers.cloudflare.com/r2/reference/data-location/) on creation and binding, never infer from a placement hint. Remove public bucket domains and all direct client credentials. No ME, AE, wildcard, API or shared fallback route. Dedicated deployment principals cannot bind the other region.

1. Serve only GET/HEAD of manifest-listed anonymous assets and picker HTML. Reject queries, unknown paths, credentials and noncanonical hosts without reflecting input. Apply CSP with self-only assets and no external connections, no-referrer, nosniff and no Set-Cookie. Hash and cache immutable assets for one year. Revalidate HTML. Use direct fixed links to `me.`, `eu.` and `us.` with Arabic/English keyboard labels. Keep AE disabled. No tracking, storage, login callback, geolocation or service-worker interception. Regional web hosts serve their own signed bundle.
2. A client authenticates to the regional API using its host-only session or DPoP-bound token. Under forced RLS resolve the share, expiry, role and allowed representation. Return a signed 30 s grant carrying issuer, gateway audience, region, opaque workspace/object version, representation, method, exact byte interval, generation, proof thumbprint, expiry and unique ID. Use headers only. Never send regional cookies, master keys or raw link capabilities to the gateway.
3. Worker checks host, algorithm, key ID, signature, time, proof, method and single aligned range (≤4 MiB). Reject multi-range and arbitrary keys. CORS permits only its own regional web origin, explicit headers and methods. OPTIONS reveals no object state. Allow native clients with valid proof. Call a fixed authenticated `POST /internal/blob/authorize` with grant and proof, no redirects and a 2 s deadline. The API locks the relevant authorization row, rechecks current ACL, expiry and generation on the primary, consumes the nonce and permits one outstanding chunk per grant. Revoke locks the same row and increments generation atomically. No cached allows. Deny on partition or replay.
4. Derive the exact immutable key from the authorization response. Stream ciphertext from the binding, with correct 206/Content-Range and `private, no-store`. The SDK authenticates whole chunks before slicing. For view-only, supply only server-watermarked tiles and no original key. HEAD follows identical authorization. Upload to unique staged keys with enforced size/hash, reauthorize finalization and atomically publish after verification. Expire abandoned parts. Return generic denials and retryable 503 on authority outage. Revoke blocks subsequent checks immediately. Already released bytes or an authorized in-flight chunk cannot be withdrawn.
5. Deploy deny-first gateway, canary one synthetic bucket per region, then enable grant issuance. Roll back by disabling issuance and denying access until the previous compatible verifier is restored. Keep private storage closed. Track [R2 pricing](https://developers.cloudflare.com/r2/pricing/) separately from Worker and authorization costs. Only R2 internet egress is budgeted at $0.

## TDD & Chaos/DR Test Plan

| Write failing test first | Required outcome |
|---|---|
| Route inventory and bilingual picker golden | Exactly three hosts. No global user state, query reflection, share/sign callback, cross-region binding or blob traffic for ME. |
| Fake clock and signed grant table | Reject expired, wrong region, reused proof, method swap, changed range/version, oversized body and original requested by viewer before R2 access. |
| Barrier around revocation commit | An earlier chunk may finish. Every later HEAD, GET, part and publish fails with zero storage calls, even at another edge location. |
| Kill authorizer, rotate key, lose bucket, restore older DB | No direct URL fallback. Reconcile revocation ledger and rotate grant epoch before reopening. Retry with fresh grant only. |
| Stream 64 MiB as 16 chunks | Verify digest, bounded buffering, correct retries and zero object bytes in API authorization requests or responses. |

### Shared release checks

Start with failing tests. Run Rust checks only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzz and CodeQL. Use synthetic fixtures and keep Saudi drill evidence domestic. Check Arabic RTL with mixed digits and harakat plus English LTR for all user-facing states.

Require all eight platform checks in the release manifest. Enforce DGA domestic trust for regulated Saudi signing, isolated single-file Shara2e7/Rosoom activation, external signing without the `cms 0.2.3` vulnerable RSA builder, no Fly GCC or unverified AWS Bahrain/UAE, native-only `tracing-appender` dependency in Wathaeq/Jadawel, Nosos `c478dc8` and Rosoom `85cd614` pins with external fonts, RFC 8252 verified links/loopback or `dev.hamzalabs.maktab:/auth/callback`, and Wathaeq bounded tiles, streaming scans and revision-aware signature checks.

## Tracing & File Logging

Cloudflare has no persistent application file sink here. Keep shell stateless, disable Worker request logs and send only opaque decision IDs to the matching regional API. Count grants, denials by reason, decision latency, chunks and bytes without object labels. Use `tracing` with `request_id`, `region` and applicable regional opaque `tenant_id`, `workspace_id`, `doc_id`, `actor_id` and `op_id`. Native processes write encrypted-volume JSON files under `MAKTAB_LOG_DIR`, mode 0600, rotating daily or at 64 MiB with seven-day diagnostic retention. Keep Saudi files and alerts in KSA. Exclude PII, IPs, paths, plaintext, credentials, passwords, OTPs, tokens, capabilities and Vault keys. Test redaction with canaries, rotation and full disk. Keep mandatory audit events separately hash-chained and immutable for at least 12 months under approved retention. Block audited changes if evidence cannot be durably recorded.

## Acceptance Criteria

- [ ] Exact-host route and binding inventory passes for both languages and both R2 jurisdictions. ME has no Worker data route.
- [ ] Revocation race, replay and outage tests pass for reads, HEAD, range and upload completion.
- [ ] A synthetic transfer proves client ↔ Worker ↔ R2 streaming without a CranL body hop. Viewer cannot obtain source bytes.
- [ ] Rollback, redaction, cost counters and all shared release checks pass.

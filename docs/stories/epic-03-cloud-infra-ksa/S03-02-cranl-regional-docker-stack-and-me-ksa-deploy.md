# S03-02 — Regional Docker stack and Saudi deployment on CranL

## Metadata

| Epic | Priority | Owner | Estimate | Dependencies |
|---|---|---|---|---|
| 3 · Cloud infrastructure | P0 | Platform and SRE | 5–7 engineering days | S00-02/03/04. S03-01 for EU/US integration. S03-03/04 before production traffic. |

**Status** Implementation plan. [Design](../../system-design/03-cloud-infra-ksa-system-design.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md)

## User/Ops Story

As the regional operator I can deploy one version of the Rust server to Riyadh, Frankfurt and US East without sharing state, secrets or failover paths. A user opening a Saudi link always reaches Saudi services directly.

## Affected Files/Configs

- `deploy/cranl/{Dockerfile.api,Dockerfile.supervisor,planes/{me,eu,us}.toml,provision.sh,rollout.sh}`
- `crates/maktab-server/src/{config/plane.rs,storage/{mod,ksa_s3,r2}.rs,http/region.rs,health.rs}`
- `crates/maktab-server/migrations/0003_region.sql`, `crates/maktab-server/tests/plane.rs`, `.github/workflows/regional-images.yml`

## Concrete Technical Design

### Render one immutable plan per region

This is Maktab deployment input. Translate into verified CranL operations, never pass arbitrary TOML to the provider. Resolve opaque references from a signed, domestic resource inventory. A missing reference fails admission.

```toml
home_region = "me-ksa"
host = "me.maktab.hamzalabs.dev"
region = "riyadh-1"
dr_region = "jeddah-1"
api_port = 8080
db_ref = "me-pg"
redis_ref = "me-presence"
blob_driver = "ksa-s3"
blob_ref = "me-primary"
backup_ref = "me-dr"
kms_ref = "me-wrap"
log_ref = "me-logs"
identity = "ksa-pinned"
```

EU maps `eu.maktab.hamzalabs.dev` to `germany-1` and US maps `us.maktab.hamzalabs.dev` to `us-east-1`. Both use private jurisdiction-matched R2 and separate `blobs.{region}.maktab.hamzalabs.dev` gateways with independent signing and service keys. Each has a local PostgreSQL, Redis, supervisor and approved backup target. No `ae` provisioning. Bind each project and deployment credential to one plane.

### Bootstrap without accidental resource replacement

```sh
# Future provisioning steps for missing resources only
cranl call list_regions
cranl call create_database --region riyadh-1 --name maktab-me-pg --type postgresql
# Protect and read back the recorded PG resource before proceeding.
cranl call create_database --region riyadh-1 --name maktab-me-presence --type redis
# Protect and read back Redis too.
```

Check [regional eligibility](https://docs.cranl.com/cli/regions.html) and reconcile exact project, type, region and immutable IDs before creation. After each create, persist ID directly into the regional inventory, invoke [`protect_database`](https://docs.cranl.com/api/reference/databases.html) via `POST /databases/{database_id}/protect` and require confirmation. Never emit connection strings or retry ambiguous creates blindly. Disable external DB access, keep dashboard MFA and dual approval. Dashboard and `cranl db delete` are [permanent deletion paths](https://docs.cranl.com/platform/databases.html). Never invoke either during rollout, teardown or rollback.

Preflight [subscription](https://docs.cranl.com/platform/billing.html) and [application limits](https://docs.cranl.com/platform/applications.html). Three stacks with API, supervisor, backup app, PostgreSQL and Redis each use 9 apps and 15 combined slots. Pro $9.99/month allows one bucket. Choose Enterprise $14.99/month with up to five buckets or an independently priced domestic store for two KSA cities. Verify actual plan and reserve standby/canary capacity. Alert at 80% of forecast or quota, halt optional provisioning at 100%. Cost separately for storage, backup, keys, Workers and traffic.

### Images, data contracts and rollout

```dockerfile
# Dockerfile.api, build context contains only verified CI artifacts
ARG RUNTIME_IMAGE
FROM ${RUNTIME_IMAGE}
COPY --chown=65532:65532 dist/maktab-server /app/api
COPY --chown=65532:65532 dist/public/ /app/public/
USER 65532:65532
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["/app/api"]
```

Require digest-pinned CA-equipped runtime, compatible architecture and libraries, lockfile, SBOM and signed artifact manifest. Select CranL Dockerfile build with a minimal verified context, verify resulting image and disable automatic unreviewed deployment. Use a separate supervisor image without a public listener and backup app with Bash/PostgreSQL utilities. Inject service-specific references at runtime. No secrets in layers, preview deployments or build logs.

```rust
// Proposed internal interface. Only policy validation can construct VerifiedPlane.
trait BlobStore: Send + Sync {
    fn open(&self, key: ScopedVersion, range: ChunkRange) -> ReadFuture<'_>;
    fn stage(&self, key: ScopedVersion, body: CipherStream) -> StageFuture<'_>;
}
fn store(p: VerifiedPlane) -> Result<Box<dyn BlobStore>, ConfigError> {
    match p {
        VerifiedPlane::MeKsa(local) => KsaS3::boxed(local),
        VerifiedPlane::Eu(eu) => R2::boxed(eu),
        VerifiedPlane::Us(us) => R2::boxed(us),
    }
}
```

Make fields private, validate all dependencies before constructing clients and reject unknown enum values. `ScopedVersion` contains workspace HMAC address, representation and immutable version. Encrypt with AES-256-GCM per object, regional KEK, unique chunk nonces and authenticated context. Write immutable stage then commit metadata and outbox together. Use local API streaming for ME and gateway grants for EU/US client traffic. Vault remains opaque.

1. Require a KSA-only path for `me.` including TLS 1.3 termination and logs. [Default CranL domains](https://docs.cranl.com/platform/domains-ssl.html) use CDN delivery. Require direct origin evidence, DNS-only regional records, host/SNI enforcement and no foreign proxy. If unavailable, exercise the domestic enterprise target instead. Reject default-domain requests. Check `/livez` for process life and private `/readyz` for policy, keys, migration compatibility and critical dependencies.
2. Bind Host, issuer, audience, workspace and region. Set immutable `home_region` via insert policy and reject updates with a trigger. Force RLS with transaction-local context and composite workspace FKs. Use separate non-owner roles, TLS database connections, 20 API connections per node and five operational slots plus job pools. Scope Redis to disposable presence.
3. Serve direct `/s/:token`, `/sign/:env`, API and WS with private no-store and host-only Secure, HttpOnly, SameSite=Lax, Path=/ `__Host-maktab_session`. Enforce Origin and DPoP on applicable requests. Default consumer SSO integrates `auth.hamzalabs.dev` ES256/PKCE with disclosure of external identity handling. Strict tenants require domestic OIDC/SAML/Nafath with no external fallback.
4. Migrate additively once under an advisory lock. Deploy by verified digest behind closed ingress. Smoke test health, Arabic search, local upload, authorization and WS. Canary 5% for 10 minutes. Roll back on any residency failure or sustained 5xx >1% for two minutes, drain sockets and revert routing to the prior admitted image. Keep the old schema readable. A residency failure closes ingress until revalidated.

## TDD & Chaos/DR Test Plan

- Red first with a fake provider. Simulate lost create response, wrong region, unprotected DB, public endpoint and insufficient buckets. Assert idempotent reconciliation or refusal without destructive operations.
- Run all three rendered plans through host, issuer and workspace mismatch tests. Reuse pooled connections across tenants. Verify no cross-tenant reads, no mutable home location and no Saudi R2 initialization.
- Inject failed migration, invalid digest, unavailable KMS, foreign TLS hop and DNS drift. Verify no readiness and no regional fallback. Drop Redis and verify durable edits survive without presence.
- Test the S00-03 ten-minute idle/burst WS run with ten-second pings. Drain the canary, reconnect and replay. Rehearse Jeddah restoration from encrypted synthetic fixtures before public DNS activation.

### Shared release checks

Start with failing tests. Run Rust checks only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzz and CodeQL. Use synthetic fixtures and keep Saudi drill evidence domestic. Check Arabic RTL with mixed digits and harakat plus English LTR for all user-facing states.

Require all eight platform checks in the release manifest. Enforce DGA domestic trust for regulated Saudi signing, isolated single-file Shara2e7/Rosoom activation, external signing without the `cms 0.2.3` vulnerable RSA builder, no Fly GCC or unverified AWS Bahrain/UAE, native-only `tracing-appender` dependency in Wathaeq/Jadawel, Nosos `c478dc8` and Rosoom `85cd614` pins with external fonts, RFC 8252 verified links/loopback or `dev.hamzalabs.maktab:/auth/callback`, and Wathaeq bounded tiles, streaming scans and revision-aware signature checks.

## Tracing & File Logging

Trace `plane.admit`, `deploy.canary`, `storage.stage` and `ws.drain` with digest, coarse status and latency only. Disable default proxy URL logging and provider output containing connection details. Use `tracing` with `request_id`, `region` and applicable regional opaque `tenant_id`, `workspace_id`, `doc_id`, `actor_id` and `op_id`. Native processes write encrypted-volume JSON files under `MAKTAB_LOG_DIR`, mode 0600, rotating daily or at 64 MiB with seven-day diagnostic retention. Keep Saudi files and alerts in KSA. Exclude PII, IPs, paths, plaintext, credentials, passwords, OTPs, tokens, capabilities and Vault keys. Test redaction with canaries, rotation and full disk. Keep mandatory audit events separately hash-chained and immutable for at least 12 months under approved retention. Block audited changes if evidence cannot be durably recorded.

## Acceptance Criteria

- [ ] Three disjoint plans render and repeat safely. Recorded IDs, region and protection are verified before deployment.
- [ ] A KSA-only synthetic request trace covers ingress, database, S3, KMS and logs. Unproven location blocks release.
- [ ] Region, RLS, cookie, WS drain, backup restore and canary rollback tests pass without data replacement.
- [ ] Resource report includes canary headroom, two-city storage and additional fees. Shared release checks are green.

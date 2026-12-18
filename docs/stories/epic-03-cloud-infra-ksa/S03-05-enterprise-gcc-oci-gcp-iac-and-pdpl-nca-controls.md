# S03-05 — Enterprise Saudi infrastructure as code and GCC control evidence

## Metadata

| Epic | Priority | Owner | Estimate | Dependencies |
|---|---|---|---|---|
| 3 · Cloud infrastructure | P0 before regulated onboarding | Platform, security, privacy and Saudi counsel | 8–12 engineering days excluding procurement, licensing and assessment | S03-02 image contracts, S03-03 recovery contract, S03-04 isolation tests, S00-03 trust-provider trial |

**Status** Implementation plan. [Design](../../system-design/03-cloud-infra-ksa-system-design.md) · [Saudi controls](../../spec/01-ksa-me-residency-compliance.md) · [Sign](../../spec/02-collab-and-docusign-parity.md)

## User/Ops Story

As a regulated Saudi customer I can require in-country identity, processing, evidence and recovery and inspect the controls before onboarding. As an operator I can move the same application from CranL to approved Saudi infrastructure without changing workspace identities or breaking signed agreements.

## Affected Files/Configs

- `deploy/enterprise-gcc/terraform/{modules/{network,postgres,objects,keys,audit,recovery},oci-ksa,gcp-ksa,ae-disabled}/`
- `deploy/enterprise-gcc/{helm/maktab/{templates,values-me.yaml},policy/{residency,controls}.rego,runbooks/{cutover,breach,dr}.md}`
- `crates/maktab-server/src/{storage/{oci,gcs}.rs,identity/sovereign.rs,sign/trust_policy.rs}`
- `tests/enterprise/{plane_contract,sign_evidence,migration}/`, `.github/workflows/enterprise-plan.yml`

## Concrete Technical Design

### Map each capability one-to-one

Use identical signed API, supervisor, parser and backup images, same wire protocol, PostgreSQL schema, deployment fences, service identities by role and immutable `home_region=me-ksa`. Freeze image digests and configuration schema before migration. Substitute providers behind tested adapters.

| Contract | OCI Saudi | GCP Saudi |
|---|---|---|
| Private ingress and compute | Regional load balancer, private OKE or compute in `me-riyadh-1` | Verified regional load balancer and private GKE or compute in `me-central2`, Dammam |
| PostgreSQL, Arabic FTS and ephemeral presence | Qualified regional PostgreSQL and Redis/NATS, dedicated VMs when managed controls are insufficient | Same contract on qualified regional managed services or dedicated VMs |
| Private `BlobStore` and retention | Riyadh Object Storage via tested S3 compatibility or native adapter, independent Jeddah retention | Single-region Dammam GCS via native adapter, separate approved Jeddah object target |
| Key custody and evidence | Domestic Vault/HSM and immutable audit store with independently recoverable Jeddah envelopes | Regional KMS/HSM and domestic logs after verification, independent domestic DR wrapping |
| City failure | Warm `me-jeddah-1` stack, physical standby and object journal | Contracted Saudi Jeddah standby such as OCI, private domestic route and continuous replication. No foreign default secondary. |

Confirm [OCI region identifiers](https://docs.oracle.com/en-us/iaas/Content/General/Concepts/regions.htm) and [Dammam access requirements](https://docs.cloud.google.com/docs/dammam-region-access). Verify individual service availability, administrative access, backup defaults, support path, key operations and physical routes. Require written evidence before apply. A Dammam multi-zone deployment alone fails the Jeddah requirement. Keep future `ae.maktab.hamzalabs.dev` disabled in separate accounts and state pending Azure UAE North or OCI Dubai/Abu Dhabi, TDRA, UAE Pass and UAE-local DR review.

### Terraform, Helm and deployment controls

```hcl
# Proposed root module interface. Provider adapters resolve signed inventory IDs.
module "saudi_plane" {
  source          = "../modules/plane"
  home_region     = "me-ksa"
  host            = "me.maktab.hamzalabs.dev"
  primary_site    = var.primary_site
  recovery_site   = "me-jeddah-1"
  identity_mode   = "ksa-pinned"
  inventory_hash  = var.approved_inventory_hash
  public_buckets  = false
  foreign_egress  = false
}
```

```yaml
# Proposed values-me.yaml
region: me-ksa
identity:
  allowGlobalFallback: false
ingress:
  host: me.maktab.hamzalabs.dev
  tlsMinimum: "1.3"
parser:
  resources:
    limits: {cpu: "1", memory: 512Mi}
  automountServiceAccountToken: false
  networkPolicy: deny-all
```

1. Pin providers and chart dependencies. Separate accounts, encrypted locked domestic Terraform state, local mirrors and deployment identities by site. Keep credentials, plan outputs, secrets, traces and sensitive cluster metadata out of external CI. GitHub Actions evaluates synthetic plans. A domestic runner verifies signed release, live policy and drift, then applies the reviewed plan digest with two operators. Prevent destruction of keys, evidence, state and databases. Require a distinct decommission procedure.
2. Enforce default-deny VPC and namespace policies, private DB/storage endpoints, workload identity, least privilege and just-in-time MFA administration. Reject internet egress by default, unsigned images, public access, global logging, foreign replicas and unknown locations in plan JSON and rendered Kubernetes resources. Recheck at admission and runtime. Disable unqualified provider telemetry. No cross-region services except approved domestic DR.
3. Enforce read-only containers, seccomp, no privilege escalation, dropped capabilities, per-job isolated runtime, no network, 512 MiB/1 vCPU and 30 s timeout. Spread API replicas across actual failure domains. Use disruption budgets, readiness and lease-aware drains. Require measured DB pool headroom. No reliance on a specific number of availability domains.
4. Bind `VerifiedPlane` to a domestic `BlobStore` adapter only. Contract tests require immutable create-if-absent, scoped HMAC keys, authenticated ranges, independent SHA-256 digest, version/hold semantics, multipart cleanup and retention enforcement. Never assume an ETag equals the digest. Keep AES-256-GCM data envelopes, rewrap through approved in-country key services, never export KEKs or signing keys. Use forced RLS, composite workspace keys and regional five-minute DPoP-bound Ed25519 tokens.
5. Price both sites, dedicated keys, audit retention, cross-provider transport, standby and operational support. Require owner-approved forecast and quotas. Page at 80% and pause optional expansion at 100%. Never reduce audit, DR or residency to fit a cost ceiling.

### Control evidence and owners

| Gate | Implementation and required evidence |
|---|---|
| [SDAIA PDPL](https://dgp.sdaia.gov.sa/wps/portal/pdp/knowledgecenter/details/PDPL2) | Privacy owner records purposes, lawful bases, minimization, processors, Arabic/English notice versions and consent receipts where applicable. Test authenticated JSON/native-file export, correction, erasure, legal holds and deletion replay after restore. Block unapproved transfers and foreign AI, analytics or notification processors. |
| Breach readiness | Timestamp awareness, preserve evidence, page the incident lead and controller immediately, assess harm and scope with privacy counsel. Exercise Article 24 notification to the competent authority within 72 hours of awareness where applicable, reasons for delayed particulars, and affected-person notice without undue delay where required. Keep a decision log. Simulate notices in drills. |
| [NCA ECC](https://nca.gov.sa/en/regulatory-documents/controls-list/ecc/) and [CCC-2:2024](https://nca.gov.sa/en/regulatory-documents/controls-list/ccc/) | Security owner maps applicable control IDs, provider/tenant responsibility, classification, evidence, exception and retest date. Attach network isolation, approved crypto profile, MFA, key rotation, tenant denial, incident and quarterly DR reports. No self-certification claim. |
| [CST cloud registration](https://www.cst.gov.sa/en/business/services/Cloud-Computing-Registration) | Counsel establishes applicable provider class, subcontractor scope, DPA and registration obligations before commercial B2B/government onboarding. Record required filings and approvals. A hosting provider's status alone cannot clear Maktab. |
| [DGA implementing regulations](https://www.uqn.gov.sa/details?p=25092) | Counsel validates Articles 10, 14 and 17, current domestic provider licence, infrastructure, TSA, subcontractors and excluded transactions. Record signed approval and expiry. Regulated access stays off on missing or expired evidence. |

Use domestic OIDC, SAML or Nafath selected from a verified organization binding before redirect. No global D1 login, foreign discovery, account recovery or support fallback. Reject foreign webhooks and external message bodies. Require administrator and signer step-up. Standard consent, OTP, hash and Certificate of Completion are labeled electronic acceptance. Regulated signing requires Nafath and explicit hash-bound authorization, DGA-licensed domestic trust service, domestic timestamp and PAdES-B-LT with revocation evidence. Preserve every prior ByteRange, validate revisions and distinguish organization seals from personal credentials. Reject foreign AATL-only substitutions. Assess Ibram separately where required.

### Migration and rollback

Seed a physically isolated target from a verified domestic recovery set, copy immutable versions and holds, replicate changes, reconcile key access and compare manifests. Freeze writes and outbound effects, drain WS, fence the source, take the final checkpoint and verify row counts, Arabic search, object hashes, audit chain and signed PDFs. Keep the same host, advance the deployment fence, invalidate grants and switch domestic ingress. Before target writes, rollback requires fencing target and restoring the prior verified route. After writes, reverse-sync and reconcile before switching back. Never run dual writers. Retain the source under hold until approved disposal.

## TDD & Chaos/DR Test Plan

- Red first with Terraform and Helm fixtures for foreign backups, omitted region, exposed DB, public bucket, global identity fallback, UAE crossover, unsupported key service and missing Jeddah. Deny before apply.
- Run the same storage, RLS, WS replay, parser isolation, redirect and signature corpus on each adapter. Test key rotation, unavailable Nafath, revoked provider credentials, changed PDF revision, duplicate authorization and excluded transaction. Fail closed with bilingual status.
- Exercise a synthetic PDPL request through export, correction, deletion, hold and restore. Run a timed breach tabletop. Confirm evidence remains domestic and no real notifications are dispatched.
- Quarterly disconnect the primary city including its KMS. Fence, promote Jeddah and verify signed workspace read/write, access revocation, idempotent outbox and reverse sync. Measure fault to latest recoverable marker and fault to verified service. Require Growth RPO ≤5 min/RTO ≤60 min and Enterprise ≤1 min/≤30 min. Withhold the tier on a failed drill.

### Shared release checks

Start with failing tests. Run Rust checks only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzz and CodeQL. Use synthetic fixtures and keep Saudi drill evidence domestic. Check Arabic RTL with mixed digits and harakat plus English LTR for all user-facing states.

Require all eight platform checks in the release manifest. Enforce DGA domestic trust for regulated Saudi signing, isolated single-file Shara2e7/Rosoom activation, external signing without the `cms 0.2.3` vulnerable RSA builder, no Fly GCC or unverified AWS Bahrain/UAE, native-only `tracing-appender` dependency in Wathaeq/Jadawel, Nosos `c478dc8` and Rosoom `85cd614` pins with external fonts, RFC 8252 verified links/loopback or `dev.hamzalabs.maktab:/auth/callback`, and Wathaeq bounded tiles, streaming scans and revision-aware signature checks.

## Tracing & File Logging

Record policy digest, deployment fence, opaque review ID, control verdict, backup lag and recovery timing. Forbid raw Terraform plan dumps and request-body capture. Emit expiry alerts to domestic compliance owners. Use `tracing` with `request_id`, `region` and applicable regional opaque `tenant_id`, `workspace_id`, `doc_id`, `actor_id` and `op_id`. Native processes write encrypted-volume JSON files under `MAKTAB_LOG_DIR`, mode 0600, rotating daily or at 64 MiB with seven-day diagnostic retention. Keep Saudi files and alerts in KSA. Exclude PII, IPs, paths, plaintext, credentials, passwords, OTPs, tokens, capabilities and Vault keys. Test redaction with canaries, rotation and full disk. Keep mandatory audit events separately hash-chained and immutable for at least 12 months under approved retention. Block audited changes if evidence cannot be durably recorded.

## Acceptance Criteria

- [ ] Both target plans meet the same application contracts or return a documented blocking verdict. Only a proven target can host regulated traffic.
- [ ] No global identity, keys, storage, telemetry or default foreign DR paths exist in an admitted plan. AE remains isolated.
- [ ] Signed control register includes scope, owner, evidence, expiry and counsel decisions. Standard and regulated assurance are demonstrably distinct.
- [ ] Quarterly recovery, migration rollback, rights and incident exercises pass for the offered tier. Shared release checks pass.

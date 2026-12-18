# S08-05 · AATL, Saudi DGA and Nafath, UAE Pass and EU qualified providers

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P0 · each provider and jurisdiction has an independent go-live gate |
| Owner | Trust integrations, regional operations and legal reviewers |
| Dependencies | S00-03 procurement samples, S00-04 identity clients, S08-01/02 signing contracts, S08-03 fenced operations. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a regulated customer, I want the correct custodian and identity checks for my jurisdiction and a clear statement of whose certificate signed my document.

**AR** بصفتي عميلًا خاضعًا للمتطلبات التنظيمية، أريد استخدام مقدم الثقة والتحقق من الهوية المناسبين لبلدي ومعرفة صاحب الشهادة التي وُقّع بها المستند.

## Affected Repos / Crates / Files

- Maktab · plan `crates/maktab-sign-providers/src/{lib,registry,csc,globalsign,esigner,ksa,nafath,tdra,uae_pass,qtsp,tsa}.rs` and `tests/{route_matrix,callbacks,provider_vectors}.rs`.
- Integrate `crates/maktab-sign-pki/src/{cms,path}.rs`, `crates/maktab-sign-service/src/authorization.rs`, `crates/maktab-server/src/sign/callbacks.rs`, `crates/maktab-server/migrations/0805_provider.sql`, `deploy/cranl/` and `deploy/enterprise-gcc/`.
- Wathaeq `8c2936d` · `wathaeq-core/src/writer.rs:1258` is the append boundary. Providers must preserve prepared bytes. No vendor SDK inside the PDF parser.

## Concrete Technical Design

### 1. Route by policy before requesting identity

Resolve home region from authorized workspace data. A signed, versioned configuration names approved authority, exact service, endpoint and key locations, subject types, algorithms, assurance floor, TSA, status broker, evidence location and validity window. Reject unlisted routes, stale approvals and incompatible customer contracts before releasing even a digest. Do not infer eligibility from the host prefix alone.

| Route | Required evidence before activation |
|---|---|
| `eu.` and `us.` | Trial [GlobalSign DSS](https://docs.globalsign.com/solutions/services/dss) native hash signing and [SSL.com eSigner](https://www.ssl.com/products/document-trust/signing-service/) CSC. Verify regional key custody, AATL chain in Acrobat, TSA, supported signer class and independent baseline reports. Assess ESIGN/UETA and eIDAS SES/AdES separately. |
| EU qualified natural person | Match historical EU trusted-list service and [qualified certificate and QSCD](https://eidas.ec.europa.eu/efda/discover/qualified-certificate-esig). Capture individual activation and qualification evidence. An organizational eSeal cannot satisfy this route. |
| `me.` standard | Domestic authenticated acceptance with contact verification, OTP, MFA, SHA-256, consent, audit and local organizational seal. Display قبول إلكتروني. Never claim personal regulated issuance. |
| `me.` regulated | Require local Nafath authentication, matching individual credential, document-bound consent, DGA-licensed Saudi trust service, domestic HSM, timestamp and revocation infrastructure, and verified PAdES-B-LT minimum. Allow Ibram as a separately approved enterprise path. |
| `ae.` | Use [UAE Pass authentication before signing](https://docs.uaepass.ae/feature-guides/signature-integration-guide/digital-signature-multiple-document/signing-guide). Require SOP2 or SOP3 as configured, match the authenticated person and credential, verify service type and status against [TDRA's trusted list](https://tdra.gov.ae/en/About/tdra-sectors/information-and-digital-government/departments/policy-and-programs-department/trust-services/uae-trusted-list). Check actual advanced or qualified evidence separately. |

Use the frozen Saudi Articles 10/14/17 and UAE Decree-Law 46/2021 as review checklists, with [DGA §5.13.4](https://dga.gov.sa/sites/default/files/2025-10/Digital%20Transformation%20Basic%20Standards%20-%20V4.0.pdf#page=63) as procurement guidance. Obtain counsel review of excluded documents, provider licenses, contracts, identity scope, PDPL, DPA and CST cloud registration. Never presume a named vendor has domestic authorization.

### 2. Exchange a bound signing intent

```rust
enum Subject { OrganizationSeal, Individual }
struct Intent {
    op: OpId, slot: SlotRef, generation: u64, fence: u64, subject: Subject,
    base: Digest32, manifest: Digest32, range: Digest32, attrs: Digest32,
    credential: Digest32, policy: PolicyId, alg: Algorithm, nonce: Nonce, expires: InstantUtc,
}
trait RemoteSigner {
    async fn credential(&self, policy: &Policy, actor: ActorRef) -> Result<Credential>;
    async fn authorize(&self, intent: &Intent) -> Result<Challenge>;
    async fn sign_hash(&self, grant: GrantRef, request: &SignRequest) -> Result<Outcome>;
    async fn reconcile(&self, op: OpId) -> Result<Outcome>;
}
trait NationalIdentity {
    async fn begin(&self, request: IdentityRequest) -> Result<Challenge>;
    async fn finish(&self, response: AuthenticatedCallback) -> Result<IdentityEvidence>;
}
```

1. Authenticate through the org-pinned issuer and required eID. Pin issuer, audience, nonce, callback, transaction, user and freshness. Validate signatures and actual assurance. Use an approved protected mapping between the national subject and provider credential. Resolve certificate chain, subject kind, intended usage and supported algorithm before building signed attributes.
2. Prepare `/Type /Sig /SubFilter /ETSI.CAdES.detached /ByteRange [0 A B C] /Contents <...>` with the correct visible subject label. The service hashes the two ranges and PKI encodes those bytes in messageDigest. Show the revision and collect explicit intent for that exact credential, manifest and transaction. National login alone does not authorize signing.
3. For CSC map credential lookup, activation and signHash to the contracted version. Keep single-use signature activation data in volatile protected storage. For other services adapt the vendor protocol behind the same contract. Send the SHA-256 digest of DER signed attributes once, with the chosen prehashed algorithm. Never forward a caller-supplied digest, raw biometric data or arbitrary PDF. Reject PDF-only or double-hashing adapters until independently supported.
4. Verify returned signature against the selected leaf and parameters. Obtain RFC 3161 time, LT evidence and optional archival timestamp as required. Verify completed bytes with S08-02 before fenced promotion. Reconcile unknown status before retry, never automatically issue a second signature. Any credential, digest or lease change requires fresh approval.

### 3. Persist state and isolate callbacks

```sql
CREATE TABLE sign_provider_op (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, slot_id uuid NOT NULL, id uuid NOT NULL,
 provider text NOT NULL, policy_version bigint NOT NULL, intent_sha bytea NOT NULL,
 subject_kind text NOT NULL CHECK(subject_kind IN ('organization','individual')),
 state text NOT NULL, expires_at timestamptz NOT NULL, receipt_ref uuid,
 PRIMARY KEY(workspace_id,id), UNIQUE(workspace_id,provider,intent_sha),
 FOREIGN KEY(workspace_id,envelope_id,slot_id) REFERENCES sign_slot(workspace_id,envelope_id,id)
);
CREATE TABLE sign_provider_inbox (
 workspace_id uuid NOT NULL, provider text NOT NULL, event_id text NOT NULL, op_id uuid NOT NULL,
 PRIMARY KEY(workspace_id,provider,event_id),
 FOREIGN KEY(workspace_id,op_id) REFERENCES sign_provider_op(workspace_id,id)
);
```

`POST /challenges {"slot":"r1","op":"p7","purpose":"national_identity"}` returns 202 `{"challenge":"c7","status":"pending","expires_in":180}`. `POST /envelopes/{id}/actions/authorize {"op":"p7","challenge":"c7"}` initiates transaction approval. Validate `POST /callbacks/{adapter}` against the adapter's native authenticated raw body or authenticated backchannel status. Resolve workspace from a pinned route and stored transaction, never an inbound workspace claim. Deduplicate before changing state. Internal event `{"type":"provider.confirmed","op":"p7","class":"individual"}` remains private. Emit a sanitized `recipient.completed` webhook only after commit.

### 4. Sovereign operation

Use regional KMS credentials, mTLS where supported, explicit DNS and outbound allowlists, isolated callback ingress and separate provider quotas. Strict KSA includes identity, DNS, TSA, OCSP/CRL, trust mirrors, storage, telemetry, logs, backups and operators inside KSA. No D1, foreign control plane, R2 or overseas support dumps. For eligible SMB disclose shared SSO separately and never label it strictly localized identity. Apply equivalent isolation for UAE. A circuit breaker stops new challenges, preserves in-flight reconciliation and shows a bilingual pending state. No downgrade to OTP or foreign provider.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Fail every combination of mismatched plane, service class, credential owner, stale listing, missing domestic proof, unsupported algorithm and personal-vs-seal swap. Assert zero unapproved egress including DNS and telemetry.
2. Use synthetic callback fixtures for wrong issuer, audience, nonce, expired activation, duplicate receipt, delayed result after void, identity mismatch and a lost signHash response. Verify one custodial operation per approved digest.
3. Vary only one of manifest, PDF head, signed attributes, subject or fence and require fresh authorization. Test negative and positive SOP2/SOP3 and Nafath outcomes.
4. Require provider-specific synthetic samples with real contracted trust chains, TSA and offline LT where required. Compare qualification evidence separately from viewer recognition. Restore and reconcile in-region.

**Cross-story fixture gate.** Execute for each enabled credential family and compare domestic fixtures using regional trust policies. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `route.resolve`, `eid.finish`, `custody.authorize`, `custody.reconcile` and `custody.verify` with adapter code, policy version, region, class, elapsed time and result. Never log identity claims, SAD, credential identifiers, callback bodies or eID URLs.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] A signed approval matrix and independent validation reports exist for each enabled service and subject class.
- [ ] Saudi regulated signing cannot complete without Nafath, DGA domestic evidence and verified B-LT. UAE signing enforces TDRA and actual UAE Pass capability.
- [ ] All returned signatures are locally verified and bound to one intent. Duplicate or delayed callbacks cannot advance stale work.
- [ ] Users see the correct personal or organizational label in both languages. Disabling a route prevents issuance without destroying history.

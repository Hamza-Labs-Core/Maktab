# S08-02 · CMS, trusted time, long-term validation and revision verification

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P0 · B-B primitives and B-T launch, B-LT for regulated release, B-LTA archive gate |
| Owner | PKI engineering and Wathaeq security |
| Dependencies | S00-02, S00-03 sample corpus, S08-01 layout. Use deterministic trust fixtures until S08-05. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a reviewer, I want to verify each signature against the bytes it covered and understand whether later edits and certificate events affect my decision.

**AR** بصفتي مراجعًا، أريد التحقق من كل توقيع على النسخة التي شملها وفهم أثر التعديلات اللاحقة وحالة الشهادة على قراري.

## Affected Repos / Crates / Files

- Wathaeq `8c2936d` · `wathaeq-core/src/security.rs:67–89,3971–4034`, `src/lib.rs:59`, `src/limits.rs:55–96`, `tests/adversarial.rs` and `wathaeq-slint/tests/session.rs:183`. Add `src/signature/{history,diff,report}.rs` in core.
- Maktab · add `crates/maktab-sign-pki/{Cargo.toml,src/{cms,tsa,dss,path,revocation,verify}.rs,tests/vectors.rs}`, `crates/maktab-crypto/src/sign.rs`, `crates/maktab-protocol/src/sign/report.rs`, `crates/maktab-sign-service/src/archive.rs` and workspace `deny.toml`.

## Concrete Technical Design

### 1. Build and verify without private keys

```rust
trait EvidenceVerifier {
    fn check(&self, input: SignedSlices<'_>, evidence: &Evidence,
             policy: &TrustSnapshot, clock: ValidationTime) -> SignatureReport;
}
trait PadesCodec {
    fn attributes(&self, pdf_digest: Digest32, leaf: &Certificate) -> Result<ToSign>;
    fn assemble(&self, request: ToSign, proof: RemoteProof,
                timestamp: Option<VerifiedToken>) -> Result<DetachedCms>;
}
```

Use [cms 0.2.3](https://docs.rs/crate/cms/0.2.3) with `default-features = false`, no builder, `der`, `x509-cert` and `sha2`. Assert no resolved `rsa ^0.9.6` or `rsa <0.10` in any release, dev or target feature combination under [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html). No OpenSSL or local private signing. Select reviewed pure-Rust public verification backends. Allow P-256/SHA-256 initially. Gate RSA PKCS#1 v1.5 and PSS verification on independent reviewed support including parameter tests, otherwise report Unsupported throughout the chain.

Use [ETSI baseline](https://www.etsi.org/deliver/etsi_en/319100_319199/31914201/01.03.01_60/en_31914201v010301p.pdf), [CMS §5](https://www.rfc-editor.org/rfc/rfc5652#section-5) and [RFC 3161](https://www.rfc-editor.org/rfc/rfc3161). Encode ContentInfo signedData with absent encapsulated id-data content, one SignerInfo and leaf/intermediates. Construct unique signed attributes for contentType, messageDigest = SHA256(two PDF slices), and ESS signingCertificateV2 = SHA256(leaf DER). DER-sort the universal SET OF (0x31) for signing. Encode implicit [0] inside SignerInfo. Omit CMS signingTime, include PDF /M. Send SHA256(SET DER) to a prehash-capable custodian once. Verify the exact returned octets with the bound credential before constructing CMS.

### 2. Extend evidence incrementally

```text
B-B   /Type /Sig /SubFilter /ETSI.CAdES.detached /M (...) /ByteRange [0 A B C] /Contents <...>
B-T   same dictionary, CMS unsigned signatureTimeStampToken attribute inside the reservation
B-LT  catalog /DSS 90 0 R
90 0 obj << /Certs [91 0 R 92 0 R] /OCSPs [93 0 R] /CRLs [94 0 R] >> endobj
B-LTA /Type /DocTimeStamp /Filter /Adobe.PPKLite /SubFilter /ETSI.RFC3161
      /ByteRange [0 X Y Z] /Contents <...>
```

B-T requests a nonce-bearing timestamp over SHA256(raw signature value octets). Validate status, nonce, exact imprint, policy, genTime, TSA signature, certificate binding, critical timestamp-only EKU and chain. A failed TSA leaves the operation pending. LT gathers signer, intermediate, TSA and responder evidence from approved regional infrastructure. Check OCSP responder delegation, issuer and serial, CRL scope and applicable deltas, thisUpdate/nextUpdate and freshness bounds. Merge and dedupe DER streams by digest, omit optional VRI, retain prior evidence and verify offline. LTA timestamps the entire new range including DSS. Schedule renewal before the earliest configured evidence or algorithm deadline. Verify old proof first, append refreshed validation evidence and a new document timestamp. Keep previously released bytes and manifest linkage. Do not silently elevate incomplete evidence.

### 3. Replace the structural stub

1. Build a bounded chronological revision index from validated startxref, /Prev and EOF boundaries. Resolve generations, object streams and trailers per snapshot. Reject hidden extra content, loops, duplicate signature keys, ambiguous definitions, object overlap and unsupported repairs. Enumerate historical widgets and certification references even when a later field tree hides them.
2. Check exactly four nonnegative integer entries, zero start, monotone in-bounds slices, checked sum to the signed revision end and one gap matching that dictionary's literal hex token including brackets. Parse one DER object with only zero padding. Enforce independent CMS size, path depth, total work and decompression caps.
3. Recompute slices, canonical signed attributes, signer ID and ESS binding. Verify public signature and timestamps. Validate constraints, path length, validity, EKU, key usage, critical extensions, revocation and service policy using signed, versioned regional trust inputs. Embedded roots alone cannot establish trust. Separate validation now from best proven historical time. Expired now with trustworthy earlier proof can pass historically. Revoked at or before proof fails. Evaluate later revocation against invalidity date, reason and policy. Without decisive evidence report Indeterminate.
4. Compare successive reachable and changed object sets. Accumulate signed DocMDP and FieldMDP rules including descendants and /All, /Include, /Exclude. Allow only proven form filling, signatures in existing slots and isolated DSS/timestamp additions compatible with that revision. Reject changed page resources, replaced locked appearances, hidden overlays, new actions and unknown transforms. Detect shadow revisions even when earlier CMS math passes.
5. Return independent coverage, integrity, trust, trusted time, revocation, later changes, profile and reason per revision. Keep `covers_whole_document` literal. Derive `SignatureSummary.verified` only from a full trusted result and permitted subsequent changes. `NotChecked` is explicit for structural-only opens. The aggregate fails closed on any negative or unresolved required entry.

### 4. Cache with explicit invalidation

```sql
CREATE TABLE sign_report (
  workspace_id uuid NOT NULL, artifact_id uuid NOT NULL, digest bytea NOT NULL,
  policy_version bigint NOT NULL, trust_version bigint NOT NULL,
  checked_at timestamptz NOT NULL, valid_until timestamptz NOT NULL,
  report_ref uuid NOT NULL, CHECK (octet_length(digest)=32),
  PRIMARY KEY(workspace_id,artifact_id,digest,policy_version,trust_version)
);
```

Apply in the service once artifact storage exists. Require matching object version and workspace authorization even on a cache hit. Expire on earliest evidence expiry, trust-list replacement, policy change or revocation alert. `POST /verifications {"artifact":"a1","version":7}` returns `{"digest":"<sha256>","overall":"indeterminate","signatures":[{"revision":3,"integrity":"valid","changes":"allowed","reason":"status_stale"}]}`. Use internal `{"type":"verification.finished","artifact":"a1","outcome":"indeterminate"}`. Publish only authorized status changes through the envelope outbox.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Begin with a two-revision PDF whose earlier signature is valid but lacks whole-file coverage. Assert both facts separately and reproduce the current stub failure.
2. Golden DER vectors detect implicit-tag signing, double hashing, duplicate attributes, substituted leaf, altered signature octet, timestamp nonce mismatch and nonzero gap padding.
3. Inject xref cycles, removed widgets, duplicate keys, altered page XObject, changed /Lock, unsupported transforms and allowed isolated DSS. Fuzz parsers under time, memory and depth caps.
4. Freeze the clock around expiry, invalidity date and renewal. Validate offline LT and two LTA renewals. Partition the broker and rotate trust snapshots without returning a stale positive.

**Cross-story fixture gate.** Run the complete B-B, B-T, B-LT and B-LTA matrix with independent trust fixtures. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `pki.attrs`, `tsa.check`, `dss.merge`, `verify.revision`, `verify.path` and `archive.renew` with revision, policy version, evidence age bucket, profile and reason code. Alert on expiring trust sets and renewal failures. Exclude certificate names and serials.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] Each signature reports the correct signed revision, later changes and distinct current and historical trust.
- [ ] B-T, offline B-LT and renewed B-LTA pass independent profile checks. Invalid or missing evidence cannot upgrade status.
- [ ] Dependency gates exclude vulnerable RSA across feature unions. Network-free verification succeeds with supplied evidence.
- [ ] Rechecking after trust or artifact change bypasses stale caches. A kill switch can suspend issuance while verification remains available.

# Epic 8 · Maktab Sign / توقيع

**Decision record and implementation plan · 17 December 2026 · Proposed**

This design implements [platform boundaries](../spec/00-master-platform-spec.md), [Saudi residency](../spec/01-ksa-me-residency-compliance.md) and [parity part B](../spec/02-collab-and-docusign-parity.md). The story numbers below identify delivery units. Paths describe planned work unless the baseline table names a revision. Provider approvals, validated samples and legal decisions are release evidence still to obtain.

## 1. What a recipient can establish

A recipient can establish which exact revision was signed, who controlled the certificate, what the people agreed to, which changes followed, and which trust policy was applied. Store these as separate assertions. No badge, QR, drawn mark, national login or brand implies legal equivalence.

| Product | Human evidence | Cryptographic subject and minimum finish |
|---|---|---|
| Standard electronic acceptance / قبول إلكتروني | Verified contact, required MFA, consent text version, document and field digests, action time | Organizational custodian seals the assembled record at B-T. List each human as an accepting participant. |
| Individual certificate signature / توقيع بشهادة شخصية | Identity plus explicit authorization for the exact revision with the person's credential | One independently verifiable PAdES approval per person. Apply regional profile floor. |
| Organization seal / ختم المؤسسة | Authorized operator, mandate and workflow evidence | Authorized entity certificate. A PNG stamp is only artwork. A separate completion certificate always names its own sealing organization. |

A mixed envelope records type per slot. A workflow designation (approver, witness, notary) cannot promote the certificate's subject. The detail view always names issuer, subject kind, policy, time basis and any unknowns. A voided workflow may contain mathematically valid earlier signatures.

## 2. Ownership and boundaries

| Verified source | Reuse and extension |
|---|---|
| Wathaeq `8c2936d` · `wathaeq-core/src/writer.rs:1258–1390` | `write_incremental_update` preserves the prefix, generations and xref style. Both trailer paths need explicit ID handling and tracked serialization offsets. Keep compact export outside signing. |
| Same · `src/security.rs:3971–4029`, `src/limits.rs:55–96`, `tests/adversarial.rs:502` under `wathaeq-core` | Current coverage compares against the whole input and `verified: false` is structural only. Extend the gap fixtures and build bounded revision views. Attachment /Prev depth is 16, standalone 64. |
| Jadawel `12c0e94` · `crates/jadawel-core/src/lib.rs:29`, `parser/mod.rs:15`, `model.rs:567` under that source root | Import `parse_bytes(bytes, hint, limits)` with a synthetic hint because the parser traces the title. It detects additional formats. Enforce an explicit allowlist and inspect formula presence. |
| Bareed `8d1dbb3` · `src/attachments.rs:312–327`, `src/main.rs:2567`, `src/ui/desktop.slint` | Reuse attachment selection and bounded decode. Add a distinct verification command before open or save. No existing verification result is assumed. |

**Dependency direction.** Extend `wathaeq-core::signature` with deterministic PDF layout, append, revision enumeration and a verifier port. A new pure-Rust `maktab-sign-pki` implements that port with `maktab-crypto` primitives, CMS and trust policy. Wathaeq never imports the server. `maktab-protocol` owns versioned DTOs and public error codes. `maktab-sign-providers` implements HSM, CSC, time and identity adapters. `maktab-sign-service` runs inside regional `maktab-server` with axum handlers, Postgres, outbox and workers. `maktab-sdk` serves Leptos, Slint cloud panels, SwiftUI and Compose through mobile core. Bareed consumes the restricted verifier and authenticated SDK handoff.

**Data flow.** Freeze a Drive version or one-click Nosos, Jadawel, Shara2e7 or Rosoom PDF export through Wathaeq PdfBuilder. Preserve source bytes and provenance, show the version diff and capture sender approval. Private Vault input requires explicit client export to a new managed object with disclosure. Reject encrypted PDFs, unsafe active content and unsupported structures without rewriting them. Network-free, CPU/RAM/time-limited workers parse, draw, hash and verify untrusted bytes. A separate broker exchanges bounded typed requests with approved services. No document-driven network requests. An immutable signed version never becomes a mutable collaboration head. Corrections create a new linked draft.

## 3. Signed bytes and appearance protocol · S08-01

1. Validate the complete xref chain, generations, inherited boxes, field tree, signature history and existing permissions. Reject ambiguity, repaired files, conflicting fields, unknown transforms or unsupported encryption. Reserve the needed revision count before send. Existing signed inputs can proceed only with compatible empty fields and permissions. Otherwise request a clean source.
2. Before certification, allocate all named widgets including future signatures, visible values, conditional slots and optional closing seal. Keep a map of stable page slot, object/generation, role, unique ASCII field key, localized tooltip and normalized rectangle. Set AcroForm `/SigFlags 3 /NeedAppearances false`. Link page `/Annots` and form `/Fields` once. Preflight all font packs. Freeze the prepared source digest separately from the original.
3. Use one certification signature at most, first only. Point catalog `/Perms /DocMDP` to it. Include a signed transform `/TransformMethod /DocMDP /TransformParams << /Type /TransformParams /P 2 /V /1.2 >>`. Later signatures are approvals. Mirror each field's `/Lock << /Type /SigFieldLock /Action /Include /Fields [(r1.name) (r1.sig)] >>` in its signed `/FieldMDP` transform. Accumulate earlier locks. Leave later roles writable. If no organizational certification is authorized, use approvals with field locks and enforce the stricter product diff policy. A closing seal locks all remaining business fields.
4. Emit a normal widget appearance `/AP << /N 81 0 R >>` as a Form XObject with local BBox, resources, clipping, rotation matrix and graphics-state isolation. Invert the preview transform for CropBox, UserUnit and rotation. Shape logical Arabic with harakat, bidi isolates and script fallback before positioning glyphs in subset Type0/CID fonts with ToUnicode. Preserve logical text for accessibility. Draw pressure-smoothed cubic Bézier segments with round joins. Decode and sanitize PNG, split RGB and 8-bit DeviceGray alpha as `/SMask`, remove metadata and cap dimensions. No viewer-generated appearance, scripts or remote fonts.
5. Append to a private spool, copy base verbatim, retain `/Root`, `/Info`, generation numbers and both existing `/ID` byte strings in classical trailers and xref streams. Preserve absence where allowed. Follow `/Prev` and checked `/Size`. Reject offset/ID overflow. Keep the signature dictionary uncompressed. Record exact token positions while serializing, never search arbitrary bytes for a placeholder.

```text
<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /ETSI.CAdES.detached
   /M (D:20261217120000Z) /ByteRange [0 A B C] /Contents <0000...0000>
   /Reference [ ...signed transforms... ] >>
```

Use 20-character right-aligned, space-padded decimal slots for A, B and C. Reserve 32 or 64 KiB of ASCII hex digits excluding delimiters (16 or 32 KiB DER capacity). With length N through this revision's EOF and line ending, A indexes `<`, B follows `>`, C = N − B. Patch lengths first, then stream SHA-256 of `[0,A) || [B,N)`. Write only CMS hex and zero padding into the gap. On overflow discard the attempt, prepare anew and require fresh hash authorization. Reparse and verify all revisions before promotion. Do not expose placeholders.

**Concurrency.** Parallel review and field entry are allowed. Maintain one durable signing lease per envelope with increasing fence, base revision and operation ID. Under a short row lock claim the head and immutable inputs, then release SQL locks during provider work. Present the exact new revision for confirmation. Compare fence, head, participant generation, deadline, expected digest and live state again on commit. Commit blob pointer, action, chain event and outbox together. A stale result is quarantined. Reconcile unknown provider outcomes by stable request ID before retry. Never transplant an approval to a new digest. Expire orphan spools under the regional retention policy.

## 4. PKI and verification · S08-02

Use [ETSI EN 319 142-1](https://www.etsi.org/deliver/etsi_en/319100_319199/31914201/01.03.01_60/en_31914201v010301p.pdf) as the profile checklist, [RFC 5652](https://www.rfc-editor.org/rfc/rfc5652) for CMS and [RFC 3161](https://www.rfc-editor.org/rfc/rfc3161) for time. Record the PDF version and extension requirements of each revision. Pin the validated profile and validator versions in fixture metadata.

| Level | Construction and proof |
|---|---|
| PAdES-B-B | Detached DER SignedData, id-data absent eContent, one SignerInfo, signer and intermediate certificates. Signed attributes include contentType, messageDigest over ranges and signingCertificateV2 bound to leaf DER. Put claimed time in PDF /M, omit CMS signingTime. Sign the canonical DER SET OF attributes using its universal tag, never its implicit context tag. |
| PAdES-B-T | Add the verified signature-time-stamp unsigned attribute over a hash of the raw signature value octets before filling the gap. Check TSA nonce, imprint, time, permitted policy, timestamping EKU, signature and path. Fail the requested tier on missing evidence. |
| PAdES-B-LT | Append catalog `/DSS << /Certs [...] /OCSPs [...] /CRLs [...] >>` referencing deduplicated DER streams. Merge previous material for signers, TSAs and delegated responders. Validate issuer, responder authority, coverage, freshness and revocation times. Omit optional VRI when writing. Require an offline validation pass. |
| PAdES-B-LTA | After DSS, append `/Type /DocTimeStamp /SubFilter /ETSI.RFC3161` with its own ByteRange and TSA token over those ranges. Renew before algorithm or evidence deadlines by validating history, augmenting DSS including prior TSA evidence and timestamping again. Preserve every released hash and issue a linked archive manifest. |

Use `cms` structure types without builder or default features, `der`, `x509-cert`, `sha2` and reviewed pure-Rust verification backends. Deny `rsa <0.10` including the [optional ^0.9.6 dependency](https://docs.rs/crate/cms/0.2.3) across all feature unions and lockfiles. Enforce [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html) in CI. No production private keys in application code. Start with reviewed P-256/SHA-256 verification. Enable RSA public verification only with a separately audited, advisory-clean Rust backend and PKCS#1/PSS parameter vectors before accepting those chains. Gate the entire provider including CA and TSA algorithms.

### Verification algorithm

- Starting at a strict terminal startxref, validate every /Prev, xref stream, object stream and trailer against size, depth and total work caps. Reconstruct chronological object views at exact EOF boundaries. Enumerate signatures in each view including historical fields hidden later. Reject ambiguous definitions, duplicate dictionary keys, inconsistent hybrids, unexplained tails and overlapping object spans. Record revision index, end offset and SHA-256.
- Require exactly four checked integers with zero start, one gap exactly equal to that dictionary's direct hex Contents token, and second range ending at its own revision boundary. Parse one bounded DER value by encoded length with only zero padding. For timestamps verify TSTInfo against the ranges. For approval/certification signatures check detached digest, canonical unique attributes, ESS binding, signer ID, signature algorithm and public verification.
- Validate paths against signed versioned regional trust snapshots, never embedded roots alone. Enforce constraints, key usage, EKU, critical extensions, policy, certificate validity, OCSP/CRL and trusted proof of existence. An expired certificate may validate historically with sufficient timely evidence. Revoked at or before reliable signing time fails. Assess later revocation using effective invalidity time, reason and policy. Missing proof yields indeterminate. Return current and historical results separately.
- Compare every later object graph to the preceding one under all previous signed transforms. For P=2 allow only authorized existing form values, exact widget appearance dependencies and signing operations. Permit evidence-only DSS and document timestamps through a separate, version-tested allowlist. Reject changed page content, alternate render resources, widget movement, locked values, hidden signature removal, unapproved annotations or action insertion. Unclassified changes block positive trust.
- Return per-signature `{revision,end,coverage,integrity,path,time,revocation,changes,profile,subject_kind,policy_version,reasons}` plus aggregate. Preserve `covers_whole_document` literally. Derive `SignatureSummary.verified` only for trusted intact revision signatures with acceptable subsequent changes. A structural-only call reports `NotChecked`. Any failed earlier signature prevents an aggregate green badge.

## 5. Regional providers and identity · S08-05

```rust
trait RemoteSigner {
    async fn credential(&self, policy: &Policy, actor: ActorRef) -> Result<Credential>;
    async fn authorize(&self, intent: &Intent) -> Result<Challenge>;
    async fn sign_hash(&self, grant: GrantRef, request: &SignRequest) -> Result<Outcome>;
    async fn reconcile(&self, op: OpId) -> Result<Outcome>;
}
trait TimeAuthority {
    async fn stamp(&self, imprint: Imprint, nonce: Nonce) -> Result<TimeStampResp>;
}
```

The server selects a contracted route by immutable workspace region, policy version, subject kind, credential purpose and required level. The intent binds envelope, actor, generation, base hash, field/attachment manifest, ByteRange digest, signed-attributes digest, algorithm, credential fingerprint, nonce, operation and expiry. Authenticate first, then obtain explicit transaction authorization. The provider signs the attributes digest once under an explicit prehashed mechanism. Verify returned signature against the selected leaf locally. Never send an arbitrary caller-supplied digest to a custodian. Adapters can use native APIs behind this boundary. A provider that rewrites PDFs or cannot bind the authorization is ineligible for this flow.

| Plane | Allowed path and release decision |
|---|---|
| `eu.` / `us.` | Procure regional [GlobalSign DSS](https://docs.globalsign.com/solutions/services/dss) or [SSL.com eSigner](https://www.ssl.com/products/document-trust/signing-service/) AATL credentials and RFC 3161 service. Confirm actual key location and Acrobat trust per product. Track ESIGN/UETA evidence and eIDAS SES/AdES assessments separately. |
| EU qualified | Require an [EU QTSP](https://eidas.ec.europa.eu/efda/discover/qualified-certificate-esig), historical trusted-list service match, qualified natural-person certificate, QSCD evidence and explicit control. No automatic upgrade from AATL. |
| `me.` / `me-ksa` | Standard acceptance uses local OTP and organization seal. Regulated path requires Nafath subject match, document-bound approval, DGA-licensed domestic provider, KSA HSM, local status evidence and TSA, minimum B-LT. Optional gated SDAIA Ibram connector. Treat Articles 10/14/17 as the frozen review checklist. Verify license scope and exclusions with counsel using [DGA standards §5.13.4](https://dga.gov.sa/sites/default/files/2025-10/Digital%20Transformation%20Basic%20Standards%20-%20V4.0.pdf#page=63). CST cloud registration is separate. |
| `ae.` | UAE-only processing. Authenticate via [UAE Pass](https://docs.uaepass.ae/feature-guides/signature-integration-guide/digital-signature-multiple-document/signing-guide), match SOP2/SOP3 and certificate holder, check actual signing capability and historical service status on the [TDRA UAE Trusted List](https://tdra.gov.ae/en/About/tdra-sectors/information-and-digital-government/departments/policy-and-programs-department/trust-services/uae-trusted-list). Gate Federal Decree-Law 46/2021 claims on local review and qualification evidence. |

Reject stale trust lists, unsigned callbacks, replay, mismatched subjects, unsupported assurance or unavailable routes. No transparent regional failover or downgrade. Store encrypted references and minimal outcomes, never raw identity assertions in logs.

## 6. Envelope protocol · S08-03

The API root is `https://{region}.maktab.hamzalabs.dev/v1/sign`. Validate host, workspace membership, independent Signer capability or scoped recipient session, allowed action and object ownership on every operation. Signing grants no Drive editing access. Use `Idempotency-Key` plus canonical request hash for commands and `If-Match` version for edits. Return the original success on equal replay, 409 for key mismatch or stale signing head, 412 for stale edit, 422 for invalid workflow, 429 with Retry-After for limits. Expose bilingual machine-coded errors with request ID and no sensitive details.

| From | Command or observation | Effect |
|---|---|---|
| Draft | Send after validating source, fields, recipients, policy and expiry | Sent. Freeze immutable versions, enqueue first group. |
| Sent | First verified recipient opens the document | Delivered. Transport receipts and scanner GETs only update delivery metrics. |
| Delivered | Last mandatory action and all required payment and witness checks succeed | Finalizing. Freeze evidence and disable ordinary recipient mutations. |
| Finalizing | All required PDF revisions, final verification and sealed certificate stored | Completed. Publish immutable pointers, notify CC and release downloads atomically. |
| Sent or Delivered | Active required recipient declines, sender voids or database time reaches deadline | Declined, Voided or Expired. Invalidate grants, cancel unsent tasks and reconcile in-flight work. |
| Finalizing | Authorized emergency void before publication under row lock | Voided. Quarantine pending artifacts. Expiry checks run at entry. Retryable failures otherwise stay Finalizing. |

Terminal states never reopen. Row locks and server time order competing commands. Unresolved work goes to regional operator recovery with the original operation IDs. A partial signature cannot be erased by voiding. Keep history and mark the envelope outcome separately.

**Routing.** Ordered groups are barriers. Parallel actors within one group stage independently. Sequential participants occupy successive groups. Advance only when all required signers, approvers, in-person sessions and gated witnesses have evidence. CC delivery is nonblocking. A host starts an isolated session for an in-person signer and cannot consent for them. A witness or authorized remote notary has separate identity, recorded jurisdiction and mandate, a dependency on a named action and an independently signed attestation linked to its hash. Reject self-witness, cycles and unsupported jurisdictions before send.

**Operational commands.** Sender schedules localized invitations, bounded reminders and expiration. Resend rotates a one-time grant. Reassignment requires sender approval, an unsigned slot, equivalent or higher assurance and an audit record. Bump the slot generation and invalidate pending grants, signatures and challenges. If visible frozen terms change, void and reissue. Run all delivery jobs through a transactional outbox and recheck state on execution.

**Data model.** Under the regional workspace, use composite keys `(workspace_id, id)` for envelopes and composite parent references for recipient slots, fields, revisions, intents, events, outbox, subscriptions and bulk jobs. Each envelope holds state, generation, version, original and prepared hashes, head sequence, policy snapshot, template version and deadline. Each revision stores predecessor, blob pointer, hash, covered actor and report. Force RLS with transaction-local workspace context on all tenant tables, including background jobs. Use non-owner roles without BYPASSRLS, unique operation/delivery keys and indexes for due times, lease fences and sequence numbers.

**Schema and rollout order.** Land the envelope, slot, event and revision keys from S08-03 first. Then install service-side preparation and report storage from S08-01/02 and the child tables from S08-04–07. The PDF and PKI units can run against fixture ports before that database exists. Migrate additively, apply tenant policies before granting access and backfill existing artifacts as unchecked. Enable read-only reports first, then issuance for a pilot workspace. Rolling back stops new operations without dropping keys, history, reports or pending reconciliation records.

**What the last seal covers.** For an acceptance-only route, each person endorses a canonical manifest of the reviewed source, their fields, attachments, consent and applicable payment terms. Store the hash and human action in the chain. Assemble those exact values in prepared fields and bind the chain checkpoint in a predeclared evidence field before the organizational seal. For mixed routes freeze earlier contributions before each individual signature. Require a final organizational seal if acceptance evidence or new values would otherwise fall outside the last signed revision. Do not attribute a later addition to a person who signed earlier.

**Evidence construction.** Append events under the envelope lock with monotonic sequence, UTC time, opaque actor, role, assurance outcome, consent locale/version/hash, action, revision and field digest. Hash `SHA256("sign-event-v1" || prev32 || RFC8785(event_without_hashes))` with a zero genesis. Deny updates/deletes to the application. Anchor signed checkpoints in regional immutable storage. Store sensitive supporting evidence separately under encrypted retention rules.

When the final agreement passes verification, append `agreement.sealed` with its SHA-256. Freeze that event sequence and chain head. Produce a separate Arabic/English Certificate of Completion / شهادة إتمام التوقيع containing original and final hashes, ID, timeline, actor and subject types, assurance, consent, trusted/claimed times, evidence cutoff, policy version and QR. Seal and verify the certificate separately. Append `envelope.completed` referencing both object hashes and the cutoff. This avoids circular hashes. The QR points to a regional opaque locator with no bearer authority. Require authorization for evidence and compare supplied bytes locally. Renewed archive versions retain a signed link to the originally delivered hash.

## 7. Field Placement Studio and accountless signing · S08-04

Web and desktop share one field schema. Provide drag, keyboard and numeric placement, RTL focus order, undo, snapping, overlap warnings and recipient preview. Store `{id,page_slot,rect_ppm:[x,y,w,h],role,kind,required_if,visible_if,validation,style,font_pack}` in unrotated CropBox space with top-left origin. Stable page identity survives reorder. A deleted anchor blocks send. Validate bounds after inverse transform with rotation and zoom. Translate labels and errors without mirroring document positions.

- Support signature, initials, Arabic company stamp, date signed, full name, title, validated RTL/LTR text, checkbox, dropdown, radio groups, attachment request, payment, calculated and conditional fields. Use bounded typed expressions, topological evaluation, fixed decimal rounding, no script or spreadsheet evaluation. Reject cycles, hidden-required conflicts and dependencies on uncommitted later roles. Preallocate conditional widgets and keep inactive appearances blank. Lock settled values.
- Quarantine attachments outside the PDF, scan locally, retain immutable references, show file inventory and bind its digest into a predeclared signed field. Avoid post-certification embedding. Treat fees and currency as server-calculated terms. Never authorize the affected signing step before confirmed collection.
- Deliver a regional `/sign/{opaque_id}#grant=…` link. GET and HEAD only render an inert landing screen. Strip the fragment from history, require deliberate same-origin POST with anti-CSRF binding, atomically consume a hashed single-use grant and issue a short-lived host-only restricted session. No third-party pixels, referrers or service-worker caching. Reauthenticate before sensitive actions.
- Enforce assurance per slot with a workspace floor. Magic link establishes access, access code or email/SMS/WhatsApp OTP proves contact, approved Gov IDV verifies passport, Saudi Iqama or Emirates ID plus liveness, national routes use Nafath or UAE Pass. A link and OTP on the same channel do not satisfy independent MFA. Escalate when required. No fallback from required national eID to scanned ID.
- Present versioned bilingual disclosure, document review, Start / ابدأ and Next Field / الحقل التالي, draw via mouse, Apple Pencil or S-Pen, type in Arabic calligraphic or Latin fonts, upload PNG, decline with reason, confirm revision and sign. On head change show a diff and ask again. Offer verified agreement and certificate downloads after completion. Mobile uses bounded tiles and streaming scan assembly. Offline clients can stage drafts only.

## 8. Automation and delivery · S08-06 and S08-07

| Resource under `/v1/sign` | Contract |
|---|---|
| `POST /envelopes`, `GET/PATCH /envelopes/{id}`, `PUT /envelopes/{id}/fields` | Versioned source, participants, groups, messages, typed fields, policy and deadline. |
| `POST /envelopes/{id}/actions/{action}` | send, resend, remind, reassign, void, approve, decline, prepare, authorize, commit. Return operation ID and state, poll `GET /operations/{id}` for async work. |
| `POST /sessions/redeem`, `POST /embedded-sessions`, `POST /challenges` | One-use grants tied to recipient, region, audience, exact parent origin and expiry. Embedded flow requires registered parent, CSP frame-ancestors, exact postMessage origin and nonce. Use top-level redirect for eID. |
| `GET /envelopes/{id}/{artifact}`, `POST /verifications` | Scoped agreement, certificate, audit or manifest. Verify an authorized immutable version and return a report bound to its digest. No global hash lookup. |
| `POST /templates`, `POST /templates/{id}/versions`, `POST /powerforms/{id}/starts` | Immutable role and field snapshots. Public starts use quota reservation, abuse challenge, verified contact and deduplicated creation. Revoke published version without changing existing agreements. |
| `POST /bulk/preview`, `POST /bulk/{id}/dispatch`, `GET /bulk/{id}/rows`, `POST /bulk/{id}/retry` | Import without calculating, show row errors, confirm pinned preview and materialize one envelope per selected valid row. |
| `POST /subscriptions`, `POST /deliveries/{id}/replay`, `POST /callbacks/{adapter}` | Authorized regional destinations, separate inbound adapter authentication and outbound event keys. |

Generate OpenAPI 3.1 including alternative auth schemes, action unions, enum translations, cursors, errors, webhook headers and examples. Verify SDK round trips in CI. Never embed user secrets in URLs or API documentation.

**Bulk.** Allow only .xlsx and .csv. In a network-free worker call `jadawel_core::parse_bytes` after bounded package inspection. Deny macros, external data, hidden ambiguous input and formula elements including shared and cached variants. Reject formula-bearing cells and unsafe CSV prefixes. Treat contact fields as text with explicit phone normalization. Preview includes row number, reason and masked target only. Pin source, template, role mapping, policy and selection digests. Use unique job/row keys and quota-aware retries.

**Webhooks.** Sign exact UTF-8 body bytes using `hex(HMAC-SHA256(secret, ascii(unix_seconds) || "." || body))`. Headers `Sign-Timestamp`, `Sign-Key-Id`, `Sign-Signature: v1=…`. Body `{"v":1,"id":"ev1","type":"envelope.completed","envelope":"e1","seq":17,"region":"me","at":"2026-12-17T12:00:00Z"}`. Enforce constant-time comparison, ±300 s, durable dedupe by subscription and event ID, bounded backoff, dead-letter queue and audited replay with a fresh timestamp and same event ID. Subscribers reconcile gaps by fetching authorized current state. Validate HTTPS destinations and resolved IP at connection time, deny redirects and unapproved egress. No PDF, PII or capabilities in events.

**Channels and money.** Queue email, SMS and WhatsApp Business API templates with opt-in, language, purpose, cooldown and revocation checks. Provider delivery callbacks cannot mark Delivered. Sensitive messages stay in the app. Permit only approved domestic processing on sovereign planes, including metadata, OTP and receipts. Disable an unapproved channel. Use hosted Stripe, Mada or Apple Pay via an eligible processor, record no card data, verify authenticated processor state, amount, currency, merchant, envelope and idempotent transaction ID. Browser returns are informational. Reconcile late capture, void, refund and disputes with append-only events. No modification to closed documents.

### Bareed decision table

Decode the selected attachment under Bareed limits, SHA-256 the actual bytes and run network-free `Limits::attachment()` verification. Bind any regional signed manifest to account, workspace, envelope, version, artifact purpose, digest, policy snapshot and freshness. Rehash before use. No trust from sender labels, MIME, QR or filename. Use this precedence.

| Evidence | Badge and action |
|---|---|
| Authenticated expected hash mismatch, covered digest failure or forbidden later edit | **تم التعديل / Modified**. Block trusted actions. Show the failed revision. |
| Revoked, invalid certificate, unsupported, incomplete, stale, missing required evidence or resource cap | **تعذر التحقق / Unavailable**. Show the specific blocking reason. Never hide a known invalid signature behind a positive badge. |
| All required signatures trusted, changes permitted and exact artifact binding verified | **موثّق / Verified**. Show subject type and scope. |
| Signature math and coverage confirmed, policy trust or independent artifact binding unestablished, no known negative result | **موقّع / Signed**. Explain missing trust. |

Evaluate hard failures before either positive state. Unsigned ordinary mail gets no card. For long chains beyond 16 prior xrefs, leave the local result unavailable and offer explicit authenticated regional verification of an already stored matching version. Label regional evidence separately. Never increase attachment limits or upload mail automatically. Review & Sign / مراجعة وتوقيع requires an active authenticated invitation for that exact review hash. View Certificate / عرض الشهادة requires a bound completed artifact. Verify Signatures / التحقق من التوقيعات reruns verification. Construct destinations from pinned host configuration.

## 9. Regional operations, privacy and recovery

### Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

Store primary SQL, search, queues, broker, managed blobs, preview tiles, caches, webhooks, trust-list mirrors, KMS, logs and audit in the home region. Workspace-HMAC blob names prevent cross-tenant deduplication. KSA uses Riyadh primary, KSA-local S3 and encrypted Jeddah WAL, backups and immutable checkpoints. EU and US use their own Postgres and R2. Gate deployments with configuration scans, deny-by-default egress including DNS and failover drills. Travelers connect directly to home ingress.

Use existing `auth.hamzalabs.dev` OIDC with PKCE S256 for eligible workspaces. Disclose the shared identity boundary for SMB. In strict KSA use org-pinned domestic OIDC, SAML or Nafath with no D1 path. Use passkey/MFA for admins and signing, five-minute Ed25519 DPoP-bound native API tokens, and scoped session rotation. Verify authenticated regional hosts and reject cross-region IDs before lookup.

Record Arabic and English privacy notices and consent, offer access/export, correction by linked record and deletion subject to statutory retention and legal holds. Minimize identity and biometric data. Maintain domestic tamper-evident audit for at least 12 months, configurable upward. Support a 72-hour incident notification workflow under counsel review. Gate launch on DPA, exclusions, provider subcontractors and cloud registration review. Quarterly Riyadh→Jeddah restores must reopen agreements, validate hash chains, reconcile pending custodial operations and reverify certificates. Growth targets RPO ≤5 min and RTO ≤60 min, enterprise ≤1 min and ≤30 min.

### Tracing and release

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

Alert by region on verification failures, stuck Finalizing age, custody uncertainty, outbox lag, unexpected egress, expired trust snapshots, archive renewal deadlines and missing audit checkpoints. Pause new sends on provider failure, keep evidence readable, reconcile pending operations before resuming and preserve immutable versions during rollback.

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

## 10. Delivery and verification matrix

| Plan | First executable proof | Release boundary |
|---|---|---|
| [S08-01](../stories/epic-08-maktab-sign/S08-01-wathaeq-pades-incremental-writer-and-appearances.md) | Incremental prefix equality and bilingual appearance goldens | PDF preparation only |
| [S08-02](../stories/epic-08-maktab-sign/S08-02-pades-pki-tsa-dss-ltv-and-revision-verifier.md) | Detached digest, TSA, DSS and historical trust vectors | B-T first, LT and LTA by verified capability |
| [S08-03](../stories/epic-08-maktab-sign/S08-03-sign-envelope-service-routing-and-audit-certificate.md) | Concurrent send, sign and void under fault injection | No publication until both sealed files verify |
| [S08-04](../stories/epic-08-maktab-sign/S08-04-field-placement-studio-and-accountless-signer-ux.md) | Rotated field placement and safe scanner prefetch | Bilingual web, desktop and mobile flows |
| [S08-05](../stories/epic-08-maktab-sign/S08-05-aatl-ksa-dga-nafath-and-uae-pass-providers.md) | Wrong-subject and out-of-region rejection | One approved route at a time after S00-03 |
| [S08-06](../stories/epic-08-maktab-sign/S08-06-templates-powerforms-jadawel-bulk-send-and-webhooks.md) | No-formula import, row retry and replay-safe subscriptions | Quota-limited automation |
| [S08-07](../stories/epic-08-maktab-sign/S08-07-whatsapp-idv-payments-witness-and-bareed-badges.md) | Paid, witnessed agreement and swapped attachment | Separate channel, payment, notary and mail gates |

For every integration exercise 2/5/20 signers, Arabic stamp and English mixed text, prior-range byte equality, DocMDP and FieldMDP violations, expired/revoked credentials, missing status data and failed timestamps. Compare allowed incremental changes against Acrobat and [EU DSS](https://ec.europa.eu/digital-building-blocks/DSS/webapp-demo/doc/dss-documentation.html). AATL recognition, local path trust, PAdES conformance and qualified status are separate assertions. Validate RTL/LTR copy, harakat, both digit sets, keyboard shortcuts, accessible errors and notifications on each surface. Roll out via regional feature flags and preserve read/verify paths when disabling writes.

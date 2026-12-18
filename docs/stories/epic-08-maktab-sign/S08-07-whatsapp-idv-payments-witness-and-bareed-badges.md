# S08-07 · WhatsApp, ID verification, payments, witness and Bareed badges

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P1 · independent integration flags. Remote notary requires explicit jurisdiction approval. |
| Owner | Sign integrations, Bareed desktop, regional operations and privacy teams |
| Dependencies | S08-01/02 verification, S08-03 routing, S08-04 guest fields, S08-05 identity and trust, S08-06 delivery infrastructure. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a recipient, I want to verify a document inside Bareed, complete required identity and payment steps, and know whether a witness or personal certificate was involved.

**AR** بصفتي مستلمًا، أريد التحقق من المستند داخل بريد وإتمام متطلبات الهوية والدفع ومعرفة ما إذا شارك شاهد أو استُخدمت شهادة شخصية.

## Affected Repos / Crates / Files

- Bareed `8d1dbb3` · extend `src/main.rs:2567` attachment commands, `src/attachments.rs:312–327` find/decode, `src/ui/desktop.slint` and `src/ui/widgets.slint`. Add `src/sign_card.rs` and attachment verification tests. Keep `src/security/handoff.rs` open/save enforcement.
- Wathaeq `8c2936d` · use `wathaeq-core/src/limits.rs:55–76`, `src/security.rs:3971–4029` and proposed `signature` report. No automatic launch.
- Maktab · add `crates/maktab-sign-providers/src/{messaging,whatsapp,idv,payments}.rs`, `crates/maktab-sign-service/src/{delivery,checkout,attestation,manifest}.rs`, `crates/maktab-server/migrations/0807_integrations.sql`, `crates/maktab-sdk/src/sign/card.rs` and `crates/maktab-protocol/src/sign/integration.rs`.

## Concrete Technical Design

### 1. Isolate providers and callback effects

```rust
trait Delivery {
    async fn send(&self, job: ApprovedTemplateJob) -> Result<DeliveryRef>;
}
trait GovIdv {
    async fn start(&self, request: IdvIntent) -> Result<CaptureSession>;
    async fn verify(&self, callback: CheckedCallback) -> Result<IdvOutcome>;
}
trait Checkout {
    async fn create(&self, terms: BoundAmount, op: OpId) -> Result<HostedSession>;
    async fn reconcile(&self, reference: PaymentRef) -> Result<ProcessorState>;
    async fn refund(&self, payment: PaymentRef, op: OpId) -> Result<RefundState>;
}
trait AttachmentVerifier {
    fn inspect(&self, bytes: &[u8], manifest: Option<&VerifiedManifest>,
               policy: &TrustSnapshot) -> Result<CardState>;
}
```

Select a separately approved adapter per region, workspace, purpose and channel. Check metadata, callback paths, capture devices, message routing, support access and storage residency. KSA and UAE block unapproved WhatsApp, international IDV, payment, foreign mailbox and telemetry paths even if only a reference would leave the country. Explain unavailable methods before send. Never route around a required assurance or payment gate.

```sql
CREATE TABLE sign_external_op (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, slot_id uuid NOT NULL, id uuid NOT NULL,
 kind text NOT NULL, adapter text NOT NULL, merchant_scope text NOT NULL,
 external_ref text, generation bigint NOT NULL, terms_sha bytea NOT NULL,
 amount_minor bigint, currency char(3), state text NOT NULL, evidence_ref uuid,
 PRIMARY KEY(workspace_id,id), UNIQUE(workspace_id,adapter,merchant_scope,external_ref),
 FOREIGN KEY(workspace_id,envelope_id,slot_id) REFERENCES sign_slot(workspace_id,envelope_id,id),
 CHECK(kind <> 'payment' OR (amount_minor IS NOT NULL AND amount_minor>0 AND currency IS NOT NULL))
);
CREATE TABLE sign_callback (
 workspace_id uuid NOT NULL, adapter text NOT NULL, event_id text NOT NULL, op_id uuid NOT NULL,
 received_at timestamptz NOT NULL, PRIMARY KEY(workspace_id,adapter,event_id),
 FOREIGN KEY(workspace_id,op_id) REFERENCES sign_external_op(workspace_id,id)
);
CREATE TABLE sign_attestation (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, witness_slot uuid NOT NULL,
 subject_seq bigint NOT NULL, subject_digest bytea NOT NULL, evidence_ref uuid NOT NULL,
 PRIMARY KEY(workspace_id,envelope_id,witness_slot,subject_seq),
 FOREIGN KEY(workspace_id,envelope_id,witness_slot) REFERENCES sign_slot(workspace_id,envelope_id,id),
 FOREIGN KEY(workspace_id,envelope_id,subject_seq) REFERENCES sign_event(workspace_id,envelope_id,seq)
);
```

Use processor-safe opaque references and encrypted evidence, never primary card data, security codes, biometric images or national numbers in these rows. `POST /callbacks/{adapter}` verifies adapter-native authentication on the raw request, account binding, freshness and transaction before writing inbox and advancing allowed state under lock. Where a signed callback is insufficient, pull authenticated status through the regional broker. Acknowledge duplicate event IDs without repeating effects. Keep inbound verification separate from outbound subscription HMAC.

### 2. Implement four independent gates

| Gate | Contract and failure handling |
|---|---|
| Email, SMS and WhatsApp Business API | `POST /envelopes/{id}/actions/remind {"slot":"r1","channel":"whatsapp","locale":"ar"}`. Queue a consented, approved invitation, reminder or OTP template with localized CTA, expiry and provider idempotency key. Check opt-out, destination, quiet hours, rate, live generation and terminal state at execution. No attachments, document text or sensitive custom messages. Rotate grants on resend. Receipts record transport only. Offer an approved alternative solely where policy and consent allow. |
| Government IDV | `POST /challenges {"slot":"r1","purpose":"idv","document":"iqama"}`. After bilingual privacy consent, launch an expiring provider capture for passport, Saudi Iqama or Emirates ID plus biometric liveness and holder match. Bind session nonce, slot, generation, transaction and policy. Require authenticated success, reject expired or mismatched documents, route uncertainty to authorized review. Retain minimal outcome, evidence reference and deletion deadline. No IDV substitute for mandatory Nafath/UAE Pass. |
| Payment | `POST /envelopes/{id}/checkout {"field":"fee","terms_version":3}` returns a single-use hosted session. Use eligible Stripe checkout or local processor for Mada or Apple Pay. Calculate minor units and currency on the server and bind merchant, role, envelope and terms digest. Require confirmed capture before affected signature and final seal. A browser return or authorization hold cannot satisfy capture. Reconcile pending, duplicate or late capture. Void/decline after collection initiates policy-based refund review. Disputes append events without rewriting completed PDFs. |
| Witness or remote notary | `POST /envelopes/{id}/attestations {"slot":"w1","subject_seq":7,"revision":3}`. Require jurisdiction and role enablement, distinct verified people and a named action, mandate, session or ceremony evidence where required and a fresh co-signing authorization bound to the subject event hash and exact PDF head. Reject delegation to the same person, missing live participation, stale revision and unlicensed notary. Place the attestation before terminal finalization. |

Persist a signed commitment to applicable terms, capture reference digest and witnessed event in predeclared fields. Never put payment or ID scan data in /Contents. A witness slot uses `/FT /Sig /T (w1.sig) /V 51 0 R /AP << /N 52 0 R >>` with `/SubFilter /ETSI.CAdES.detached`, its own /ByteRange and FieldMDP covering its own fields. Keep previous locks. Emit sanitized outbound `{"v":1,"id":"ev12","type":"payment.captured","envelope":"e1","seq":12,"region":"me","at":"2026-12-17T12:00:00Z"}`. Distinguish delivery, IDV, capture, refund, attestation and completion events.

### 3. Bind Bareed to actual bytes

1. Select by account, message, stable attachment ID and generation. Check Bareed decoded-size and MIME/magic constraints, then decode and hash exact octets in a cancellable background job. Keep a read-only snapshot through verification. Do not open a file, follow links or trust display names. Run Wathaeq in a network-free sandbox with `Limits::attachment()`, including 64 MiB input, 1,000 pages, 128 MiB decompression and /Prev depth 16. Apply the smaller of Bareed and engine caps. No unrestricted retry.
2. Through authenticated regional SDK access fetch `GET /envelopes/{id}/manifest` only for an authorized known envelope. Verify a signed response against a pinned regional verification key and purpose. Example claims `{"aud":"bareed","workspace":"w1","envelope":"e1","version":7,"purpose":"agreement","sha256":"…","certificate_sha256":"…","policy":5,"exp":1797509100}`. Bind account and artifact, enforce freshness, and compare local digest. Distinguish review, final agreement and certificate. Reject arbitrary sender URLs and unauthenticated hash lookup.
3. Cache by account, workspace, message, attachment ID, digest, purpose, policy and trust version. Invalidate on replacement, account switch, expiry, revocation or cancellation. Before displaying a late result or activating an action compare current selection and bytes again. Keep certificate subject type and workflow state beside the badge.

| First applicable outcome | Badge |
|---|---|
| Authenticated expected digest mismatch, proven covered-byte change or forbidden later edit | تم التعديل / Modified |
| Known invalid signature or certificate, revocation, stale required evidence, parse budget or incomplete check | تعذر التحقق / Unavailable, with specific reason |
| Intact, all required signatures trusted under fresh policy and matching authenticated artifact | موثّق / Verified |
| Intact, verified signature mathematics and allowed changes with unestablished trust or missing independent binding | موقّع / Signed, with limitation |
| Other verification failure | تعذر التحقق / Unavailable |

Ordinary unsigned attachments have no badge. A link-only invitation shows a separate authenticated review action with no PDF trust claim. Review & Sign / مراجعة وتوقيع opens only an authenticated regional route matching the active grant and review hash. View Certificate / عرض الشهادة fetches and checks the independently sealed certificate against the expected agreement and certificate hashes. Verify Signatures / التحقق من التوقيعات reruns local checks. If a 20-signer history exceeds 16 previous xrefs, keep the local result unavailable. Offer an explicit regional report only for a matching authorized stored artifact, separately labeled. Never silently upload mail or loosen limits.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Start with opt-out after queuing, template rejection, scanner fetch, delayed receipt after void and forbidden foreign routing. No transport status may grant access or mark Delivered.
2. Test replayed IDV session, failed liveness, mismatched person, missing consent, deletion schedule and national eID floor. Assert the application receives no raw scan in the ordinary flow.
3. Test amount, merchant and currency substitution, forged return, authorization-only status, replayed capture, capture after void, duplicate refund and chargeback. Reject self-witness, wrong subject hash, out-of-order ceremony and unsupported notary.
4. Exercise all four badges with same-name different bytes, spoofed sender, stale trust, revoked signer, inactive grant, forged manifest, switched accounts, cancellation, attachment limits and swapped certificate. Assert zero network calls from the parser and no upload on over-budget failure.

**Cross-story fixture gate.** Route a paid witnessed agreement through Bareed. Check 20-signer bytes with the bounded service verifier and expect local Unavailable when attachment limits are exceeded. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `delivery.dispatch`, `idv.result`, `payment.reconcile`, `witness.bind` and `bareed.verify` with method class, elapsed time, decision, evidence freshness bucket and cap code. Exclude email, phone, capture links, processor references, card information, mail subjects and attachment bytes.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] Each adapter is independently gated by domestic approval, purpose and consent. Inbound duplicate events have no repeated effect.
- [ ] An unpaid or unwitnessed required action cannot complete. Identity evidence remains minimal and protected.
- [ ] Bareed renders all four bilingual states with specific reasons. No stale, substituted or over-budget attachment receives a trusted badge.
- [ ] The three actions enforce regional and hash binding. Disabling a provider preserves reconciliation, refunds and read-only evidence.

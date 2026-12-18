# S08-03 · Envelope service, routing and Certificate of Completion

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P0 · regional service and evidence publication |
| Owner | Sign service, data platform and compliance |
| Dependencies | S00-02 CI, regional identity, Drive immutable versions and transactional outbox. S08-01/02 for publishing and S08-05 for production custody. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a contract owner, I want to route approvals and signatures in order or together and receive a verifiable bilingual record of the outcome.

**AR** بصفتي مسؤولًا عن العقد، أريد توجيه الموافقات والتوقيعات بالتتابع أو بالتوازي والحصول على سجل ثنائي اللغة يمكن التحقق منه.

## Affected Repos / Crates / Files

- Maktab · add `crates/maktab-sign-service/src/{envelope,routing,lease,audit,certificate,reminders}.rs`, `tests/{transitions,isolation,crash_recovery}.rs`, `crates/maktab-server/src/sign/routes.rs` and `crates/maktab-server/migrations/0803_sign.sql`.
- Add `crates/maktab-protocol/src/sign/{commands,events}.rs`, `crates/maktab-sdk/src/sign/envelopes.rs` and `crates/maktab-web/src/sign/timeline.rs`.
- Wathaeq `8c2936d` · consume `wathaeq-core/src/writer.rs:232` PdfBuilder and planned signature modules for agreement and independent certificate. No in-place updates to released artifacts.

## Concrete Technical Design

### 1. Encode lifecycle and authorization

```rust
enum State { Draft, Sent, Delivered, Finalizing, Completed, Declined, Voided, Expired }
trait EnvelopeStore {
    async fn apply(&self, scope: Scope, expected: Version, cmd: Command,
                   idem: CommandKey) -> Result<Receipt>;
    async fn claim_head(&self, slot: SlotRef, head: u64) -> Result<FencedLease>;
    async fn promote(&self, lease: FencedLease, blob: VerifiedArtifact) -> Result<Receipt>;
}
```

| From | Guarded operation | Result |
|---|---|---|
| Draft | Authorized sender freezes vetted source, group graph, slots, fields, terms, policy and deadline | Sent, first invites queued |
| Sent | First active recipient opens after deliberate authenticated redemption | Delivered |
| Delivered | All mandatory actions, payment and witness gates committed before deadline | Finalizing |
| Finalizing | Agreement and certificate verify, head and fence unchanged | Completed |
| Sent / Delivered | Active required recipient declines, sender voids, or deadline reached | Declined / Voided / Expired |
| Finalizing | Explicit emergency void before publication | Voided |

Every terminal state is immutable. Reject unlisted transitions. Use server time under lock before any live action, so expiry wins when due. Entering Finalizing freezes that deadline decision. Failures remain retryable there. A void invalidates pending work without erasing signed history. Corrections use a linked new draft.

Groups are ordered barriers with concurrently active slots inside a group. Support Needs to Sign, Needs to Approve, Receives a Copy (CC), In-Person Signer, Witness and Remote Notary. Approval records consent without fabricating a PDF signature. CC receives completion access only and never blocks. Isolate host and in-person sessions. Require a different verified identity, jurisdictional enablement, named predecessor and evidence digest for witness/notary. Reject impossible graphs and disabled roles before send.

### 2. Store and serialize work

```sql
CREATE TABLE sign_envelope (
 workspace_id uuid NOT NULL, id uuid NOT NULL, state text NOT NULL,
 version bigint NOT NULL DEFAULT 0, head_seq bigint NOT NULL DEFAULT 0,
 fence bigint NOT NULL DEFAULT 0, lease_until timestamptz, expires_at timestamptz NOT NULL,
 original_sha bytea NOT NULL, prepared_sha bytea, policy_ref uuid NOT NULL,
 PRIMARY KEY(workspace_id,id),
 CHECK(state IN ('Draft','Sent','Delivered','Finalizing','Completed','Declined','Voided','Expired'))
);
CREATE TABLE sign_slot (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, id uuid NOT NULL,
 group_no int NOT NULL CHECK(group_no>0), role text NOT NULL, generation bigint NOT NULL,
 identity_ref uuid NOT NULL, assurance text NOT NULL, status text NOT NULL,
 PRIMARY KEY(workspace_id,envelope_id,id),
 FOREIGN KEY(workspace_id,envelope_id) REFERENCES sign_envelope(workspace_id,id)
);
CREATE TABLE sign_event (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, seq bigint NOT NULL,
 id uuid NOT NULL, at_utc timestamptz NOT NULL, kind text NOT NULL,
 event_ref uuid NOT NULL, prev bytea NOT NULL, digest bytea NOT NULL,
 PRIMARY KEY(workspace_id,envelope_id,seq), UNIQUE(workspace_id,id),
 FOREIGN KEY(workspace_id,envelope_id) REFERENCES sign_envelope(workspace_id,id),
 CHECK(octet_length(prev)=32 AND octet_length(digest)=32)
);
CREATE TABLE sign_revision (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, seq bigint NOT NULL,
 op_id uuid NOT NULL, blob_ref uuid NOT NULL, sha bytea NOT NULL, parent_sha bytea,
 PRIMARY KEY(workspace_id,envelope_id,seq), UNIQUE(workspace_id,op_id),
 FOREIGN KEY(workspace_id,envelope_id) REFERENCES sign_envelope(workspace_id,id)
);
ALTER TABLE sign_envelope ENABLE ROW LEVEL SECURITY;
ALTER TABLE sign_envelope FORCE ROW LEVEL SECURITY;
CREATE POLICY isolate ON sign_envelope
 USING (workspace_id=current_setting('app.workspace_id',true)::uuid)
 WITH CHECK (workspace_id=current_setting('app.workspace_id',true)::uuid);
```

Mirror the policy on child tables. Include a durable command receipt unique on workspace, actor, route and key with body digest and response. Add a partial due-time index on active envelopes and due outbox jobs. Revoke UPDATE/DELETE on events from runtime roles. Keep region on the immutable workspace and check matching deployment on each load.

Serialize actions with SELECT FOR UPDATE and append events and outbox atomically. Allow parallel data entry. For a signature, increment the lease fence, persist op, slot generation, input digests and base sequence, release the transaction, prepare and show exact bytes, then authorize externally. Re-lock, compare fence, generation, policy, state, deadline and head, verify immutable uploaded object, insert revision and advance slot atomically. On unknown provider outcome reconcile by op ID. A stale actor reviews and authorizes the new head. Garbage-collect unreferenced uploads only after reconciliation and retention checks.

### 3. Expose commands and evidence

```http
POST /v1/sign/envelopes
Idempotency-Key: 27f10

{"source":{"version":"v7"},"groups":[["r1","r2"],["r3"]],"slots":[{"id":"r1","role":"sign"},{"id":"r2","role":"approve"},{"id":"r3","role":"sign"}],"policy":"acceptance","expires_at":"2027-01-12T12:00:00Z"}
```

Return 201 `{"id":"e1","state":"Draft","version":1}`. `GET /envelopes/{id}` returns scoped status and ETag. `POST /envelopes/{id}/actions/{action}` supports send, resend, remind, reassign, prepare, authorize, commit, approve, decline and void. Authenticate sender authority independently of recipient Signer capability. Use bounded bilingual messages, locale-aware reminder schedules and quiet hours. Resend rotates single-use links. Only the sender can delegate an unsigned slot at equal or higher assurance. Increment generation and cancel all old grants. A frozen visible identity change requires reissue. Emit `{"v":1,"id":"ev9","type":"envelope.completed","envelope":"e1","seq":9,"region":"me","at":"2026-12-17T12:00:00Z"}` after commit.

### 4. Produce two independent artifacts

Chain events with SHA256 of the literal UTF-8 domain `sign-event-v1`, previous 32 bytes (zero genesis), then RFC 8785 canonical event bytes excluding hash fields. Include sequence, opaque actor, UTC, recipient role, action, revision digest, assurance, consent locale/version/hash and encrypted evidence references. Anchor periodic signed roots in regional immutable storage. Keep KSA audit domestically at least 12 months and support holds, subject export, correction records and incident review.

For each electronic acceptance freeze a canonical manifest with the reviewed source, settled field and attachment digests, applicable fee terms and consent version. Bind its hash and the participant identity reference into the action event. Place a checkpoint covering those events in a predeclared evidence field before the organizational seal. For a mixed route preserve earlier locks and require a closing seal over any later acceptance values. The certificate identifies the revision each individual authorized.

Standard acceptance uses an organization seal over the filled agreement. Individual routes use each person's authorized credential. Freeze `agreement.sealed` and the chain head after final verification. Render a separate Arabic/English شهادة إتمام التوقيع / Certificate of Completion with original and final SHA-256, cutoff, roles, times, subject kinds, assurance and consent timeline. QR carries only a regional opaque locator. Require authentication and digest comparison. Use a separate `/FT /Sig /V 41 0 R` with `/Type /Sig /SubFilter /ETSI.CAdES.detached /ByteRange [0 A B C] /Contents <...>`, organizational AP and required TSA/DSS. Verify both blobs before publishing pointers and appending completion with both hashes. The certificate never includes its own final hash. Serve `GET /envelopes/{id}/agreement` and `/certificate` only to eligible identities.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Generate all state/command pairs, reject illegal and terminal mutations. Race send replay, two signers, void, decline and expiry with a frozen clock. Assert one winning transition and outbox effect.
2. Run groups [A,B] then [C], in-person isolation, CC retries, revoked old link, reassignment during authorization, self-witness and premature notary. Check no delivery status from mail scanners.
3. Crash after upload, provider acceptance, chain append and certificate generation. Resume with the same IDs. Assert no double signature, orphan publication or duplicate notification.
4. Cross-workspace SQL read/write and job claims fail. Edit or truncate an audit event, replace certificate QR or swap final blob and require chain or manifest failure. Restore a KSA snapshot in Jeddah and verify offline.

**Cross-story fixture gate.** Exercise hybrid routes including an organization-sealed acceptance and a separate individual-certificate sequence. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `env.transition`, `route.release`, `lease.claim`, `audit.anchor` and `cert.publish` with prior/next state, queue delay, fence and retry outcome. Alert on stalled finalization, orphan lease age and checkpoint failure. Never log reasons typed by signers.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] Transitions and group barriers are deterministic under race and retry. No terminal action reopens an envelope.
- [ ] Earlier signatures remain intact through delegation and ordered commits. Partial or voided work never appears completed.
- [ ] The separately sealed bilingual certificate verifies to a specific chain cutoff and exact agreement.
- [ ] Tenant isolation, restoration and outbox recovery pass. Pausing dispatch preserves evidence and authorized downloads.

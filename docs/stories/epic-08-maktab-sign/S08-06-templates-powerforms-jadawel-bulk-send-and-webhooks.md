# S08-06 · Templates, PowerForms, Jadawel bulk send and webhooks

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P1 · automation after ordinary send and review are stable |
| Owner | Sign automation and Jadawel import teams |
| Dependencies | S08-03 commands and outbox, S08-04 fields and guest sessions, S00-02 CI and sandbox. Provider gates remain in force. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As an operations manager, I want to publish reusable forms, validate a recipient workbook before sending, and retry failed rows without sending duplicates.

**AR** بصفتي مديرًا للعمليات، أريد نشر نماذج قابلة لإعادة الاستخدام ومراجعة جدول المستلمين قبل الإرسال وإعادة محاولة الصفوف الفاشلة دون تكرار الدعوات.

## Affected Repos / Crates / Files

- Jadawel `12c0e94` · consume `crates/jadawel-core/src/lib.rs:29`, `parser/mod.rs:15–74`, `parser/xlsx.rs:1116–1125`, `parser/csv.rs:272` and `model.rs:567` under that source root. Keep formula evaluation out of the worker.
- Maktab · plan `crates/maktab-sign-service/src/{templates,powerforms,bulk,webhooks}.rs`, `crates/maktab-server/src/workers/sign_import.rs`, `crates/maktab-server/migrations/0806_automation.sql`, `crates/maktab-protocol/src/sign/automation.rs`, `crates/maktab-sdk/src/sign/embedded.rs`, `crates/maktab-web/src/sign/bulk.rs` and `docs/api/sign.openapi.yaml`.
- Add `crates/maktab-sign-service/tests/{bulk_fixtures,webhook_delivery,powerform_abuse}.rs` with synthetic Arabic and English workbooks.

## Concrete Technical Design

### 1. Freeze template, form and embedded session

```rust
trait Importer {
    fn preview(&self, bytes: &[u8], kind: AllowedFormat, map: &RoleMap,
               limits: &SecurityLimits) -> Result<DryRun>;
}
trait Automation {
    async fn instantiate(&self, version: TemplateRef, roles: RoleBindings,
                         key: CommandKey) -> Result<EnvelopeRef>;
    async fn dispatch_row(&self, job: JobRef, row: u32) -> Result<RowReceipt>;
}
```

A published template version freezes source blob and hash, role graph, field IDs and coordinates, conditional rules, localized messages, assurance and expiry. Keep drafts mutable until publication. New edits clone to a new version. Bind role values without mutating the template. Instantiate the same preallocated PDF plan as ordinary send, including `/AcroForm << /SigFlags 3 /NeedAppearances false /Fields [...] >>`, role-specific `/FT /Sig`, `/AP /N` and FieldMDP lock lists. Validate changed page anchors before dispatch. Never reuse another recipient's signed bytes or activation.

`POST /templates` creates a draft. `POST /templates/{id}/versions {"draft_version":6}` publishes an immutable version. A PowerForm pins one published version, opaque slug, locale, expiry, allowed input roles, domain rules and quotas. Public browser GET `/forms/{slug}` displays a nonsensitive landing page only. `POST /powerforms/{id}/starts` verifies human challenge, contact, rate limits and eligibility before atomically reserving quota and creating one envelope. Enforce per-form, workspace, address and privacy-preserving client limits. Return a uniform pending response on repeat contact. Revocation closes starts without changing existing agreements.

`POST /embedded-sessions {"envelope":"e1","slot":"r1","origin":"https://customer.example"}` requires a scoped integration principal and verified recipient binding. Return a short-lived one-use launch code. Bind exact registered HTTPS parent, nonce and audience. Limit CSP frame-ancestors, verify postMessage origin and source, and use top-level authentication if required. Never expose approval tokens to the parent. Generate OpenAPI 3.1 for all resources, security scopes, cursors, examples, callback types, error codes and retry semantics. Contract-test generated SDK and webhook fixtures.

### 2. Parse without formulas or side effects

```rust
let hint = match format { Xlsx => "import.xlsx", Csv => "import.csv" };
preflight_package_or_csv(bytes, format, limits)?;
let workbook = jadawel_core::parse_bytes(bytes, Some(hint), limits)?;
require_exact_format(&workbook, format)?;
reject_formulas_and_active_content(&workbook)?;
```

Use a network-free, resource-capped worker. Bound bytes, ZIP entries, expansion, XML depth, cells, shared strings, rows and wall time. Inspect ZIP paths, content types, relationships and worksheet XML with namespace awareness. Reject macros, external links, hidden or ambiguous sheets, formula elements including shared/array followers and cached results, defined expressions and unsupported data connections. Reject ODS/TSV and extension mismatches even if auto-detected. For CSV enforce explicit delimiter and encoding, reject formula-like cells after whitespace/control normalization and inspect original text before coercion. Accept a leading plus only in a strictly validated international phone field. No `evaluate_formula_str`, `recalculate_workbook`, active links or spreadsheet engine fallback. Use synthetic hints because parsing traces filenames.

Map bilingual headers to stable role and field keys. Require unambiguous normalized columns, plain-text contacts, locale, preserved leading zeros and required values. Flag duplicates for explicit resolution. Require text source for precision-sensitive identifiers. Escape formula prefixes in exported reports. Preview contains masked targets, row numbers, errors and valid counts. No envelopes, invitations or provider operations during preview. Pin source digest, template version, policy, role mapping and selected valid rows. Expire uploads and previews under regional policy.

### 3. Make fan-out idempotent

```sql
CREATE TABLE sign_template_version (
 workspace_id uuid NOT NULL, template_id uuid NOT NULL, version int NOT NULL,
 manifest_ref uuid NOT NULL, sha bytea NOT NULL, PRIMARY KEY(workspace_id,template_id,version)
);
CREATE TABLE sign_bulk_job (
 workspace_id uuid NOT NULL, id uuid NOT NULL, template_id uuid NOT NULL, version int NOT NULL,
 preview_sha bytea NOT NULL, selection_sha bytea, expires_at timestamptz NOT NULL,
 PRIMARY KEY(workspace_id,id),
 FOREIGN KEY(workspace_id,template_id,version) REFERENCES sign_template_version(workspace_id,template_id,version)
);
CREATE TABLE sign_bulk_row (
 workspace_id uuid NOT NULL, job_id uuid NOT NULL, row_no int NOT NULL,
 state text NOT NULL, input_ref uuid NOT NULL, envelope_id uuid, attempts int NOT NULL DEFAULT 0,
 PRIMARY KEY(workspace_id,job_id,row_no), UNIQUE(workspace_id,envelope_id),
 FOREIGN KEY(workspace_id,job_id) REFERENCES sign_bulk_job(workspace_id,id),
 FOREIGN KEY(workspace_id,envelope_id) REFERENCES sign_envelope(workspace_id,id)
);
CREATE TABLE sign_delivery (
 workspace_id uuid NOT NULL, subscription_id uuid NOT NULL, event_id uuid NOT NULL,
 state text NOT NULL, due_at timestamptz NOT NULL, attempts int NOT NULL DEFAULT 0,
 PRIMARY KEY(workspace_id,subscription_id,event_id),
 FOREIGN KEY(workspace_id,event_id) REFERENCES sign_event(workspace_id,id)
);
```

`POST /bulk/preview {"upload":"u1","template":"t1","version":3,"map":{"email":"r1.email"}}` returns `{"job":"j1","valid":49,"invalid":1,"preview_sha":"…"}`. `POST /bulk/{id}/dispatch {"preview_sha":"…","rows":[2,3]}` verifies expiry and pinned selection and returns 202. Claim rows with short locks and SKIP LOCKED. Atomically create envelope, bind row and enqueue send under a deterministic job/row command key. Skip committed rows. Pause on quota exhaustion. `GET /bulk/{id}/rows?cursor=…` returns scoped status and error codes. `POST /bulk/{id}/retry` retries transient failures only. Changed input needs a new preview.

### 4. Deliver exact events at least once

```http
Sign-Timestamp: 1797508800
Sign-Key-Id: k2
Sign-Signature: v1=<lowercase hex>

{"v":1,"id":"ev1","type":"envelope.completed","envelope":"e1","seq":17,"region":"me","at":"2026-12-17T12:00:00Z"}
```

`POST /subscriptions` registers verified HTTPS destinations, event filters and a regional KMS secret reference. Deny redirects, private or metadata addresses and unapproved region routes. Validate resolved address at connection and bind TLS hostname. Deliver HMAC-SHA256 over timestamp ASCII, dot, exact body bytes with bounded rotation overlap. Receiver checks key ID, ±300 seconds and constant-time MAC before parsing, then dedupes event ID per subscription durably. Accept 2xx, retry network, 408, 429 and 5xx with capped jitter and bounded Retry-After. Dead-letter permanent errors or exhausted attempts. `POST /deliveries/{id}/replay` requires administration, records reason, keeps body and event ID and re-signs at a fresh timestamp. Reconcile out-of-order sequence via scoped GET. No raw recipient data in events.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Write red tests for hidden formulas, stale cached XLSX values, shared formula followers, malicious ZIP, CSV control prefixes, literal +966 phone, leading zeros, duplicate Arabic headers and oversized cells. Assert zero evaluator and network calls.
2. Change a template after preview, expire upload, revoke PowerForm mid-start, race last quota unit, spoof iframe origin and reuse launch code. Verify pinned instances remain unchanged.
3. Kill workers before and after row commit, then retry from two workers. Assert exactly one envelope and initial invite command per valid selected row. Invalid rows remain unsent.
4. Use a fixed HMAC test vector and clock. Mutate one byte, timestamp, key ID and recipient destination. Exercise DNS changes, redirect, 429, consumer timeout, replay, key rollover and out-of-order delivery.

**Cross-story fixture gate.** Dispatch one workbook row for each routing size and verify its independently produced PDF and event sequence. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `bulk.preflight`, `bulk.preview`, `bulk.dispatch`, `form.start` and `hook.attempt` with format, counts, HTTP status class, retry number, quota decision and DLQ age. Never log cells, upload paths, webhooks, customer URLs or secrets.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] Templates and PowerForms create immutable role-bound instances with quota and revocation controls.
- [ ] XLSX and CSV preview cannot execute formulas or send invitations. Confirmed valid rows dispatch exactly once at the business level.
- [ ] Retries and replay preserve event identity. Signed delivery, isolation and embedded-session origin tests pass.
- [ ] OpenAPI and SDK fixtures agree. Dispatch can pause and resume without duplicate envelopes or webhook data loss.

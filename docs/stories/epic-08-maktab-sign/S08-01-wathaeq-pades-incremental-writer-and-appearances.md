# S08-01 · Incremental PAdES writer and bilingual appearances

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P0 · PDF foundation before signature issuance |
| Owner | Wathaeq PDF core and rendering |
| Dependencies | S00-01 pins and fonts, S00-02 CI. Use fixture CMS until S08-02 and S08-05 integrate. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a sender, I want an Arabic stamp and each new signature to appear exactly where I placed them while earlier signed bytes stay intact.

**AR** بصفتي مُرسِلًا، أريد أن يظهر الختم العربي وكل توقيع جديد في الموضع الذي اخترته مع بقاء البايتات الموقّعة سابقًا دون تغيير.

## Affected Repos / Crates / Files

- Wathaeq `8c2936d` · extend `wathaeq-core/src/writer.rs:1258–1390`, `src/security.rs:1595`, `src/lib.rs`, `src/limits.rs` under the same crate. Extend `tests/adversarial.rs:502` and incremental tests in `writer.rs:1744–1985`.
- Add `wathaeq-core/src/signature/{mod,prepare,appearance,locks}.rs`, `tests/signature_incremental.rs`, `tests/fixtures/signature/` and renderer appearance goldens in `wathaeq-render/tests/`.
- Maktab · plan `crates/maktab-protocol/src/sign/layout.rs` and `crates/maktab-sign-service/src/spool.rs`. The engine has no SQL, network or signing credentials.

## Concrete Technical Design

### 1. Prepare one immutable revision

```rust
trait RevisionWriter {
    fn prepare(&self, base: &VerifiedBase, plan: &FieldPlan,
               capacity: HexCapacity) -> Result<PreparedRevision>;
    fn embed(&self, prepared: PreparedRevision, cms_der: &[u8]) -> Result<Candidate>;
}
enum HexCapacity { KiB32, KiB64 }
```

Keep `PreparedRevision` opaque, single-use and bound to base SHA-256, generation, plan digest, spool length, signature object, slot offsets and range digest. Verify the latest xref and historical generation map without repair. Reject encrypted input, duplicate fields, XFA, active content, ambiguous hybrids, malformed /Prev or over-budget revisions. Keep /Root, /Info and both raw /ID values. Extend the existing writer with a trailer context and offset-recording sink for both table and stream paths. Preserve absence of /ID where lawful. Never regenerate IDs per signature. Keep the base API for callers outside signing.

Before the first signature, allocate every future field, widget, page /Annots reference and seal slot. Validate existing permissions on imported signatures before any change. Use stable names and references. This illustrative first certification references the same dictionary as /V and /Perms.

```text
1 0 obj << /Type /Catalog /Pages 2 0 R /AcroForm 8 0 R /Perms << /DocMDP 20 0 R >> >> endobj
8 0 obj << /Fields [10 0 R 11 0 R] /SigFlags 3 /NeedAppearances false >> endobj
10 0 obj << /Type /Annot /Subtype /Widget /FT /Sig /T (r1.sig) /P 3 0 R
 /Rect [36 80 206 140] /F 4 /V 20 0 R /AP << /N 21 0 R >>
 /Lock << /Type /SigFieldLock /Action /Include /Fields [(r1.sig)] >> >> endobj
20 0 obj << /Type /Sig /Filter /Adobe.PPKLite /SubFilter /ETSI.CAdES.detached
 /M (D:20261217100000Z) /ByteRange [0 A B C] /Contents <0000...>
 /Reference [<< /Type /SigRef /TransformMethod /DocMDP
 /TransformParams << /Type /TransformParams /V /1.2 /P 2 >> >>
 << /Type /SigRef /TransformMethod /FieldMDP /Data 1 0 R
 /TransformParams << /Type /TransformParams /V /1.2 /Action /Include /Fields [(r1.sig)] >> >>] >> endobj
```

Only the first authorized certification installs DocMDP. Subsequent approvals use FieldMDP for their own settled fields, respecting cumulative locks. Do not certify over prior signatures or add new visible fields under P=2. Permit only approved form-fill and signing changes plus separately validated DSS/time maintenance.

### 2. Serialize and embed

Append a separator if needed and emit uncompressed signature dictionary, updates, xref, trailer with /Prev, startxref and EOF. Track slots at emission. Use checked u64 arithmetic and existing writer limits including u32 xref-stream offsets. A = offset of `<`, B = byte after `>`, C = length − B. Patch three 20-byte space-padded decimal slots before hashing `base_and_append[0..A] || base_and_append[B..]`. A 32–64 KiB ASCII hex reservation holds 16–32 KiB DER. Validate a single DER length, uppercase-hex encode and right-pad zero pairs. Recheck frozen digest before and after embedding. On overflow abandon the attempt and reauthorize a fresh larger layout. No truncation, compact save, mutable source or caller-selected offset. Final promotion requires independent verification.

### 3. Draw the same appearance on each platform

Use local Form XObject `/Subtype /Form /BBox [0 0 170 60] /Resources << /Font << /F1 30 0 R >> /XObject << /Stamp 31 0 R >> >>`. Bracket drawing with `q`, clip and restore `Q`. Apply inverse CropBox, UserUnit and Rotate transform once. Shape logical Arabic and Latin runs through the pinned font pack, preserve combining marks, embed a subset Type0/CID font, ToUnicode and logical ActualText for complex clusters. Reject missing glyphs before approval. Normalize bounded ink points to cubic Bézier `c` segments, round caps and joins. Decode PNG locally, strip metadata, split unpremultiplied DeviceRGB from equal-sized 8-bit DeviceGray `/SMask 32 0 R`. Refuse oversized or malformed input. Opaque organizational artwork cannot confer certificate status.

### 4. Integrate the spool

```sql
CREATE TABLE sign_prepare (
  workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, op_id uuid NOT NULL,
  fence bigint NOT NULL, base_seq bigint NOT NULL, base_hash bytea NOT NULL,
  range_hash bytea NOT NULL CHECK (octet_length(range_hash)=32),
  spool_ref uuid NOT NULL, expires_at timestamptz NOT NULL,
  PRIMARY KEY(workspace_id,op_id), UNIQUE(workspace_id,envelope_id,fence),
  FOREIGN KEY(workspace_id,envelope_id) REFERENCES sign_envelope(workspace_id,id)
);
```

Apply this integration migration after S08-03 creates `sign_envelope`. Claim a monotonic lease under row lock and release before signing. Compare fence, sequence, active slot and expiry at promotion. Expire unreferenced spools. `POST /envelopes/{id}/actions/prepare {"slot":"r1","base_seq":4,"layout_version":2}` returns 202 `{"op":"p1","state":"preparing"}`. Only workers see the spool. Internal event `{"type":"revision.prepared","op":"p1","base_seq":4}` stays off public webhooks. External subscribers see the committed action only.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Start with failing /ID preservation for classical and stream trailers, a nonzero generation, missing final newline and a fake placeholder in page text. Verify exact prefix and xref offsets.
2. Exercise maximum slot, one-byte overflow, zero padding, duplicate use, stale lease, interrupted spool and invalid field name. Assert no partial artifact is addressable.
3. Compare 0/90/180/270° rotated pages with nonzero CropBox, transparent edges on dark backgrounds, disconnected strokes and mixed RTL text. Fuzz xref, rectangle and PNG budgets.
4. Reject a second certification, newly added widget under P=2, inherited lock bypass and changes to a prior appearance resource.

**Cross-story fixture gate.** Run against signed fixture CMS from the PKI harness and then against approved remote samples. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `pdf.prepare`, `pdf.appearance`, `pdf.embed` and `pdf.promote` with xref style, revision number, reservation size, elapsed time and outcome. Count overflow, budget rejection and abandoned spools. Never log captured ink or stamp bytes.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] Both trailer styles preserve original IDs, object generations, startxref linkage and every earlier byte.
- [ ] Only reserved hex changes after approval. Overflow or lease loss publishes nothing.
- [ ] Arabic text, transparent stamps and pen strokes match approved goldens in both viewers.
- [ ] Cryptographic and lock fixtures pass before enabling promotion. Disabling writes leaves existing files readable.

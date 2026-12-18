# S08-04 · Field Placement Studio and accountless signing

## Metadata

| Item | Plan |
|---|---|
| Epic | 08 · Maktab Sign / توقيع |
| Status | Proposed implementation plan · 2026-12-17 |
| Delivery | P0 · core fields and guest flow, P1 · advanced rules and payment integration |
| Owner | Web, desktop, mobile and SDK teams |
| Dependencies | S00-01 font packs, S00-04 auth clients, S08-01 layout and S08-03 sessions. S08-05 and S08-07 enable gated assurance and payment methods. |
| Design | [System design](../../system-design/08-maktab-sign-system-design.md) · [Platform](../../spec/00-master-platform-spec.md) · [Residency](../../spec/01-ksa-me-residency-compliance.md) · [Parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As an Arabic or English speaker, I want to place fields accurately and sign on my phone without creating an account or losing the document context.

**AR** بصفتي مستخدمًا للعربية أو الإنجليزية، أريد وضع الحقول بدقة والتوقيع من هاتفي دون إنشاء حساب مع إمكانية مراجعة المستند كاملًا.

## Affected Repos / Crates / Files

- Maktab · `crates/maktab-protocol/src/sign/fields.rs`, `crates/maktab-sdk/src/sign/{geometry,validation,session}.rs`, `crates/maktab-sign-service/src/{fields,guest}.rs` and `crates/maktab-server/migrations/0804_fields.sql`.
- Plan `crates/maktab-web/src/sign/{studio,review,consent}.rs`, `crates/maktab-slint/ui/sign-studio.slint`, `crates/maktab-mobile-core/src/sign.rs`, `apps/ios/Sign/Review.swift`, `apps/android/Sign/Review.kt` and bilingual catalogs.
- Wathaeq `8c2936d` · integrate `wathaeq-core/src/document.rs` page geometry, `src/limits.rs` and proposed signature appearance builder. Add cross-platform fixtures under `crates/maktab-sdk/tests/sign/`.

## Concrete Technical Design

### 1. Define field coordinates and input types

```rust
trait FieldEngine {
    fn place(&self, view: &Viewport, drag: ScreenRect) -> Result<NormalizedRect>;
    fn evaluate(&self, plan: &Plan, answers: &Answers, slot: SlotRef) -> Result<VisibleSet>;
    fn freeze(&self, approved: &VisibleSet, head: Digest32) -> Result<FieldManifest>;
}
```

Studio supports role colors with text labels, page thumbnails, drag/drop, keyboard move, resize, duplicate, delete, undo, numeric position, snap, zoom and recipient preview on web and desktop. Keep document orientation independent of panel direction. Bind page by stable slot ID. Invert zoom, scroll, device scale, rotation and UserUnit for all four corners. Store unrotated top-left CropBox millionths. For normalized fractions x,y,w,h and PDF crop [l,b,r,t], emit `[l+xW, t-(y+h)H, l+(x+w)W, t-yH]` with W=r−l and H=t−b. Reject NaN, empty, off-page, ambiguous overlaps and orphan slots. Reprojection error must be within one preview pixel.

```json
{"id":"f7","page_slot":"p2","role":"r1","kind":"stamp","rect_ppm":[90000,220000,240000,120000],"visible_if":{"eq":["entity","company"]},"required_if":{"eq":["entity","company"]},"style":{"font_pack":"ar-v1","dir":"rtl"}}
```

| Kind | Frozen behavior |
|---|---|
| Signature, initials, Arabic company stamp | Draw normalized Bézier ink, type using approved Arabic calligraphic or Latin script fonts, or upload sanitized PNG. Use a distinct credential slot for a certificate seal. |
| Date Signed, Full Name, Title, validated text | Server time and disclosed display zone, verified or editable source by policy, grapheme limits, safe structured validation and localized display. |
| Checkbox, dropdown, radio group | Stable option IDs, explicit export states and server-side selection bounds. |
| Calculated and conditional | Typed acyclic AST with bounded depth and node count, checked decimal arithmetic and explicit rounding, no JavaScript or workbook formulas. |
| Attachment request, payment | Upload to regional quarantine, require scan and content hash. Bind manifest and confirmed amount/currency to the action. Block dependent signature until processor confirmation. |

Evaluate by dependency order on client and server. Disallow later-role or uncommitted parallel dependencies, cycles, forbidden data references and conflicting required rules. Discard hidden values and recompute before approval. Persist expression version and result digest. Predeclare widgets before certification. Use `/FT /Tx`, `/FT /Btn`, `/FT /Ch` and `/FT /Sig` according to field semantics. A signature uses `/Subtype /Widget /Rect [...] /AP << /N 81 0 R >> /Lock << /Action /Include /Fields [(r1.sig) (r1.name)] >>`. Use a clipped Form XObject with embedded font subsets, ToUnicode, RGB stamp and grayscale /SMask. Avoid viewer scripts and post-signature widget flag changes. Keep inactive fields blank. Lock only finalized values.

### 2. Persist the plan and issue scoped access

```sql
CREATE TABLE sign_field (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, id uuid NOT NULL,
 slot_id uuid NOT NULL, page_slot uuid NOT NULL, version bigint NOT NULL,
 x int NOT NULL, y int NOT NULL, w int NOT NULL, h int NOT NULL, spec jsonb NOT NULL,
 PRIMARY KEY(workspace_id,envelope_id,id,version),
 FOREIGN KEY(workspace_id,envelope_id,slot_id) REFERENCES sign_slot(workspace_id,envelope_id,id),
 CHECK(x>=0 AND y>=0 AND w>0 AND h>0 AND x::bigint+w<=1000000 AND y::bigint+h<=1000000)
);
CREATE TABLE sign_grant (
 workspace_id uuid NOT NULL, envelope_id uuid NOT NULL, slot_id uuid NOT NULL,
 digest bytea NOT NULL, generation bigint NOT NULL, expires_at timestamptz NOT NULL,
 consumed_at timestamptz, PRIMARY KEY(workspace_id,digest),
 FOREIGN KEY(workspace_id,envelope_id,slot_id) REFERENCES sign_slot(workspace_id,envelope_id,id)
);
```

`PUT /envelopes/{id}/fields {"version":3,"fields":[...]}` replaces a draft plan atomically, returning version and validation issues. Freeze at send. Browser route `/sign/{opaque}#grant=…` serves only a private, no-store interstitial with no third-party scripts or referrers. Strip fragment immediately into ephemeral memory. GET, HEAD and prefetch never consume a grant or record Delivered. Deliberate same-origin `POST /sessions/redeem {"locator":"…","grant":"…","csrf":"…"}` compares a keyed digest, generation and expiry under lock and consumes once via UPDATE RETURNING. Return a rotated host-only Secure, HttpOnly, SameSite session scoped to one role and short expiry. Enforce origin and CSRF on mutations. Rotate or invalidate on resend, reassign, void, expiry and completion.

### 3. Guide the signer

1. Choose language, confirm intended contact and satisfy envelope/recipient floor. Link access → access code or rate-limited email/SMS/WhatsApp OTP → passport/Iqama/Emirates ID with liveness → Nafath or UAE Pass SOP2/SOP3 where required. Select the mandated method, without treating every rung as interchangeable. Apply independent MFA for signing. Prevent account enumeration and challenge replay.
2. Display exact document, parties, disclosure and version. Capture affirmative consent in Arabic or English. Support screen-reader landmarks, keyboard focus, IME, harakat, both digit sets and accessible error summary. Start / ابدأ and Next Field / الحقل التالي follow deterministic role-specific order. Never use visual RTL reversal for PDF coordinates.
3. Support Apple Pencil, S-Pen, pointer, typed and upload alternatives. Review a server-rendered final preview with exact terms and attachment inventory. A changed head invalidates confirmation. Reconfirm the diff online before `POST /envelopes/{id}/actions/authorize {"op":"p1","consent_version":4,"preview":"v5"}`. Decline with a protected reason and explicit confirmation. For in-person handoff clear prior actor state.
4. Show pending, completed, expired, declined and voided states. Permit scoped downloads of agreement and certificate after completion. Publish `{"type":"recipient.completed","envelope":"e1","seq":8}` via the event wrapper. No answers or consent text in webhooks. Offline drafts can resume after validation. Never queue signing authorization offline.

### Storage and transport rules

DDL describes the target regional Postgres schema. Composite references include workspace identity. Enable and force RLS on each table with matching USING and WITH CHECK policies against the authenticated transaction-local workspace. Workers use scoped non-owner roles. Encrypt sensitive payloads with regional keys and use workspace-HMAC blob addresses. Publish events in the same transaction as state changes.

All HTTP paths below use the regional `/v1/sign` prefix unless marked as browser routes. Enforce role, object and recipient scope. Require `Idempotency-Key` on commands, reject key reuse with changed input (409), and check `If-Match` for versioned edits (412). An event example denotes the payload before delivery filtering. Public webhook bodies use version 1, event ID, type, opaque envelope ID, sequence, region and UTC time. Authenticate exact bytes with HMAC-SHA256 over ASCII Unix seconds, a dot and the raw body. Reject replay and unauthorized destinations.

## TDD & Interop/Security Test Plan

Write failing unit, integration, golden and security cases first. Run builds and tests only through GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzzing and CodeQL. Use synthetic documents and isolated trust roots. Collect Acrobat and local EU DSS reports on controlled runners, recording validator build, policy, trust snapshot and expected result per revision. Never send production documents to public validators.

1. Write geometry property tests across rotations, crop offsets, device scale, RTL panels, page deletion and font fallback. Compare preview and signed /Rect and /AP.
2. Exercise every field kind with hidden values, dependency cycles, cross-role access, fixed-point overflow, forged payment, infected upload and tampered client results.
3. Race scanner HEAD/GET, double redemption, stale generation, CSRF, wrong recipient, expired OTP, link forwarding and old session after void. Verify no audit of consent before explicit interaction.
4. Complete Arabic and English flows by keyboard, VoiceOver and TalkBack. Exercise stylus cancellation, typed fallback, error focus, low-memory tiled preview, network loss and stale-head reapproval.

**Cross-story fixture gate.** Render the same source plan through web, Slint, iOS and Android and compare final appearance snapshots. For 2/5/20 signers, assert every earlier prefix and both slices of every prior /ByteRange remain byte-identical. Validate allowed approvals and reject a DocMDP P=2 page change and a FieldMDP locked-field change. Include expired with and without trusted historical proof, revoked before signing, stale OCSP, and unavailable TSA. Compare Acrobat and EU DSS outcomes by revision and trust policy. Pixel-diff the Arabic /SMask stamp, harakat, mixed English and Arabic-Indic/ASCII digits. Check RTL/LTR labels, keyboard navigation, translated errors and notifications. Exceeding an attachment budget must never grant trust.

## Tracing & File Logging

Trace `studio.validate`, `guest.redeem`, `field.evaluate`, `preview.freeze` and `guest.confirm` with field kind, rule count, locale, assurance tier, version and outcome. Suppress input values, geometry identifying marks, screenshots and URLs.

Use `tracing` spans with `request_id`, `tenant_id`, `workspace_id`, `doc_id`, `region` and `op_id` as opaque correlation fields. Write allowlisted JSON to access-controlled daily and size-rotated native/server files, monitor dropped events and flush on shutdown. Apply regional retention and encrypted storage. WASM emits redacted counters only. Exclude document text, filenames, PII, full hashes, credentials, tokens, OTPs, passwords, invite links, share capabilities, Vault keys and provider bodies. Test log redaction with canaries and forced rotation. Keep evidentiary audit records separate.

## Platform release gates

- Enforce immutable home region and direct regional links with host-only `__Host-maktab_session` and `Cache-Control: private, no-store`. Global Cloudflare serves anonymous assets only. `me.` requires 100% KSA data processing including identity for regulated flows, DGA licensing for regulated signatures, Nafath and domestic HSM/TSA. Never substitute foreign AATL or CST licensing. `ae.` requires UAE-local TDRA and UAE Pass controls. Disable unapproved processors including telemetry.
- Use CranL Riyadh/Jeddah, Germany and US regional deployments or approved OCI/GCP KSA and Azure/OCI UAE. No Fly.io GCC or AWS Bahrain/UAE dependency without revalidation. No R2 on sovereign planes. Force workspace RLS and composite foreign keys, regional KMS, AES-256-GCM objects and TLS 1.3.
- Ban `rsa ^0.9.6` and all `rsa <0.10` including transitive CMS builder features (RUSTSEC-2023-0071). Keep signing keys in external HSM/CSC custody. Align `nosos-text@c478dc8` and `rosoom-render@85cd614` across five engines. Load versioned font packs on demand.
- Use one activation per selected file for Shara2e7 and Rosoom to prevent second-argument overwrite. Use RFC 8252 verified iOS Universal Links, Android App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never send OAuth tokens to `maktab://`.
- Bound mobile region tiles and stream multi-page scan assembly. Reject regressions to 244 MiB 32 MP and 458 MiB ten-page peaks. Require revision-aware cryptographic reports for trust decisions. Gate the `tracing-appender` dependency itself and its initialization off `wasm32` in Wathaeq and Jadawel.

## Acceptance Criteria

- [ ] Placement round trips within one pixel on all rotations. Keyboard placement and bilingual review are fully usable.
- [ ] The server rejects forged values, incompatible conditions and unauthorized roles. Hidden data never enters a signed manifest.
- [ ] Scanner requests have no side effects. One grant produces one restricted session and fresh approval is required after changes.
- [ ] No-account signers can complete, decline or download within scope. Disabling advanced field creation preserves existing reviews.

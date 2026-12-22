# 02 — Office Collaboration Parity & DocuSign Parity Specification

> **Changed 2026-12-22.** Maktab offers document sharing, not a cloud drive. [Sharing only](03-sharing-only.md) wins wherever this page promises storage or file syncing.

**Status:** Frozen Product Parity Spec (incorporating all validated research + user-approved power-user parity items)

---

## Part A — Full Office Collaboration Parity (Google Workspace / Microsoft 365)

Every collaboration capability works consistently across **Web (`maktab.hamzalabs.dev`)**, **Desktop (all 5 Slint apps with `cloud` feature)**, and **Mobile (SwiftUI + Compose)**.

### 1. Real-Time Co-Authoring & Offline-First Sync
- **CRDT Core:** `Loro 1.21.1` behind a clean `CollabEngine` trait (`Yrs 0.28.2` fallback) + 36-byte binary WebSocket protocol (`maktab.collab.v1`) + durable PostgreSQL WAL + periodic snapshot compaction.
- **Offline-First:** Full offline editing via SQLite WAL (Desktop/Mobile) and IndexedDB/OPFS (Web), with deterministic merge on reconnect and non-destructive recovery branches on stale epochs.
- **Per-User Selective Undo/Redo:** Undoing reverts only the local peer's operations without reverting concurrent teammates' edits.
- **Lossless Native Preservation:** 4-part preservation architecture (immutable original file + CRDT doc + preservation manifest + native projection) guaranteeing unchanged files export byte-identical and unsupported OOXML/PDF features are never silently destroyed.

### 2. Live Presence & "Follow Collaborator" Mode
- **Presence Bar:** Top-right collaborator avatar stack (name, color, platform badge Web/Desktop/Mobile, active page/sheet/slide).
- **Canvas Cursors & Selections:** Live carets/ranges in Nosos, colored cell/range boxes in Jadawel, active shape selection & live 15–20 Hz drag ghosts in Shara2e7 & Rosoom, live pointer & annotation selection in Wathaeq.
- **Follow Collaborator Mode:** Clicking any collaborator's avatar locks your viewport to follow their scroll, active page/sheet/slide, and zoom in real time (ideal for contract reviews, diagram walkthroughs, and slide reviews); any local scroll/pan immediately exits Follow Mode.

### 3. Nosos Suggesting Mode (Live Track Changes) & Redline Parity
- **Three Editing Modes:** `Editing (تحرير)` · `Suggesting (اقتراح)` · `Viewing (عرض)`.
- **Live Tracked Suggestions:** In Suggesting Mode, insertions (`w:ins`), deletions (`w:del`), and formatting proposals (`w:rPrChange`) are authored as first-class CRDT suggestion nodes attributed to `(author_id, timestamp, suggestion_id)` with color-coded inline RTL/LTR rendering and margin suggestion cards.
- **Accept / Reject:** Per-change and bulk "Accept All / Reject All" actions (permission-gated to `Editor`/`Owner`), threaded replies on any suggestion, and faithful OOXML `<w:ins>`/`<w:del>` round-trip serialization (lifting Nosos's current tracked-changes save block once serializer + preservation tests pass).

### 4. Jadawel Multi-User Spreadsheet Parity
- **Stable Axis Identities (`RowId` / `ColId`) + Bound Formulas:** Concurrent row/column inserts and deletes deterministically rebind formula references, merges, array ranges, and comments without corrupting cell coordinates.
- **Per-User Filter Views:** Users can sort and filter any sheet locally without mutating other collaborators' views, plus save/share named Filter Views.
- **Cell & Range Protection (Locks):** Owners/Editors can lock specific sheets or cell ranges (e.g., formula columns or approved budgets) to specific roles/users/groups, enforced both in UI and server-side CRDT validation.
- **Concurrent Formula Conflict UX:** Soft "currently editing" cell indicator + non-destructive candidate preservation when two offline editors modify the same cell formula simultaneously.

### 5. Anchored Comments, `@mentions` & Side-by-Side Version Diff
- **Unified Anchors:** Persistent anchors across all 5 apps (CRDT `StickyIndex` in Nosos, `SheetId+RowId+ColId` in Jadawel, `SlideId+ShapeId` in Shara2e7, `PageId+NodeId/EdgeId` in Rosoom, `PageSlotId+normalized bbox` in Wathaeq). Deleted targets transition to `orphaned` with manual reattach — never silently misplaced.
- **Threads & Notifications:** `@mentions` (never implicitly grants access), resolve/reopen, per-doc mute, immediate in-app events + 5-minute batched email digests.
- **Non-Destructive Version History & Visual Redline Diff:** Auto-snapshots + named versions + restore-as-new-head + **Side-by-Side / Inline Visual Diff** comparing any two versions (especially Nosos contracts and Jadawel tables before sending to Maktab Sign).

### 6. Sharing, Link Controls & Cross-App PDF Export
- **Roles:** `Owner > Editor > Commenter > Viewer` + independent `Signer` capability.
- **Share Links (`/s/:token`):** Restricted / Workspace / Anyone with link, expiry, Argon2id passcode, email-OTP gate, view-only server-watermarked tiles (disable download/print), instant revocation via generation bump + auth gateway.
- **1-Click Cross-App PDF Export:** Shared rendering contract over Wathaeq `PdfBuilder` converting Nosos/Jadawel/Shara2e7/Rosoom versions into immutable PDFs → Save to Drive, Open in Wathaeq, or **Send for Signature in Maktab Sign**.

---

## Part B — Full DocuSign Parity (`Maktab Sign / توقيع`)

Built over **`wathaeq-core`** incremental PDF signing + **`maktab-sign-pki`** + external trusted signing custodians.

### 1. Envelope Lifecycle & Multi-Party Routing
- **State Machine:** `Draft → Sent → Delivered → Finalizing → Completed` plus terminal `Declined`, `Voided`, `Expired`.
- **Recipient Roles:** `Needs to Sign`, `Needs to Approve`, `Receives a Copy (CC)`, `In-Person Signer`, and **`Witness / Remote Notary`** (phase-gated role with independent identity & co-signing audit linkage).
- **Routing:** Parallel, sequential (1 → 2 → 3), or hybrid routing groups with automatic reminders, custom bilingual messages, expiry, void, resend, and sender-controlled delegation/reassignment.

### 2. Drag-and-Drop Field Placement Studio (Web + Desktop)
- **Core Fields (MVP):** Signature, Initials, **Arabic Company Stamp / Seal** (transparent `/SMask` image + optional org seal), Date Signed, Full Name, Title, RTL/LTR Validated Text, Checkbox, Dropdown.
- **Advanced Fields (Production):** File Attachment Request, Radio Groups, Formula/Calculated Fields, Conditional Visibility & Dependent Required Rules, and **Payment Collection Field** (Stripe / Mada / Apple Pay checkout completed before final signature seal).

### 3. Frictionless No-Account Signer Experience & Delivery Channels
- **Delivery Channels:** Email invitation + **SMS** + **WhatsApp Business API** delivery for signing links and reminders (critical for MENA adoption).
- **Identity Assurance Ladder (Per Envelope / Recipient):**
  1. Magic link (single-use redemption, safe against email-scanner pre-fetches)
  2. Access Code or Email/SMS/WhatsApp OTP
  3. **Gov ID Verification (IDV):** Passport / Saudi Iqama / Emirates ID document scan + biometric liveness check via pluggable IDV provider (for signers without Nafath/UAE Pass)
  4. **National eID:** **Nafath** (KSA `me.`) and **UAE Pass SOP2/SOP3** (UAE `ae.`).
- **Signing UX:** Bilingual e-sign consent disclosure, guided "Start / Next Field" stepper, Draw (Bezier / Apple Pencil / S-Pen), Type (Arabic calligraphic & Latin script fonts), Upload PNG stamp/signature, Decline with reason, download signed copy + Certificate of Completion.

### 4. Real Cryptographic PDF Signatures (PAdES) & Compliance
- **Profiles:** **PAdES-B-T** (MVP) → **PAdES-B-LT** (`/DSS` with OCSP/CRL) → **PAdES-B-LTA** (archival timestamps).
- **Multi-Signer Integrity:** Serialized incremental PDF revisions preserving every prior `/ByteRange` byte-for-byte, DocMDP (`P=2`) & FieldMDP field locking, and revision-aware cryptographic verification.
- **Explicit Distinction:** Electronic signature sealed with Maktab's organizational certificate is NEVER misrepresented as an individual's personal qualified certificate.
- **Trust & Jurisdictions:**
  - `eu.` / `us.`: GlobalSign DSS / SSL.com eSigner AATL + RFC 3161 TSA (ESIGN/UETA, eIDAS SES → AdES → EU QTSP QES).
  - `me.` (KSA): **DGA-licensed domestic Saudi provider + Nafath** (2024 Regs Art. 10/14/17).
  - `ae.` (UAE): **TDRA-listed provider + UAE Pass SOP2/SOP3** (Federal Decree-Law 46/2021).

### 5. Business Automation, Bulk Send & Bareed Integration
- **Bilingual Certificate of Completion:** Separately sealed Arabic/English PDF with original & final SHA-256 hashes, chained audit log, auth assurance levels, consent record, timestamps, and verification QR code.
- **Templates & PowerForms:** Versioned role-based reusable templates + public self-service signing links with quotas & abuse controls.
- **Bulk Send from Jadawel:** Import `.xlsx`/`.csv` via `jadawel-core::parse_bytes` (no formula execution), dry-run validation, dispatch individual tracked envelopes per row with retry reporting.
- **REST API, Embedded Signing & Webhooks:** Full OpenAPI surface + HMAC-SHA256 signed webhooks with replay/DLQ.
- **Bareed Inline Integration:** Hash-bound cryptographic verification cards inside Bareed using Wathaeq's restricted attachment profile showing 4 bilingual badges: **موثّق (Verified)** · **موقّع (Signed)** · **تم التعديل (Modified)** · **تعذر التحقق (Unavailable)** with 1-click *Review & Sign*, *View Certificate*, and *Verify Signatures*.

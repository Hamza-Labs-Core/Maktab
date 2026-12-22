# 01 — KSA Sovereignty & Compliance Specification (`me.maktab.hamzalabs.dev`)

> **Changed 2026-12-22.** Maktab offers document sharing, not a cloud drive. [Sharing only](03-sharing-only.md) wins wherever this page promises storage or file syncing.

**Target Subdomain:** `me.maktab.hamzalabs.dev` (Middle East flagship region, hosted **100% inside the Kingdom of Saudi Arabia**)  
**Companion Regions:** `eu.maktab.hamzalabs.dev` (Frankfurt), `us.maktab.hamzalabs.dev` (US East), future `ae.maktab.hamzalabs.dev` (UAE)

---

## 1. Hard Sovereignty Invariant (Zero Cross-Border Data Leakage)

For every workspace whose `home_region = "me-ksa"`:

| Asset / Flow | Required Physical Residency | Prohibited |
|---|---|---|
| Primary PostgreSQL DB & Arabic FTS index | **Riyadh, KSA** (`riyadh-1` / OCI Riyadh / GCP Dammam) | Any non-KSA read replica or control-plane dump |
| Disaster Recovery & Encrypted Backups | **Jeddah, KSA** (`jeddah-1` / OCI Jeddah) | EU/US Backblaze B2 or Cloudflare R2 |
| Document Blobs, Snapshots, Signed PDFs, Attachments | **KSA-local S3-compatible storage** (CranL KSA S3 MVP → OCI Riyadh/Jeddah Object Storage or GCP Dammam GCS) | **Cloudflare R2** (no KSA jurisdiction!) |
| KMS / Wrapping Keys & Signing HSMs | **KSA-resident KMS / HSM** | Exporting KEKs outside KSA |
| Redis / Ephemeral Presence / Queues | **Riyadh, KSA** | Cross-region fan-out |
| Rendered Previews, Thumbnails, Watermarked Tiles | **KSA-local** | Caching authenticated previews on non-KSA CDN PoPs |
| Application Logs, Audit Trail & Telemetry | **KSA-local** | Exporting PII/audit logs to US/EU SaaS observability |
| Static Anonymous App Shell (`maktab.hamzalabs.dev`) | Global Cloudflare Worker edge (pure static code, zero user data) | Storing any session/document data at the edge |
| Identity / SSO | **Default (SMB/Consumer):** Existing `auth.hamzalabs.dev` OIDC SSO (keeps 100% of documents/Drive/search/blobs/audit logs inside KSA). **Regulated KSA Enterprise/Gov:** Org-pinned **Nafath / KSA-local OIDC / Customer SAML** so even identity PII never leaves KSA. | Claiming strict NCA/PDPL identity-layer localization while using Cloudflare D1 `auth.hamzalabs.dev` without disclosure |

- **Network Enforcement:** Share links (`me.maktab.hamzalabs.dev/s/:token`) and signing links (`me.maktab.hamzalabs.dev/sign/:env`) connect directly to KSA ingress with `Cache-Control: private, no-store` on all authenticated responses.
- **Cross-Region Collaboration:** If a user traveling in London opens a `me-ksa` workspace document, their client connects directly to `me.maktab.hamzalabs.dev` — the document never moves out of KSA.

---

## 2. Saudi Regulatory Mapping & Controls

### A. Saudi PDPL (SDAIA — Personal Data Protection Law)
- **Data Localization:** All personal data (account profile, IP/audit evidence, comments, signer identity, document text) stays inside KSA for `me-ksa` workspaces.
- **Data Subject Rights (API + UI):** Bilingual Arabic/English Privacy Notice, explicit consent recording, self-service data export (JSON + native documents), correction, and deletion (respecting statutory retention / legal holds on completed signed agreements).
- **Breach Notification Readiness:** Immutable security audit trail + anomaly alerts designed to support SDAIA's **72-hour breach notification** workflow.
- **No Unlawful Cross-Border Transfer:** `me-ksa` workspaces hard-block cross-region replication, non-KSA transactional email content leakage (email notifications contain metadata/links only, never document bodies/attachments unless explicitly authorized), and non-KSA AI/analytics processors.

### B. CST (Communications, Space & Technology Commission) & NCA (National Cybersecurity Authority)
- **CST Cloud Computing Registration:** Architectural readiness for CST Cloud Computing Service Provider classification prior to commercial B2B/government sales in KSA.
- **NCA ECC & CCC-2:2024 Controls:**
  - Strict tenant isolation (PostgreSQL Row-Level Security + composite `workspace_id` foreign keys + workspace-keyed HMAC blob addressing).
  - Passkey/MFA enforcement for admins and signing operations; short-lived 5m DPoP-bound Ed25519 JWTs.
  - Encryption at rest (AES-256-GCM envelope with KSA KMS) and TLS 1.3 in transit (NCA approved cryptographic suites).
  - Tamper-evident hash-chained audit logs retained domestically (minimum 12+ months configurable per org).
  - Isolated, network-free document parsing sandboxes enforcing existing 5-engine security budgets.
  - Documented domestic DR drills (Riyadh primary → Jeddah standby, target RPO ≤5m / RTO ≤60m at Growth, RPO ≤1m / RTO ≤30m at Enterprise).

### C. DGA (Digital Government Authority) — Electronic Transactions Law (2024 Implementing Regulations)
- **Authority:** DGA is the licensing regulator (superseding older CITC/CST references).
- **Two Explicit Signature Assurance Tiers on `me.maktab.hamzalabs.dev/sign`:**
  1. **Standard Electronic Acceptance (Commercial MVP):** Authenticated signer consent + OTP + SHA-256 hash + hash-chained audit Certificate of Completion (clearly labeled as electronic acceptance; never misrepresented as a DGA qualified certificate).
  2. **Regulated Saudi Digital Signature (Article 10/14/17 Equivalent):**
     - Identity verification via **Nafath (نفاذ)** national SSO / authentication flow.
     - Explicit document-hash-bound signing authorization.
     - Cryptographic PAdES-B-LT signing through a **DGA-licensed domestic Saudi Trust Service Provider** (hosted inside KSA) + KSA-compliant timestamping.
     - Optional enterprise integration path for **SDAIA Ibram** where government deployments require it.

---

## 3. Infrastructure Progression for `me.maktab.hamzalabs.dev`

| Stage | Compute & DB | Object Storage & Backups | Compliance Posture |
|---|---|---|---|
| **MVP (Launch)** | CranL Pro/Enterprise in **`riyadh-1`** (Rust `axum` API/WS + Worker + Managed Postgres + Redis) + `protect_database` | CranL KSA S3 bucket + scheduled encrypted `pg_dump`/WAL backup pushed to **`jeddah-1`** storage | 100% KSA data residency, ultra-low Riyadh (2ms) & Jeddah (16ms) latency, ~$10–$15/mo |
| **Growth / Commercial KSA** | CranL / OCI `me-riyadh-1` HA + dedicated sandboxed worker | OCI Riyadh Object Storage + encrypted cross-city replication to **OCI Jeddah (`me-jeddah-1`)** | Automated PITR, multi-city KSA DR, CST registration submitted |
| **Regulated Enterprise / Gov** | **OCI Riyadh + Jeddah** or **GCP Dammam (`me-central2`)** with dedicated KMS/HSM | Regional OCI/GCS with immutable WORM retention | NCA CCC-2:2024 audit, DGA-licensed KSA trust provider + Nafath QES |

---

## 4. Mandatory Pre-Launch Legal & Operational Gates
1. Saudi local counsel review of: CST cloud registration class, Arabic PDPL privacy notice & DPA, DGA trust-provider subcontracting boundary, and excluded transaction categories (real estate deeds, personal status, etc.).
2. Automated CI/deployment residency assertion verifying `me-ksa` config NEVER references non-KSA S3/R2 endpoints, backup buckets, or telemetry collectors.
3. Quarterly Riyadh → Jeddah full-workspace disaster-recovery restore drill including signed PDF verification.

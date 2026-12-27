# Maktab Platform — Master Story Implementation Index (70 Stories)

> Every story below has its own standalone, TDD-ready implementation plan file with affected crates/files, technical design, bilingual EN/AR requirements, tracing & file-logging rules, and acceptance criteria.

## Frozen Specifications
- [00 — Master Platform Spec](../spec/00-master-platform-spec.md)
- [01 — KSA Sovereignty & Compliance (`me.maktab.hamzalabs.dev`)](../spec/01-ksa-me-residency-compliance.md)
- [02 — Office Collaboration & DocuSign Parity](../spec/02-collab-and-docusign-parity.md)
- [03 — Sharing only, no cloud drive](../spec/03-sharing-only.md) (2026-12-22, replaces the drive parts of 00–02)
- [04 — Live documents: editing together, history, review and agents](../spec/04-live-documents-history-and-agents.md) (2026-12-25)
- [05 — Storage plan option](../spec/05-storage-plan-option.md) (**not decided, do not build**)

## Execution Plans
- [Live documents: order, gates and checklists](../plans/live-documents-plan.md) — start here for Epic 9

## System Design Documents (9 Epics)
1. [01 — Web & WASM System Design](../system-design/01-web-wasm-system-design.md)
2. [02 — Native Mobile System Design](../system-design/02-mobile-native-system-design.md)
3. [03 — Cloud Infrastructure & KSA Residency System Design](../system-design/03-cloud-infra-ksa-system-design.md)
4. [04 — Auth (`auth.hamzalabs.dev`), Crypto & Private Vault System Design](../system-design/04-auth-crypto-vault-system-design.md)
5. [05 — Local-First CRDT Collaboration System Design](../system-design/05-collab-crdt-system-design.md)
6. [06 — Drive, Sharing, Arabic Search, Diff & PDF Export Design](../system-design/06-drive-sharing-search-design.md)
7. [07 — Desktop Cloud SDK, Shared Slint Kit & Hub System Design](../system-design/07-desktop-sdk-hub-system-design.md)
8. [08 — Maktab Sign (`توقيع` / DocuSign Parity) System Design](../system-design/08-maktab-sign-system-design.md)
9. [09 — Document History and Agents Design](../system-design/09-document-history-and-agents-design.md)

---

## All 70 Standalone Story Implementation Plans

### Epic 0 — Wave 0 Foundations & Feasibility Gates (4 Stories)
- [S00-01 — Cross-Repo Pin Convergence & Font Externalization](epic-00-wave0-foundations/S00-01-pin-convergence-and-font-packs.md)
- [S00-02 — Maktab Monorepo Scaffold, CI Matrix & Structured File Logging](epic-00-wave0-foundations/S00-02-maktab-monorepo-ci-telemetry.md)
- [S00-03 — Validation Spikes (Loro 500k Bench, Swift 6 UniFFI, CranL KSA + AATL)](epic-00-wave0-foundations/S00-03-wave0-validation-spikes.md)
- [S00-04 — Register Maktab OAuth/OIDC Clients in `auth.hamzalabs.dev`](epic-00-wave0-foundations/S00-04-register-hamza-labs-auth-clients.md)

### Epic 1 — Web UI (`Leptos`) & 5-App WASM Workers (6 Stories)
- [S01-01 — Leptos Shell, Bilingual RTL & Cloudflare Workers Static Assets](epic-01-web-wasm/S01-01-leptos-shell-bilingual-rtl-and-cf-worker.md)
- [S01-02 — WASM Worker Protocol & Externalized Font Loader](epic-01-web-wasm/S01-02-wasm-worker-protocol-and-font-loader.md)
- [S01-03 — Nosos Web Editor & Arabic IME DOM Overlay](epic-01-web-wasm/S01-03-nosos-web-editor-and-arabic-ime-overlay.md)
- [S01-04 — Wathaeq Web Viewer, Page Organizer & Region Tiling](epic-01-web-wasm/S01-04-wathaeq-web-viewer-organizer-and-tiling.md)
- [S01-05 — Jadawel Web Grid, Clocks & Formula Bar](epic-01-web-wasm/S01-05-jadawel-web-grid-clocks-and-formula-bar.md)
- [S01-06 — Rosoom & Shara2e7 Web Editors + Presenter Mode](epic-01-web-wasm/S01-06-rosoom-shara2e7-web-editors-and-presenter.md)

### Epic 2 — Native Mobile (`SwiftUI` + `Jetpack Compose` + `UniFFI`) (6 Stories)
- [S02-01 — Mobile Core UniFFI Façade & C ABI/JNI Pixel-Lease Bridge](epic-02-mobile/S02-01-mobile-core-uniffi-and-pixel-lease-bridge.md)
- [S02-02 — Bounded Region Tiling & 3–4 GB Mobile Memory Budgets](epic-02-mobile/S02-02-bounded-region-tiling-and-mobile-budgets.md)
- [S02-03 — iOS SwiftUI Viewer, Files & Streaming Share Extension](epic-02-mobile/S02-03-ios-swiftui-viewer-files-and-share-extension.md)
- [S02-04 — Android Compose Viewer, SAF & 16 KiB Page-Size CI](epic-02-mobile/S02-04-android-compose-viewer-saf-and-16kb-ci.md)
- [S02-05 — Stylus Ink Capture, Streaming Camera Scanner & Biometric Sign](epic-02-mobile/S02-05-stylus-ink-camera-scanner-and-biometric-sign.md)
- [S02-06 — Mobile M2 Arabic RTL/IME Editing & Offline Collaboration](epic-02-mobile/S02-06-mobile-m2-arabic-editing-and-offline-collab.md)

### Epic 3 — Cloud Infrastructure, CranL + R2 & KSA `me.` Residency (5 Stories)
- [S03-01 — Cloudflare Worker Static Shell & Signed R2 Auth Gateway](epic-03-cloud-infra-ksa/S03-01-cf-worker-static-shell-and-r2-auth-gateway.md)
- [S03-02 — CranL Regional Docker Stack & `me.maktab.hamzalabs.dev` Deploy](epic-03-cloud-infra-ksa/S03-02-cranl-regional-docker-stack-and-me-ksa-deploy.md)
- [S03-03 — KSA Sovereignty Guardrails, Encrypted Backups & Jeddah DR](epic-03-cloud-infra-ksa/S03-03-ksa-sovereignty-guardrails-backups-and-jeddah-dr.md)
- [S03-04 — Sandboxed Document Worker & WebSocket Room Scaling](epic-03-cloud-infra-ksa/S03-04-sandboxed-document-worker-and-ws-scaling.md)
- [S03-05 — Enterprise GCC (OCI/GCP) IaC & Saudi PDPL/NCA Controls](epic-03-cloud-infra-ksa/S03-05-enterprise-gcc-oci-gcp-iac-and-pdpl-nca-controls.md)

### Epic 4 — Auth (`auth.hamzalabs.dev`), Crypto & Private Vault (6 Stories)
- [S04-01 — OIDC Relying Party (`auth.hamzalabs.dev`) & Host-Only Web Sessions](epic-04-auth-crypto/S04-01-oidc-rp-hamza-labs-auth-and-web-sessions.md)
- [S04-02 — Native RFC 8252 PKCE, DPoP Tokens & Remote Device Revocation](epic-04-auth-crypto/S04-02-native-pkce-dpop-tokens-and-device-revocation.md)
- [S04-03 — Multi-Issuer Enterprise SSO (OIDC/SAML) & KSA Nafath Binding](epic-04-auth-crypto/S04-03-multi-issuer-enterprise-sso-and-ksa-nafath-binding.md)
- [S04-04 — Envelope Encryption (AES-256-GCM/KMS) & Immutable Mode Boundary](epic-04-auth-crypto/S04-04-envelope-encryption-kms-and-immutable-mode-boundary.md)
- [S04-05 — Upload Quarantine, 5-Engine Parser Budgets & Hash-Chained Audit Log](epic-04-auth-crypto/S04-05-upload-quarantine-parser-budgets-and-audit-chain.md)
- [S04-06 — Private Vault E2EE (XChaCha20/HPKE) & Offline Recovery Kits](epic-04-auth-crypto/S04-06-private-vault-e2ee-hpke-and-recovery-kits.md)

### Epic 5 — Local-First CRDT Collaboration & Office Parity (7 Stories)
- [S05-01 — `CollabEngine` Trait, Loro 1.21.1 & 4-Part Preservation Manifest](epic-05-collab-crdt/S05-01-collab-engine-trait-loro-and-preservation-manifest.md)
- [S05-02 — Binary `maktab.collab.v1` WS, Postgres WAL Compaction & Offline Journal](epic-05-collab-crdt/S05-02-binary-ws-protocol-wal-compaction-and-offline-journal.md)
- [S05-03 — Live Presence Cursors & Follow Collaborator Viewport Mode](epic-05-collab-crdt/S05-03-presence-cursors-and-follow-collaborator-mode.md)
- [S05-04 — Nosos CRDT Adapter & Live Suggesting Mode / Track Changes](epic-05-collab-crdt/S05-04-nosos-crdt-adapter-and-live-suggesting-track-changes.md)
- [S05-05 — Jadawel Stable Axis Identities (`RowId`/`ColId`) & Bound Formulas](epic-05-collab-crdt/S05-05-jadawel-stable-axis-crdt-and-bound-formulas.md)
- [S05-06 — Jadawel Per-User Filter Views & Cell/Range Protection Locks](epic-05-collab-crdt/S05-06-jadawel-filter-views-and-cell-range-locks.md)
- [S05-07 — Shara2e7, Rosoom & Wathaeq CRDT Adapters](epic-05-collab-crdt/S05-07-shara2e7-rosoom-wathaeq-crdt-adapters.md)

### Epic 6 — Sharing, Arabic Search, Diff & PDF Export (8 Stories)
- [S06-01 — Drive PostgreSQL Schema, RLS, Closure Table & Workspace-HMAC Blobs](epic-06-drive-sharing/S06-01-drive-postgres-schema-rls-and-hmac-blob-store.md)
- [S06-02 — ACL Resolver, Direct Invites & `/s/:token` Share Link Gateway](epic-06-drive-sharing/S06-02-acl-resolver-direct-invites-and-share-link-gateway.md)
- [S06-03 — Arabic/English ACL-Filtered Search & Bilingual Templates Gallery](epic-06-drive-sharing/S06-03-arabic-english-acl-search-and-templates-gallery.md)
- [S06-04 — Cross-App Anchored Comments, `@mentions` & Notification Outbox](epic-06-drive-sharing/S06-04-cross-app-anchored-comments-and-mention-outbox.md)
- [S06-05 — Non-Destructive Version History, Restore & Visual Redline Diff](epic-06-drive-sharing/S06-05-version-history-restore-and-visual-redline-diff.md)
- [S06-06 — Shared Cross-App PDF Export Pipeline over Wathaeq `PdfBuilder`](epic-06-drive-sharing/S06-06-shared-pdf-export-pipeline-over-wathaeq.md)
- [S06-07 — Sharing Limits & Stop Sharing](epic-06-drive-sharing/S06-07-sharing-limits-and-stop-sharing.md)
- [S06-08 — Big Files in Bareed as Expiring Links](epic-06-drive-sharing/S06-08-bareed-big-files-as-expiring-links.md)

### Epic 7 — Desktop Cloud SDK, Shared Slint Kit & Optional Hub (5 Stories)
- [S07-01 — `maktab-sdk` Offline SQLite WAL Outbox & Lazy Tokio Runtime](epic-07-desktop-hub/S07-01-maktab-sdk-offline-sqlite-outbox-and-lazy-runtime.md)
- [S07-02 — Desktop Keyring, PKCE Protocol Router & Safe Single-File Activation](epic-07-desktop-hub/S07-02-desktop-keyring-pkce-protocol-router-and-safe-activation.md)
- [S07-03 — Shared Slint 1.19.1 Cloud UI Kit & Semantic Theme Tokens](epic-07-desktop-hub/S07-03-shared-slint-cloud-ui-kit-and-semantic-tokens.md)
- [S07-04 — Pilot Desktop Cloud Integration: Jadawel & Wathaeq](epic-07-desktop-hub/S07-04-pilot-cloud-integration-jadawel-and-wathaeq.md) — Maktab pilot harness, native integration pending
- [S07-05 — Rollout to Nosos, Shara2e7, Rosoom, Desktop Hub & Signed Installers](epic-07-desktop-hub/S07-05-rollout-nosos-shara2e7-rosoom-hub-and-installers.md) — [Maktab rollout and Hub](../../crates/maktab-desktop/ROLLOUT.md), native PRs and signing evidence pending

### Epic 8 — Maktab Sign (`توقيع` — Full DocuSign Parity) (7 Stories)
- [S08-01 — Wathaeq Incremental PAdES Writer & Arabic/Stamp Appearances](epic-08-maktab-sign/S08-01-wathaeq-pades-incremental-writer-and-appearances.md)
- [S08-02 — PAdES PKI, RFC 3161 TSA, `/DSS` LTV & Revision-Aware Verifier](epic-08-maktab-sign/S08-02-pades-pki-tsa-dss-ltv-and-revision-verifier.md)
- [S08-03 — Sign Envelope Service, Multi-Party Routing & Bilingual Certificate](epic-08-maktab-sign/S08-03-sign-envelope-service-routing-and-audit-certificate.md)
- [S08-04 — Drag-and-Drop Field Placement Studio & Accountless Signer UX](epic-08-maktab-sign/S08-04-field-placement-studio-and-accountless-signer-ux.md)
- [S08-05 — AATL (GlobalSign/SSL.com), Saudi DGA+Nafath & UAE Pass Providers](epic-08-maktab-sign/S08-05-aatl-ksa-dga-nafath-and-uae-pass-providers.md)
- [S08-06 — Templates, PowerForms, Jadawel Bulk Send & HMAC Webhooks](epic-08-maktab-sign/S08-06-templates-powerforms-jadawel-bulk-send-and-webhooks.md)
- [S08-07 — WhatsApp Delivery, Gov IDV, Payments, Witness & Bareed Badges](epic-08-maktab-sign/S08-07-whatsapp-idv-payments-witness-and-bareed-badges.md)

### Epic 9 — Live Documents, History and Agents (16 Stories)
- [S09-01 — One ordered history for every change](epic-09-live-documents/S09-01-one-ordered-history.md)
- [S09-02 — History packs, checkpoints and the write budget](epic-09-live-documents/S09-02-history-packs-and-write-budget.md)
- [S09-03 — Timeline, compare, restore and copy without history](epic-09-live-documents/S09-03-timeline-compare-restore.md)
- [S09-04 — Web editors: edit together](epic-09-live-documents/S09-04-web-editors-live.md)
- [S09-05 — Desktop apps: edit together](epic-09-live-documents/S09-05-desktop-apps-live.md)
- [S09-06 — Comments and replies in every app](epic-09-live-documents/S09-06-comments-in-every-app.md)
- [S09-07 — Suggest, accept and reject, styling included](epic-09-live-documents/S09-07-suggestions-in-every-app.md)
- [S09-08 — Users connect their own agents](epic-09-live-documents/S09-08-connected-agents.md)
- [S09-09 — Files changed by other programs](epic-09-live-documents/S09-09-outside-file-changes.md)
- [S09-10 — Usage counts and limits](epic-09-live-documents/S09-10-usage-and-limits.md)
- [S09-11 — Access record people can read and check](epic-09-live-documents/S09-11-access-record.md)
- [S09-12 — Delete, 30 days in Trash, then gone](epic-09-live-documents/S09-12-delete-and-thirty-days.md)
- [S09-13 — My documents, and safe public links](epic-09-live-documents/S09-13-my-documents-and-public-links.md)
- [S09-14 — Office parity: what is true, and what we may say](epic-09-live-documents/S09-14-office-parity-and-claims.md)
- [S09-15 — Nightly backups and a monthly restore test](epic-09-live-documents/S09-15-backups-and-restore-test.md)
- [S09-16 — Closing an account, holds, and removal required by law](epic-09-live-documents/S09-16-accounts-holds-and-lawful-removal.md)

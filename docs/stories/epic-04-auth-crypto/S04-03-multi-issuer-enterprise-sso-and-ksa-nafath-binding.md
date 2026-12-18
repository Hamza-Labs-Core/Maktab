# S04-03 — Enterprise federation and KSA-local Nafath binding

## Metadata

[System design](../../system-design/04-auth-crypto-vault-system-design.md) · Epic 4 · Proposed implementation plan · Paths below are planned within Maktab.

- **Wave** · 4B, P0 for regulated onboarding, estimated 8–12 engineering days plus provider onboarding.
- **Depends on** · S00-03 domestic partner review, S04-01 verification/session contracts and S04-02 native proof binding. Require S04-05 audit before activation.
- **Scope** · Organization-specific OIDC, SAML 2.0 and Nafath. Vendor credentials, certification and signed protocol profiles are external gates.

## User/Security Story

As a regulated Saudi organization owner, I can require all identity processing to remain in KSA. Even an existing global session, expired domestic certificate or support escalation cannot send a user to the default IdP or authorize access through it.

## Affected Crates/Files

- `crates/maktab-protocol/src/{identity,assurance}.rs`, `crates/maktab-server/src/auth/{policy,federation,saml,nafath,bindings}.rs`.
- `crates/maktab-server/migrations/0403_bindings.sql`, `tests/{sso_isolation,sovereign_egress}.rs` and synthetic domestic provider fixtures.
- `crates/maktab-web/src/admin/identity.rs`, `crates/maktab-sdk/src/auth/broker.rs` and `deploy/{cranl,enterprise-gcc}/` domestic endpoint policies.

## Concrete Technical Design

```rust
enum Residency { DefaultAllowed, KsaLocalOnly }
enum Protocol { HamzaOidc, EnterpriseOidc, Saml2, Nafath }
struct Binding { tenant: TenantId, region: HomeRegion, version: u64, mode: Residency,
    protocol: Protocol, issuer: Issuer, trust: TrustSetId, endpoints: EndpointSetId }
struct VerifiedAssertion { issuer: Issuer, subject: ScopedSubject,
    transaction: TxId, assurance: Assurance, authenticated_at: UnixTime }
enum ResultState { Pending, Denied, Verified(VerifiedAssertion), Expired }
```

### Regional SQL tables

Persist `org_policy(tenant_id PK,home_region,residency,active_version,session_epoch)`, `org_bindings(tenant_id,version,protocol,issuer,client_or_sp,trust_ref,endpoints_ref,assurance_map,state,PRIMARY KEY(tenant_id,version))`, `binding_approvals(tenant_id,version,actor_id,config_hash,approved_at)` unique per approver, `federation_tx(id PK,tenant_id,version,purpose,request_mac,browser_mac,jkt,challenge_hash,provider_ref_box,expires_at,used_at)` and `assertion_replay(issuer,assertion_mac,expires_at,PRIMARY KEY(issuer,assertion_mac))`. Force tenant RLS, composite FKs, immutable versions and distinct approvers. Keep keys in regional HSM/secret storage. Trust sets carry explicit expiry, signing usage and rotation dates.

### Policy and routing

1. Resolve organization by direct regional handle from trusted TLS host before identity entry. Never discover by sending emails to a global service. Pin `me-ksa` to `me.maktab.hamzalabs.dev`. Match immutable region, binding and version for login, callback, token exchange, refresh, API, WebSocket, invitations, sharing, Sign and recovery. Require reauthentication for organization changes. Anonymous access cannot bypass regulated identity requirements.
2. Default-enabled consumers may choose the existing `https://auth.hamzalabs.dev` with explicit external identity disclosure. `KsaLocalOnly` requires domestic approved enterprise OIDC, customer SAML or Nafath. No global discovery, D1, global mobile callback, fallback OTP, external IdP redirects, CDN, R2, foreign logging or support-plane lookup. Serve assets and link associations locally. Disallow automatic redirect following, arbitrary URLs and user-selected issuers. Validate processing, subprocessors, endpoints, DNS, TLS and failover against a domestic inventory and isolated outbound network. Enforce at startup and runtime, including metadata, certificate status and key refresh.
3. Draft a revision, verify metadata and endpoint inventory, run a synthetic login, then require recent MFA from owner and a distinct authorized approver on the exact config hash. Activate atomically and increment session epoch. Invalidate pending transactions, grants, sessions, device families and sockets under old policy. Only previously approved domestic configurations can restore regulated access. Bootstrap and emergency recovery require verified domestic dual control. No fail-open administrator or self-service downgrade.

### Protocol adapters and HTTP

- **OIDC** · Configure a distinct client and registered redirect per issuer or verify response issuer before code exchange. Use state, nonce, S256 and pinned HTTPS discovery. Partition JWKS by environment, issuer and kid. Bound freshness to 15 minutes or shorter issuer policy and rate-limit unknown-kid refresh. Accept only reviewed signature algorithms, exact issuer, audience/azp, valid times, nonce and stable sub. Translate provider-specific assurance using approved mapping. Missing evidence fails step-up. Require trusted recent MFA/passkey for admin and signing.
- **SAML** · SP-initiated AuthnRequest, five-minute server transaction, opaque random RelayState. `POST /auth/saml/{binding}/acs` accepts bounded `application/x-www-form-urlencoded` with one base64 SAMLResponse and RelayState. Bind cross-site POST with `Set-Cookie: __Host-maktab_saml=<opaque>; Secure; HttpOnly; SameSite=None; Path=/`, single use, five-minute expiry. Keep ordinary session Lax. Require configured IdP Origin when supplied and always check cryptographic transaction binding. Cap decoded XML at 256 KiB, depth 32, no DTD, external entities or dynamic schemas. Validate local schema, unique IDs, pinned signing certificates, approved SHA-256-or-better profile, signed response and exactly one signed assertion. Consume only the exact signed node. Verify issuer, Destination, Audience, Recipient, InResponseTo on response and bearer confirmation, Conditions and confirmation expiry with ≤60 s skew. Reserve response and assertion IDs through expiry plus skew. Reject unsolicited responses and transient identifiers. Use persistent NameID qualified by IdP and SP. Support explicit overlapping certificate rollover. Follow [OWASP SAML guidance](https://cheatsheetseries.owasp.org/cheatsheets/SAML_Security_Cheat_Sheet.html).
- **Nafath** · `POST /auth/nafath/start` creates a random 32-byte challenge with five-minute maximum bound to tenant, purpose, local session or device and expected domestic provider. Internal state `[v1,tx_id,tenant_id,binding_version,purpose,challenge_hash,expires_at]` uses deterministic CBOR under regional authenticated encryption. Provider transport, signing keys, exact signed fields and assurance mapping must match the contracted domestic profile. Authenticate inbound provider events, confirm final status through approved domestic channel and bind the verified subject to the original transaction. Never trust browser-supplied approval. Consume approved result exactly once. Expire on mismatch, rejection or timeout. No raw national identifier in general tables. Use a stable provider pseudonym or scoped HMAC of the verified identifier with versioned regional key.
- Normalize OIDC `(iss,sub)` and namespaced SAML/Nafath subjects without email joins. Require active tenant membership. Browser start and admin mutations require exact Origin and `X-CSRF-Token`. Protocol callbacks use their dedicated anti-replay checks. Return `Cache-Control: private, no-store` and `Referrer-Policy: no-referrer`. Issue a new regional `__Host-maktab_session` or one-use 60 s completion handle bound to PKCE, registered domestic redirect and device proof. Sign-in never authorizes a PDF signature by itself. Require separate document-hash-bound consent and domestic regulated provider handoff.

## TDD & Security/Abuse Test Plan

First build an egress-recording domestic test network, fake clock and two issuers with identical kid, sub and email. Then implement resolver, transaction storage, adapters and activation.

- Verify zero global calls from login through key rotation, notification, denial, revocation, mobile fallback, outage and Jeddah DR. Reject foreign endpoint, unapproved DNS result, unknown org, stale cookie and session from a default org.
- Use signed synthetic XML for positive rollover and negative ambiguity, duplicate IDs, wrong destination, missing signature, old assertion, mismatched RelayState and replay. Validate issuer separation on OIDC redirects and subject mapping.
- Simulate pending, denied, forged, expired and simultaneous verified Nafath events. Assert one consumer, correct assurance and purpose binding. Gate live enablement on approved domestic conformance evidence.
- Race binding activation against callback, refresh, existing WS and queued job. Verify old access ceases, independent approvals are required and no downgrade path works.

## Tracing & Redacted File Logging

Use `skip_all` spans for binding resolution, adapter result, policy change and egress denial. Allow only fixed protocol/result codes, revision and opaque request_id, region, tenant_id, workspace_id, doc_id, actor_id, op_id when known. Daily rotating restricted JSON under `MAKTAB_LOG_DIR` on server/native, sanitized WASM console only. KSA traces, support evidence and audit remain domestic. Verify redaction of SAML XML, national IDs, provider transactions, cookies, URLs, claims, codes, OTPs, passwords, tokens, capabilities, keys and plaintext across proxy and error paths.

## Platform integration gates

Apply the [frozen platform constraints](../../spec/00-master-platform-spec.md) and [KSA boundary](../../spec/01-ksa-me-residency-compliance.md) in CI. Use GitHub Actions only for Rust verification across Linux, macOS, Windows, WASM, iOS and Android, including Clippy, cargo-deny, fuzz and CodeQL. Keep native logging dependencies out of WASM, including Wathaeq and Jadawel. Preserve Nosos text `c478dc8`, Rosoom rendering `85cd614` and on-demand external fonts. Keep Wathaeq tiles bounded, scans streamed and signature checks revision-aware.

Route native OAuth through verified mobile links, ephemeral desktop loopback or `dev.hamzalabs.maktab:/auth/callback`. Isolate each file activation, especially Shara2e7 and Rosoom. Keep Saudi regulated signing with a domestic DGA-licensed provider and external HSM, excluding the `cms 0.2.3` legacy RSA builder. Use approved regional infrastructure, excluding unverified Fly.io GCC and AWS Bahrain/UAE. Exercise Arabic RTL and English LTR flows, mixed bidi, both digit sets and keyboard access. These are compatibility checks, with no engine or provider changes in this story.

## Acceptance Criteria

- [ ] Each configured protocol yields a tenant-bound, assurance-checked session only from its approved issuer.
- [ ] Sovereign egress capture remains domestic under success, failure, recovery and failover. Unconfigured Nafath stays disabled.
- [ ] Activation requires independent approval, invalidates stale access and produces a domestic tamper-evident audit event.

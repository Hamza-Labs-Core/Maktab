# S04-01 — Hamza Labs OIDC relying party and web sessions

## Metadata

[System design](../../system-design/04-auth-crypto-vault-system-design.md) · Epic 4 · Proposed implementation plan · Paths below are planned within Maktab.

- **Wave** · 4A, P0, estimated 5–7 engineering days.
- **Depends on** · S00-02 telemetry and regional types, [S00-04 registered clients](../epic-00-wave0-foundations/S00-04-register-hamza-labs-auth-clients.md). Provides session and assurance interfaces for S04-02/03. Gate production on S04-05 audit and rate controls.
- **Scope** · `maktab-web` confidential client per environment and regional origin. Never implement an IdP.

## User/Security Story

As a workspace member, I can sign in through existing Hamza Labs passkeys (RP ID `hamzalabs.dev`), email/password or email OTP and use only my chosen regional host. A sibling subdomain, reused callback or matching email cannot establish my session.

## Affected Crates/Files

- `crates/maktab-server/src/auth/{oidc,discovery,transactions,session,csrf}.rs`, `src/http/origin.rs` and `migrations/0401_identity.sql` under that crate.
- `crates/maktab-crypto/src/{jose,secret}.rs`, `crates/maktab-protocol/src/auth.rs`, `crates/maktab-web/src/auth/{login,session}.rs`.
- `crates/maktab-server/tests/{oidc_rp,web_session}.rs` and synthetic JWKS/claim fixtures. Consume existing client registrations without provider changes.

## Concrete Technical Design

### Rust and SQL

```rust
struct LoginContext { tenant: TenantId, region: HomeRegion, binding_ver: u64,
    issuer: Issuer, client: ClientId, redirect: RegisteredUri }
struct VerifiedSubject { iss: Issuer, sub: Subject, sid: SecretString,
    auth_time: UnixTime, assurance: Assurance }
enum LoginError { InvalidTransaction, InvalidIssuer, InvalidClaims, StepUp, Unavailable }
trait IdTokenVerifier {
    fn verify(&self, token: &SecretString, expected: &LoginContext,
              nonce_hash: [u8; 32], now: UnixTime) -> Result<VerifiedSubject, LoginError>;
}
```

Use regional SQL tables with UUID identifiers, `bytea` for digests and `timestamptz` expiries.

- `identities(id PK, iss, sub, UNIQUE(iss,sub))` uses exact case-sensitive comparison. `org_members(tenant_id,actor_id FK identities,role,status,PRIMARY KEY(tenant_id,actor_id))` is authoritative. Never auto-link by email.
- `login_tx(state_mac PK,browser_mac,nonce_hash,verifier_box,tenant_id,region,issuer,client_id,redirect_id,binding_ver,return_route,expires_at,used_at)`. Seal verifier under a dedicated regional secret key with state digest and tenant as context. No dependency on a workspace DEK.
- `web_sessions(handle_mac PK,session_id UNIQUE,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until,revoked_at,upstream_box)`. Composite FK to membership. Index issuer and sid digest together. Restrict pre-auth access to transaction lookup functions. Force RLS for tenant data and clear pooled transaction scope.

### Implementation sequence and wire contract

1. Resolve trusted TLS 1.3 regional host and opaque organization handle locally. The anonymous shell gets no identity. Check binding before any discovery. Only default-enabled orgs may contact `https://auth.hamzalabs.dev`. Show the default `me.` external identity disclosure. Block pinned and unknown orgs until their approved adapter is active. Separate QA, stage and production.
2. With exact Origin and a pre-login synchronizer token, `POST /auth/start` creates independent random 32-byte browser binding, state, nonce and PKCE verifier. Store HMAC-SHA256 handles with domain-separated regional keys, SHA-256 nonce hash, sealed verifier and local route ID for five minutes. Set temporary `__Host-maktab_login` with Secure, HttpOnly, Path=/ and SameSite=Lax. Redirect using `response_type=code`, `scope=openid` plus approved scopes, `code_challenge=base64url(SHA256(ASCII(verifier)))`, `code_challenge_method=S256` and exact registered regional `/auth/callback`.
3. Pin `/.well-known/openid-configuration` issuer and configured HTTPS endpoints including `/.well-known/jwks.json`. Reject redirects and foreign endpoints. Bound metadata/JWKS to 256 KiB and 32 keys. Index by environment, issuer and kid. Honor HTTP no-store and shorter freshness, cap at 15 minutes, revalidate early via ETag. Single-flight unknown-kid refresh once per issuer per 30 seconds. Remove withdrawn keys, enforce emergency denylist immediately and reject stale cache on outage.
4. `GET /auth/callback` rejects duplicate parameters and mixed success/error. Verify state MAC, browser binding, expiry and expected issuer, then consume exactly once by conditional SQL update. Match binding version again. Redeem code via back channel with exact redirect, PKCE and registered confidential authentication. Never take a token endpoint from a request.
5. Decode bounded compact JWS `base64url(header).base64url(payload).base64url(signature)`. Require exactly one compatible ES256 P-256 signing key by kid, forbid embedded key sources and unsupported critical headers. Verify signature before trusting claims. Check exact `iss`, `sub`, `aud`, `azp` if present and mandatory with multiple audiences, `exp/iat/nbf` with ≤60 s skew, nonce, `auth_time`, `amr` and `sid`. Reject future authentication or missing assurance. Require verified passkey/MFA within five minutes for admin or signing, otherwise reauthenticate. Check applicable hash claims per [OIDC Core](https://openid.net/specs/openid-connect-core-1_0.html).
6. Recheck membership, rotate session and CSRF on login or privilege change. Return `303` to a local allowlisted path and expire transaction cookie. Keep browser session opaque, idle 30 minutes and absolute 12 hours. Derive the synchronizer token as HMAC-SHA256 over the session handle and session ID under a dedicated regional key and store only its comparison digest. Return it through same-origin no-store bootstrap bound to the session. No JavaScript access to OAuth tokens.

```http
Set-Cookie: __Host-maktab_session=<base64url-32-random-bytes>; Secure; HttpOnly; Path=/; SameSite=Lax
Cache-Control: private, no-store
Referrer-Policy: no-referrer
Content-Security-Policy: default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'
```

Require `Origin: https://<regional-host>` and constant-time validated `X-CSRF-Token` on every cookie mutation including `POST /auth/logout`. Reject missing/null and sibling origins. No Domain or wildcard CORS. Require matching WebSocket Origin plus single-use first-frame ticket. Logout commits local revocation, closes streams, clears cookie with Max-Age=0, then retries `/token/revoke` on retained encrypted upstream grants. Use `/token/introspect` only through authorized back-channel policy checks. Neither failure restores a session.

## TDD & Security/Abuse Test Plan

Write failing cases first using a fake clock and issuer, then implement transaction, verifier, session and browser middleware in that order.

- Golden S256, compact JWS, same-sub/different-issuer isolation, rotated old/new key overlap, removed key, cold outage, unknown-kid burst and emergency denylist. Reject wrong curve, algorithm, issuer, audience, nonce, times, assurance, sid and ambiguous keys.
- Race two callbacks for one state. Exactly one exchange succeeds. Reject switched browsers, altered return route, stale policy, session fixation, reused CSRF, missing Origin, sibling host, cached callback and cross-origin WebSocket.
- Run opt-in registered QA flow with synthetic users for discovery, passkey/OTP assurance mapping, refresh cleanup, introspection and revocation. Never contact production in CI. Verify logout during provider outage and zero global traffic for pinned tenants.

## Tracing & Redacted File Logging

Instrument `auth.start`, `oidc.keys`, `auth.callback` and `session.end` with `skip_all`, allowlisted outcome, timing and opaque request_id, region, tenant_id, workspace_id, doc_id, actor_id, op_id where known. Daily rotating restricted JSON under `MAKTAB_LOG_DIR` on native/server, sanitized WASM console only. Keep KSA logs domestic. Strip callback query at ingress. Canary-test proxy, errors, tracing and audit for cookies, headers, passwords, OTPs, tokens, claims, verifier, capabilities, PII, plaintext and keys.

## Platform integration gates

Apply the [frozen platform constraints](../../spec/00-master-platform-spec.md) and [KSA boundary](../../spec/01-ksa-me-residency-compliance.md) in CI. Use GitHub Actions only for Rust verification across Linux, macOS, Windows, WASM, iOS and Android, including Clippy, cargo-deny, fuzz and CodeQL. Keep native logging dependencies out of WASM, including Wathaeq and Jadawel. Preserve Nosos text `c478dc8`, Rosoom rendering `85cd614` and on-demand external fonts. Keep Wathaeq tiles bounded, scans streamed and signature checks revision-aware.

Route native OAuth through verified mobile links, ephemeral desktop loopback or `dev.hamzalabs.maktab:/auth/callback`. Isolate each file activation, especially Shara2e7 and Rosoom. Keep Saudi regulated signing with a domestic DGA-licensed provider and external HSM, excluding the `cms 0.2.3` legacy RSA builder. Use approved regional infrastructure, excluding unverified Fly.io GCC and AWS Bahrain/UAE. Exercise Arabic RTL and English LTR flows, mixed bidi, both digit sets and keyboard access. These are compatibility checks, with no engine or provider changes in this story.

## Acceptance Criteria

- [ ] Registered regional clients complete code + S256 login, identify by exact issuer and subject and rotate keys without hard-coded public keys.
- [ ] Concurrent callback, issuer confusion, stale membership and sibling-origin tests fail closed. Admin and Sign require recent verified assurance.
- [ ] Session lifecycle, revocation outage, cache isolation, bilingual errors and secret-canary checks pass in CI.

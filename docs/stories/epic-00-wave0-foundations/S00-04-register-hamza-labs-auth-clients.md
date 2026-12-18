# S00-04 — Register Maktab OAuth/OIDC Clients in `auth.hamzalabs.dev`

- **Epic:** Epic 0 — Wave 0 Foundations & Feasibility Gates
- **Wave:** Wave 0
- **Priority:** P0
- **Estimated Effort:** 1–2 engineering days
- **Dependencies:** S00-02

## 1. Story Goal & User Value
Integrate Maktab cleanly with the already-live **`Hamza-Labs-Core/hamza-labs-auth`** (`https://auth.hamzalabs.dev`) OIDC IdP across QA, Stage, and Production — giving users instant single sign-in with Passkeys (`rpId = hamzalabs.dev`), Email+Password, Email OTP, and Device Codes without building a duplicate auth server.

## 2. Affected Repos & Files
- `Hamza-Labs-Core/hamza-labs-auth`: `config/clients.qa.json`, `config/clients.stage.json`, `config/clients.production.json`
- `F:\Code\Repos\Maktab\crates\maktab-server\src\auth\oidc.rs`

## 3. Technical Design
Register three public/confidential OAuth 2.0 + OIDC clients per environment:
1. **`maktab-web`** (Confidential BFF client per regional subdomain):
   - Redirect URIs: `https://me.maktab.hamzalabs.dev/auth/callback`, `https://eu.maktab.hamzalabs.dev/auth/callback`, `https://us.maktab.hamzalabs.dev/auth/callback` (plus QA/Stage equivalents).
   - Grants: `authorization_code` (`S256` PKCE) + `refresh_token`.
2. **`maktab-desktop`** (Public native client, RFC 8252):
   - Redirect URIs: loopback `http://127.0.0.1/oauth/callback` (ephemeral port), `http://[::1]/oauth/callback`, fallback `dev.hamzalabs.maktab:/auth/callback`.
   - Grants: `authorization_code` (`S256` PKCE), `refresh_token`, `urn:ietf:params:oauth:grant-type:device_code` (`/activate` fallback for headless/locked environments).
3. **`maktab-mobile`** (Public native client):
   - Redirect URIs: Verified iOS Universal Link `https://maktab.hamzalabs.dev/app/auth/callback`, Verified Android App Link, fallback `dev.hamzalabs.maktab:/auth/callback`.
   - Grants: `authorization_code` (`S256` PKCE), `refresh_token`.

## 4. TDD Test Plan (Write First)
- Integration test against `auth.qa.hamzalabs.dev` verifying `/.well-known/openid-configuration` discovery, `ES256` JWKS signature validation, `iss`/`aud`/`exp`/`sid`/`amr` claim checks, and token revocation via `/token/revoke`.
- Negative tests: reject wrong `alg` (e.g., `none`/`HS256`), wrong `iss`, wrong `aud`, expired tokens, and unverified redirect URIs.

## 5. Acceptance Criteria
- [ ] QA, Stage, and Production OAuth clients registered in `hamza-labs-auth` and verified via `scripts/check.mjs`.
- [ ] `maktab-server` validates `ES256` JWTs from `auth.hamzalabs.dev` JWKS with cached key rotation and zero hard-coded keys.
- [ ] Device Code grant verified end-to-end against `/device_authorization` and `/activate`.

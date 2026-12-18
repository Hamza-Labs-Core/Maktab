# S04-02 — Native PKCE, DPoP tokens and device revocation

## Metadata

[System design](../../system-design/04-auth-crypto-vault-system-design.md) · Epic 4 · Proposed implementation plan · Paths below are planned within Maktab.

- **Wave** · 4A, P0, estimated 7–10 engineering days.
- **Depends on** · S00-02, [S00-04 desktop/mobile registrations](../epic-00-wave0-foundations/S00-04-register-hamza-labs-auth-clients.md) and S04-01 issuer validation. Consume S04-03 policy and S04-05 audit before rollout.
- **Scope** · Native SDK, desktop hub and five cloud-enabled apps, iOS and Android. Maktab binds its own regional grants to devices independently of upstream token capabilities.

## User/Security Story

As a member, I can authorize my installed app in the system browser and remotely remove a lost device. Possession of a copied access or refresh string alone cannot authorize another installation.

## Affected Crates/Files

- `crates/maktab-sdk/src/auth/{native,device_code,refresh}.rs`, `crates/maktab-desktop/src/{loopback,activation,keyring}.rs`, `crates/maktab-mobile-core/src/auth.rs`.
- `apps/ios/Auth/Callback.swift`, associated domains, `apps/android/AndroidManifest.xml`, verified link association files on approved origins, Android Keystore bridge.
- `crates/maktab-crypto/src/{dpop,access_jwt}.rs`, `crates/maktab-server/src/auth/{exchange,devices,revocation}.rs`, `migrations/0402_devices.sql` and `tests/native_grants.rs` in the server crate.

## Concrete Technical Design

```rust
struct NativeAttempt { tx: TxId, client: PublicClient, redirect: RegisteredUri,
    region: HomeRegion, verifier: SecretString, state: SecretString, jkt: Thumbprint }
trait ProofKey { fn public_jwk(&self) -> PublicJwk;
    fn sign_es256(&self, input: &[u8]) -> Result<[u8; 64], KeyError>; }
enum PollState { Pending, SlowDown, Approved, Denied, Expired }
enum Rotation { Issued(SecretString), ReusedFamilyRevoked, Invalid }
```

### Regional SQL tables

Persist `devices(tenant_id,actor_id,device_id,jkt,status,revoked_at)` with composite membership FK and unique tenant/device ID. Add `native_tx(id PK,tenant_id,client,issuer,redirect,challenge,nonce_hash,state_mac,jkt,binding_ver,device_code_box,next_poll,expires_at,used_at)`, `grant_families(id PK,tenant_id,device_id,sid,jkt,policy_ver,absolute_until,revoked_at)` and `refreshes(handle_mac PK,family_id FK,generation,spent_at,idle_until,UNIQUE(family_id,generation))`. Constrain tenant and device together, force regional RLS and index live families by device. Use regional atomic replay storage with durable fail-closed semantics.

### Authorization and callbacks

1. Generate installation-specific P-256 proof key with nonexportable OS handles where available. Use iOS Keychain/Secure Enclave, Android Keystore or desktop protected keys with keyring-core 4.2. Store refresh secret in OS-backed storage only, access JWT in memory. Reject unprotected fallback. Generate independent 32-byte random values for verifier, nonce and state. Encode each as unpadded base64url and hash the ASCII verifier for S256. Bind their S256 challenge, nonce digest, state MAC, exact redirect, public client, tenant, proof thumbprint and policy to a five-minute regional transaction before browser launch.
2. Use [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252.html) external browser with `maktab-desktop`. Bind exclusive `http://127.0.0.1:<ephemeral>/oauth/callback` or registered `http://[::1]:<ephemeral>/oauth/callback` first. Check Host, path, method and state, close on valid use or timeout. Never bind wildcard interfaces. Keep callbacks separate from file opening.
3. For `maktab-mobile` verify iOS Universal Link team/app ID and Android App Link package/signing fingerprint. S00-04's `https://maktab.hamzalabs.dev/app/auth/callback` must be intercepted by the OS. Where browser fallback would reach global infrastructure, require registered regional HTTPS callbacks and local association files. Sovereign policy forbids the global callback even for app launch. Permit registered `dev.hamzalabs.maktab:/auth/callback` only by policy plus PKCE, never bare `maktab://`. Disable unresolved routes. No URI carries tokens.
4. Validate state locally, then `POST /auth/native/exchange` with code, transaction, state, verifier and proof. Server validates proof against stored thumbprint, challenge, client, redirect, issuer and policy. Consume once, redeem at discovered endpoint as the public client, verify ES256 signature, exact issuer, audience/azp, nonce, timestamps, subject, sid and assurance. Recheck organization membership. No embedded client secrets. Discard unnecessary upstream tokens and seal retained grants regionally.
5. For approved desktop headless sessions only, broker [RFC 8628](https://www.rfc-editor.org/rfc/rfc8628.html) at `/device_authorization`. Display trusted `https://auth.hamzalabs.dev/activate` and user code separately with device/organization confirmation. Broker retains sealed device code and polls selected issuer's token endpoint with device_code grant at advertised interval or 5 s. Add 5 s permanently per slow_down, back off on transport timeout and stop at denial, cancellation or expiry. Require provider-verified subject and audience under tested grant profile. Do not assume a browser nonce for this grant. Release once to initiating proof key. Disable if assurance cannot be verified or sovereign binding lacks a domestic equivalent.

### Resource and refresh protocol

```http
Authorization: DPoP <regional-access-jwt>
DPoP: <compact-proof-jws>
Cache-Control: private, no-store
```

- Sign compact `{typ:"at+jwt",alg:"EdDSA",kid}` using regional Ed25519 keys only. Payload `{iss:regional_origin,aud:regional_api,sub:actor,tenant_id,region,device_id,sid,policy_ver,jti,iat,exp:iat+300,cnf:{jkt}}`. Publish regional public key overlap for five minutes plus allowed clock skew. Pin algorithm, purpose, issuer and audience. Never accept an upstream ID token or bearer downgrade.
- Per [RFC 9449](https://www.rfc-editor.org/rfc/rfc9449.html), require `typ=dpop+jwt`, ES256 and public P-256 JWK. Validate signature, RFC 7638 SHA-256 thumbprint, `htm`, `htu` from trusted external origin/path excluding query and fragment, `iat` within 60 s, random `jti` and challenged nonce. For resources verify `ath=base64url(SHA256(ASCII(access)))`. Exchange/refresh omit ath. Reserve `(jkt,jti)` atomically for 150 s across replicas. Challenge with `DPoP-Nonce` and require a fresh proof. Reject missing proof, duplicate reservations and unavailable replay state.
- `POST /auth/native/refresh` uses a fresh proof and opaque 32-byte random secret in the TLS request body. Validate device and family before single-use conditional update and successor insert in one locked transaction. Store HMAC-SHA256 digest only, 30-day idle and 90-day family maximum. Keep spent digests until family expiry. A spent token with valid bound proof revokes the family in a committed transaction. An invalid proof cannot revoke another device. Serialize SDK refresh across processes. Ambiguous response loss requires re-login.
- `DELETE /auth/devices/{id}` requires owner or authorized administrator with recent MFA, CSRF and Origin for browser sessions or fresh native proof. Revoke device, families and pending grants transactionally, emit audit and disconnect sockets. Recheck authoritative device/session status on every request and stream lease. Upstream revocation retries cannot delay denial. Remove local keys on logout, explain offline data limits and trigger Vault rekey if applicable.

## TDD & Security/Abuse Test Plan

Write failing protocol fixtures, then adapter, proof, rotation and revocation tests before their implementations.

- Exercise IPv4/IPv6 actual callbacks, cancellation, wrong port/path, duplicate state, unavailable keyring, app association mismatch, intercepted custom-scheme code without verifier and multiple isolated activations.
- Golden JWT, thumbprint and ath vectors. Change each claim independently, replay across replicas, vary clock boundary, nonce and trusted URI. Confirm no resource access when replay state is down.
- Fake time through pending, repeated slow_down, denial and expiry. Prove one desktop grant delivery, no mobile grant and zero global traffic for regulated tenants.
- Concurrent valid refreshes yield at most one successor and family revocation on reuse. Disconnect active WebSocket and reject a still-unexpired JWT immediately after remote removal, including after failover.

## Tracing & Redacted File Logging

Use `skip_all` spans for browser launch, callback outcome, proof verification, poll transition, refresh and revoke. Emit only opaque request_id, region, tenant_id, workspace_id, doc_id, actor_id, op_id when known, timing and fixed result codes. Daily restricted rotating JSON in `MAKTAB_LOG_DIR` on server/native, domestic for KSA services. WASM uses sanitized console only. Canary-check deep-link errors, keyring exceptions, proxy and audit output for URLs, state, device/user codes, tokens, cookies, proofs, passwords, OTPs, keys, PII, capabilities and plaintext.

## Platform integration gates

Apply the [frozen platform constraints](../../spec/00-master-platform-spec.md) and [KSA boundary](../../spec/01-ksa-me-residency-compliance.md) in CI. Use GitHub Actions only for Rust verification across Linux, macOS, Windows, WASM, iOS and Android, including Clippy, cargo-deny, fuzz and CodeQL. Keep native logging dependencies out of WASM, including Wathaeq and Jadawel. Preserve Nosos text `c478dc8`, Rosoom rendering `85cd614` and on-demand external fonts. Keep Wathaeq tiles bounded, scans streamed and signature checks revision-aware.

Route native OAuth through verified mobile links, ephemeral desktop loopback or `dev.hamzalabs.maktab:/auth/callback`. Isolate each file activation, especially Shara2e7 and Rosoom. Keep Saudi regulated signing with a domestic DGA-licensed provider and external HSM, excluding the `cms 0.2.3` legacy RSA builder. Use approved regional infrastructure, excluding unverified Fly.io GCC and AWS Bahrain/UAE. Exercise Arabic RTL and English LTR flows, mixed bidi, both digit sets and keyboard access. These are compatibility checks, with no engine or provider changes in this story.

## Acceptance Criteria

- [ ] Registered native clients complete S256 login using approved redirects. Desktop fallback respects issuer pacing and policy.
- [ ] All protected requests validate five-minute regional Ed25519 access, device proof and live revocation. Copied credentials alone fail.
- [ ] Refresh reuse, device loss, store outage and remote logout tests pass across replicas with no secret leakage.

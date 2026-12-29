# Mobile regional service

The native clients use the production origin of the selected home region. They reject redirects. The server verifies the public Host before routing a request. With no MAKTAB_MOBILE_SERVICE_PORT configured the routes stay closed with HTTP 503 and the route_closed code.

## Deployment

Set MAKTAB_MOBILE_SERVICE_PORT to the port of the regional service listening on IPv4 loopback, distinct from the public PORT. Keep this service private. The gateway relays an allowlist of requests over HTTP/1.1. It preserves Host, DPoP, Authorization and Idempotency-Key, strips cookies and rejects redirects. WebSocket upgrades use the same origin. Terminate public TLS at the regional ingress and forward the original Host and upgrade headers.

The regional service must implement the application handlers and persistent stores. It validates the caller, proof, device grant, document permissions, current revision and residency on each operation. The loopback port alone does not provide these services. Disable request and header logging at the ingress and service. No URL, filename, document body, credential or proof belongs in diagnostics.

| Operation | Method and path | Service contract |
| --- | --- | --- |
| Sign in | POST /auth/native/start and /auth/native/exchange | NativeStartResponse and NativeTokenResponse from maktab-protocol. Return a DPoP-Nonce header if a fresh proof is required. |
| Rotate | POST /auth/native/refresh | Accept refresh_token with a device proof and return a new NativeTokenResponse. |
| End session | POST /auth/native/logout | Revoke the calling installation's grant family. |
| List | POST /v1/mobile/shared | Return a JSON object containing documents. Each entry has a UUID id, title including the file extension, boolean owned and optional envelope_id UUID. |
| Download | POST /v1/mobile/documents/{id}/content | Return raw source bytes for the authorized document. |
| Sync | GET /v1/mobile/documents/{id}/sync | Upgrade to maktab.collab.v1 with binary SDK frames. Pending edits remain on the device on disconnect. A snapshot request stops the current stream and requires a new base. |
| Trust | POST /v1/sign/trust-list | Return a signed SignedTrustList JSON record. Its time window and signature must validate and its version cannot go backwards in the current runtime. |
| Review | POST /v1/sign/envelopes/{id}/challenge | Return an ApprovalRequest bound to the recipient, region, revision and SHA-256 of the reviewed PDF. |
| Approve | POST /v1/sign/envelopes/{id}/approve | Validate the challenge, public_key and signature_der. Deduplicate by Idempotency-Key for that recipient and challenge and reject expired or replayed challenges. |

## Trust and releases

Publish the authority's public P-256 SubjectPublicKeyInfo DER in unpadded base64url as a build variable for each deployed region. The Mobile workflow reads MAKTAB_TRUST_SPKI_ME_KSA, MAKTAB_TRUST_SPKI_EU, MAKTAB_TRUST_SPKI_US and MAKTAB_TRUST_SPKI_AE. A host may provide a DER override in RuntimeConfig.trust_list_key. Never distribute the signing key. An empty build variable leaves that region without a default pin.

The Verified badge requires complete validation including revocation evidence. A valid document signature without established trust remains Signed. A standalone PDF can run a biometric device self-check without making an approval request.

Before releasing, exercise sign-in, refresh, logout, shared-file download, offline outbox replay, signed list rotation and a duplicate approval against each enabled regional service. Check device key protection on real hardware and run the native alignment and web launcher budget checks.

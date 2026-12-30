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
| Sync | GET /v1/mobile/documents/{id}/sync | Upgrade to maktab.collab.v1 with binary SDK frames. Pending edits remain on the device on disconnect. On SNAPSHOT or RESET the device closes the stream, installs the verified checkpoint and reconnects with the updated HELLO. |
| Checkpoint | GET /v1/live/{id}/checkpoint | Return the authorized room checkpoint as raw application/octet-stream with Cache-Control no-store. Limit 16 MiB. |
| Reset metadata | POST /v1/mobile/documents/{id}/recovery | Return the authenticated snapshot descriptor and prior-epoch operation receipts for the caller. Only editors and owners may query receipts. Limit 128 KiB per request or response. |
| Trust | POST /v1/sign/trust-list | Return a signed SignedTrustList JSON record. Its time window and signature must validate and its version cannot go backwards in the current runtime. |
| Review | POST /v1/sign/envelopes/{id}/challenge | Return an ApprovalRequest bound to the recipient, region, revision and SHA-256 of the reviewed PDF. |
| Approve | POST /v1/sign/envelopes/{id}/approve | Validate the challenge, public_key and signature_der. Deduplicate by Idempotency-Key for that recipient and challenge and reject expired or replayed challenges. |

## Native WebSocket closure

Use close code 1008 for a policy violation, 4401 for failed authentication and 4403 for denied document access. Android and iOS stop the sync task on these codes or on HTTP 401 or 403 after any supported nonce challenge. The encrypted outbox stays on the device. Use a retryable transport failure for temporary outages. Clients ignore close reason text.

A healthy live frame resets the reconnect delay to one second. Repeated stale responses for the same epoch and revision stop the current sync task after five failures, even if each reconnect starts with a successful WELCOME. Reopening the document starts a fresh attempt. A different cursor or successful installation clears the stall count.

## Checkpoint recovery

Bind both requests to the same document, account and home region as the socket. Verify the device grant and DPoP proof for the exact method and public URI. A 400 or 401 nonce challenge allows one fresh proof. Return 403 for revoked access and 409 when the checkpoint advanced. Never redirect. The web worker uses browser cookies for its checkpoint route. The native gateway forwards the equivalent GET to the private regional service, where the native authorization checks apply.

Serve bytes from the current verified checkpoint using `serve_authenticated_checkpoint_download`. The client checks the length and SHA-256 against the SNAPSHOT frame and restores the advertised Loro stamp. Mobile accepts a single snapshot without a pending sidecar. Reconnect supplies the later tail.

For RESET, dispatch the metadata POST to `maktab_server::collab::checkpoint::mobile_recovery_page` after authenticating the caller and matching the route document. Viewers and commenters may obtain the descriptor with an empty operations list. Check the current access deadline before authorizing either kind of request. `RecoveryQuery` contains old_epoch, epoch, floor_lsn, checkpoint_id and up to 2048 operation UUIDs in journal order. A newer WELCOME can omit the checkpoint identity, represented by a nil UUID. `RecoveryPage` contains the base64url SNAPSHOT frame and an equally ordered array of receipt LSNs. Zero means confirmed absent. Return 503 for unavailable receipt storage. Each page must resolve to the current GET checkpoint. Return 409 for a changed epoch, checkpoint ID or floor revision. The device replays only absent, pending intents under a fresh peer and retains the encrypted original branch.

## Trust and releases

Publish the authority's public P-256 SubjectPublicKeyInfo DER in unpadded base64url as a build variable for each deployed region. The Mobile workflow reads MAKTAB_TRUST_SPKI_ME_KSA, MAKTAB_TRUST_SPKI_EU, MAKTAB_TRUST_SPKI_US and MAKTAB_TRUST_SPKI_AE. A host may provide a DER override in RuntimeConfig.trust_list_key. Never distribute the signing key. An empty build variable leaves that region without a default pin.

The Verified badge requires complete validation including revocation evidence. A valid document signature without established trust remains Signed. A standalone PDF can run a biometric device self-check without making an approval request.

Before releasing, exercise sign-in, refresh, logout, shared-file download, offline outbox replay, signed list rotation and a duplicate approval against each enabled regional service. Check device key protection on real hardware and run the native alignment and web launcher budget checks.

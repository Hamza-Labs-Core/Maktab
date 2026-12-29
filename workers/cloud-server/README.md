# Maktab live staging host

This service is disabled by default. It has no Cloudflare routes. Use synthetic documents on an isolated staging origin. The native application still starts with sharing off.

## Exercise without production access

From the repository root with Node 22.15 or later, run

```sh
node --test --experimental-strip-types workers/cloud-server/tests/*.test.ts
node scripts/db/migrate-neon.mjs --dry-run
npm ci --prefix workers/cloud-server
npm run typecheck --prefix workers/cloud-server
```

The dry run prints the complete installation transaction and an illustrative compute cost. It does not read a connection string or load a driver. Only explicit `--apply` connects to a Neon host using `DATABASE_URL`. Use a separate migration identity and an empty staging database. Never commit secrets. The installation holds a transaction advisory lock and preserves existing settings on a repeat run.

The `cloud-dry-run` job in the edge workflow installs the schema twice on disposable PostgreSQL 18 and tests its limits. It builds the server policy as a wasm32 cdylib, generates the bindings under `generated/` and runs `npm run dry-run` from this folder. Wrangler bundles the Worker and `DocumentRoom` without publishing. No account or deployment credentials are required.

## Staging wiring

- Keep the original web launcher for normal releases. Set `MAKTAB_LIVE=1` only when staging a build of the edge gateway with explicit sharing enabled. A click on Share or a share invitation loads the panel. A room connection loads a dedicated module worker. No document engine is added to the launcher.
- The static gateway forbids API and share paths. A staging operator must send `/v1/live`, `/v1/live/*` and `/s/*` to the cloud service on the same HTTPS origin, without caching, referrers or request URL logging. Do not route the entire site to the cloud service.
- Keep `ORIGIN` exact. Register `/v1/live/callback` on that origin for the staging client at `https://auth.hamzalabs.dev`. Provide `OIDC_CLIENT_SECRET` and `DATABASE_URL` through secret bindings. The client uses authorization code, PKCE, nonce and a host-only session. Invites refer to issuer subject IDs. Configure the private `BLOBS` bucket and SQLite-backed `ROOMS` namespace separately for staging. The host rejects traffic while `LIVE_ENABLED` is false.
- The singleton in `maktab_live.settings` starts at 10 active shares per owner, 25,000,000 bytes and 30 days in Trash. A successful stop compares the saved revision, clears grants and releases the slot. The hourly sweep removes expired sessions, rejected upload remnants, and expired rooms with their genesis objects. No history rows are pruned for active rooms.
- The Durable Object orders edits and permission changes. SQL stores the current projection and appends each event in one statement. Retries reuse operation IDs. The initial field data lives in R2. An acknowledgment follows commit. Do not log input, SQL errors, tokens, cookie values, subjects or document IDs. The regional native server can write redacted telemetry using `MAKTAB_LOG_DIR`. WASM has no file logger.

## Scope and release gates

The panel currently shares a selected text field, cell, shape label or PDF page note. The staging protocol `maktab.live.v1` sends current semantic fields and comments. A reconnect reads a fresh projection. It never streams the event log, source package, grants or R2 keys to a viewer or commenter. The offline queue key survives reload in the same tab. Closing that tab before synchronization can strand pending edits. Stop Sharing saves and verifies a JSON projection using a browser file handle. It is unavailable where a confirmed write cannot be made.

The regional Rust `maktab.collab.v1` handler uses its existing room actor and restricts raw updates to editors and owners. The Worker imports the Rust access policy. Its separate SQL projection store does not yet host the regional CRDT actor. Full-document co-editing, native file round trips, cross-device recovery, re-sharing from Trash, account lifecycle integration and an independently reviewed security and restore drill remain release gates. Do not enable production traffic.

# Maktab live staging host

This service is disabled by default. It has no Cloudflare routes. Use synthetic documents on an isolated staging origin. The native application still starts with sharing off.

## Exercise without production access

From the repository root with Node 22.15 or later, run

```sh
npm ci --prefix workers/cloud-server
node --test --experimental-strip-types workers/cloud-server/tests/*.test.ts
node scripts/db/migrate-neon.mjs --dry-run
npm run typecheck --prefix workers/cloud-server
```

`MAKTAB_LOCAL_SHARED=1 node --test --experimental-strip-types tests/shared-notes/live-panel.spec.ts` lets people write one document together in Chromium, Firefox and WebKit. It uses the staged release under its Content Security Policy and the real room. Only the database, the blob store and sign-in are kept in memory. `MAKTAB_BROWSER=webkit` picks one engine. It needs `playwright` and `ws` in the root folder.

The dry run prints the complete installation transaction and an illustrative compute cost. It does not read a connection string or load a driver. Only explicit `--apply` connects to a Neon host using `DATABASE_URL`. Use a separate migration identity and an empty staging database. Never commit secrets. The installation holds a transaction advisory lock and preserves existing settings on a repeat run.

The `cloud-dry-run` job in the edge workflow installs the schema twice on disposable PostgreSQL 18 and tests its limits. It builds the server policy as a wasm32 cdylib, generates the bindings under `generated/` and runs `npm run dry-run` from this folder. Wrangler bundles the Worker and `DocumentRoom` without publishing. No account or deployment credentials are required.

## Staging wiring

- Keep the original web launcher for normal releases. Set `MAKTAB_LIVE=1` only when staging a build of the edge gateway with explicit sharing enabled. A click on Share or a share invitation loads the panel with its own modules. The document library (Loro 1.21.1, 2.4 MB before compression) is loaded only by somebody who may edit. All of it is pinned by content and outside the launcher, and staging fails when the library is not the version in `package-lock.json`.
- The static gateway forbids API and share paths. A staging operator must send `/v1/live`, `/v1/live/*` and `/s/*` to the cloud service on the same HTTPS origin, without caching, referrers or request URL logging. Do not route the entire site to the cloud service.
- Keep `ORIGIN` exact. Register `/v1/live/callback` on that origin for the staging client at `https://auth.hamzalabs.dev`. Provide `OIDC_CLIENT_SECRET` and `DATABASE_URL` through secret bindings. The client uses authorization code, PKCE, nonce and a host-only session. Invites refer to issuer subject IDs. Configure the private `BLOBS` bucket and SQLite-backed `ROOMS` namespace separately for staging. The host rejects traffic while `LIVE_ENABLED` is false.
- The singleton in `maktab_live.settings` starts at 10 active shares per owner, 25,000,000 bytes and 30 days in Trash. A successful stop compares the saved revision, clears grants and releases the slot. The hourly sweep removes expired sessions, rejected upload remnants, and expired rooms with their genesis objects. No history rows are pruned for active rooms.
- The Durable Object holds one Loro document and orders edits, comments and permission changes. Each accepted update is one row in `maktab_live.changes`, and an acknowledgment follows its commit. The first version and a checkpoint about every 200 changes lie in R2. An operation that is sent again is recognized by its ID. Do not log input, SQL errors, tokens, cookie values, subjects or document IDs.
- Install the schema before the Worker that needs it, with `--apply`. `npm run deploy` first runs `npm run check-schema`, which compares the database in `DATABASE_URL` with `schema.sql` in a read-only transaction, and stops if a table, column, index, trigger or the body of a function is missing. `node scripts/db/migrate-neon.mjs --check-sql` prints the same question for `psql`. An older Worker keeps working with the newer schema. While the `mentions` table is missing, edits and comments that name nobody are still written, and only a comment that names somebody fails.
- The database checks the right to write once more in the statement that writes. If a grant was taken back or ran out after the room had read it, nothing is written, the person is disconnected and everybody else goes on. The statement also gives back the policy of that moment, and whoever lost their access by then gets nothing of the change.
- A comment or a reply that has `@` before an account ID, or before the short name that the panel shows for somebody, is recorded for that person in `maktab_live.mentions`, together with the comment. Only somebody who may read the document at that moment is recorded, once for each comment, and the author does not learn of the others. Whether they may read is asked again in the statement that writes. `GET /v1/live/<id>/mentions` lists what the signed-in person has not seen, newest first and 100 at a time. `nextCursor` is the `cursor` of the next page. A `POST` with the comment marks it as seen. This service sends no mail or push message.
- When two people write one cell at the same time, the later value stays. The other one is kept with the change and listed by `GET /v1/live/<id>/conflicts`, for the owner and editors only, until somebody puts it back. That is written with the change that did it, so it stays settled when the cell changes again. One change keeps up to 1,000 of them.

## What is shared

| App | In the shared document |
|---|---|
| Nosos | Paragraphs and table cells with direction, alignment, style, bold, italic, underline and links |
| Jadawel | All sheets, with the value or formula of each cell |
| Shara2e7 | All slides, with the text, place, size, angle and colors of each shape |
| Rosoom | All pages, with nodes, connectors and their labels |
| Wathaeq | Notes, highlights and review comments on each page, bound to the SHA-256 of the PDF. The PDF itself is neither uploaded nor changed |

Somebody shares the document that is open, with the edits made so far, a file they choose, or an empty document. If an edit cannot be read, nothing is shared and the panel says so. `.docx`, `.xlsx`, `.pptx`, `.pdf`, `.csv`, `.drawio`, `.txt` and `.md` are read in the browser. Speaker notes, comments inside the file, hidden properties, pictures and macros are left out. A shared document holds up to 50,000 parts and 100,000 filled cells.

Editors and owners speak `maktab.collab.v1`, the frames of the Rust crate, and get the whole document with its history. Commenters and viewers speak `maktab.live.v1` and get only what is on the page now: no history, no deleted text, no version vectors. When an editor becomes a viewer, the copy with the history is dropped. A revocation closes the socket at once.

Edits are first kept in IndexedDB, encrypted with a key that only this tab has, and then sent. After a lost connection or a reload the same tab sends what is missing. A tab that is closed for good before that takes the key with it, so its unsent edits are lost. Entries older than 30 days are removed.

## Known limits and release gates

- The shared document is edited in the panel. Changes of others are not written back into the file that is open in the app, and formulas are shown but not calculated there.
- OpenDocument and SVG files cannot be shared yet. "Save and stop sharing" saves a JSON copy that can be shared again, not an Office file.
- The history of a document grows until sharing stops. Nothing is compacted.
- Large documents open slowly. With 20,000 paragraphs, creating one took about 14 seconds in a local workerd and opening it about 17 seconds, on a busy computer. An edit after that took 0.1 seconds. Measure processor time and the memory of the Durable Object (128 MB) on staging before raising any limit: workerd does not enforce them locally.
- An owner invites by account ID. The person who is invited sees that ID in the panel after signing in.
- Restoring from the Trash, the end of an account, an independent security review and a restore drill are still open. Do not enable production traffic.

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

- Keep the original web launcher for normal releases. Set `MAKTAB_LIVE=1` only when staging a build of the edge gateway with explicit sharing enabled. A regional server takes one that is staged with `MAKTAB_HOST` as well, see [its README](../../crates/maktab-server/README.md#the-web-editor). A click on Share or a share invitation loads the panel with its own modules. The document library (Loro 1.21.1, 2.4 MB before compression) is loaded only by somebody who may edit. All of it is pinned by content and outside the launcher, and staging fails when the library is not the version in `package-lock.json`.
- The static gateway forbids API and share paths. A staging operator must send `/v1/live`, `/v1/live/*`, `/v1/audit` and `/s/*` to the cloud service on the same HTTPS origin, without caching, referrers or request URL logging. Do not route the entire site to the cloud service.
- Keep `ORIGIN` exact. Register `/v1/live/callback` on that origin for the staging client at `https://auth.hamzalabs.dev`. Provide `OIDC_CLIENT_SECRET` and `DATABASE_URL` through secret bindings. The client uses authorization code, PKCE, nonce and a host-only session. Invites refer to issuer subject IDs. Configure the private `BLOBS` bucket and SQLite-backed `ROOMS` namespace separately for staging. The host rejects traffic while `LIVE_ENABLED` is false.
- The singleton in `maktab_live.settings` starts at 10 active shares per owner, 25,000,000 bytes and 30 days in Trash. A successful stop compares the saved revision, clears grants and releases the slot. The hourly sweep removes expired sessions, rejected upload remnants, and expired rooms with their genesis objects. No history rows are pruned for active rooms.
- The Durable Object holds one Loro document and orders edits, comments and permission changes. Each accepted update is one row in `maktab_live.changes`, and an acknowledgment follows its commit. The first version and a checkpoint about every 200 changes lie in R2. An operation that is sent again is recognized by its ID. Do not log input, SQL errors, tokens, cookie values, subjects or document IDs.
- Install the schema before the Worker that needs it, with `--apply`. `npm run deploy` first runs `npm run check-schema`, which compares the database in `DATABASE_URL` with `schema.sql` in a read-only transaction, and stops if a table, column, index, trigger or the body of a function is missing. `node scripts/db/migrate-neon.mjs --check-sql` prints the same question for `psql`. An older Worker keeps working with the newer schema. While the `mentions` table is missing, edits and comments that name nobody are still written, and only a comment that names somebody fails.
- The database checks the right to write once more in the statement that writes. If a grant was taken back or ran out after the room had read it, nothing is written, the person is disconnected and everybody else goes on. The statement also gives back the policy of that moment, and whoever lost their access by then gets nothing of the change.
- A comment or a reply that has `@` before an account ID, or before the short name that the panel shows for somebody, is recorded for that person in `maktab_live.mentions`, together with the comment. Only somebody who may read the document at that moment is recorded, once for each comment, and the author does not learn of the others. Whether they may read is asked again in the statement that writes. `GET /v1/live/<id>/mentions` lists what the signed-in person has not seen, newest first and 100 at a time. `nextCursor` is the `cursor` of the next page. A `POST` with the comment marks it as seen. This service sends no mail or push message.
- When two people write one cell at the same time, the later value stays. The other one is kept with the change and listed by `GET /v1/live/<id>/conflicts`, for the owner and editors only, until somebody puts it back. That is written with the change that did it, so it stays settled when the cell changes again. One change keeps up to 1,000 of them.
- `POST /v1/live/<id>/settle` settles such a conflict for everybody. The later value stays, or with `restore` the other one is put back, in the same change that settles it. `written` is required. It is the number of the last change that wrote to the cell, as the conflict was listed, and `kept` is the value that the person saw there. The request is refused with `409 settled` when somebody else has settled the conflict, and with `409 changed` when anybody has written to the cell since, even if it reads the same again. A conflict listed as `replaced` is about a value that came after both of the two, so it can only be kept.
- Versions are numbers of the document and nothing is copied for them. A checkpoint keeps one by itself, and an editor can name the current one. `GET /v1/live/<id>/versions` lists them, newest first, and `?rev=` shows what the page looked like, without history. Restoring is a new change on top of all others, so nothing is ever removed. `?rev=` also gives `head`, the newest revision at that moment, and restoring sends it back as `expected`. It is refused with `409 changed` when somebody has changed the document since the person looked, who then has to look again, and with `409 unchanged` when the document already reads like that version. The owner decides whether commenters and viewers may see earlier versions. They may not at first. Open connections learn of a change of that at once, in a `policy` message.
- The owner's list of people and links is at `GET /v1/live/<id>/access`. A link has a role too. Without signing in it always means reading only. Who signs in and opens a link for commenters or editors gets that role for as long as the link has, and loses it when the link is revoked. What the owner gives somebody by name (`grants`) and what links give them (`joined`) are kept apart, and the highest that has not ended counts: a link never takes away an invitation, and when it ends the invitation is still there. A changed role or a revocation reaches open connections at once.
- A link to a document of an organization leads only its own accounts there, also for reading. Everybody else gets `403 denied` and no cookie.
- `GET /v1/live/<id>/people` lists who may read the document, for the names after `@`. It goes to the owner, editors and commenters.

- "Sign out" at the top of the panel ends the session of this browser at this host with `POST /v1/live/logout`. It ends no sharing, and not the session at the identity provider. It first asks the user to send, save or discard what was not sent, or to finish with a shared document in another tab. A document that is opened meanwhile waits for the answer. Browsers without Web Locks cannot sign out here, and a tab that cannot take its lock opens no document. If an answer never comes, editing stays paused until the user tries again or opens the document again. When the server refuses a connection, the panel first asks whether the account of this document may still open it, and under which recovery generation. Only a refusal that names that account, a lower role or another generation deletes the edits on the device; an older sign-in, another account or no answer leaves them there, encrypted, for the account that wrote them. Comments, replies, suggestions and drafts, and edits that the device could not store, stay in the memory of the tab until they are sent, saved or discarded. Another account sees how many there are, and not what they say. They are lost if the tab is closed in spite of the warning of the browser.
- `live-actor` binds a request to an account. The value is the `bound` of `/room`, which is there for everybody with an account where this works, in the cloud and on regional servers. A server refuses a request that names somebody other than the signed-in account with `412 actor`, and with `401 login` if nobody is signed in, before it reads or writes anything. A link ticket never answers for an account that was named. Answers name the account they were given to in the same header, so a `403` without it says nothing about anybody. Sockets use `?actor=`. Clients without the header work as before. On a server without it, the panel deletes nothing after a `403`. It sends comments that were queued before a connection, or whose sending was not confirmed, only when the user says so, each time. A comment keeps its `id`, so sending it again does not repeat it.
- On a regional server an account is a provider and a subject, and `bound` is made of both. So two people whose providers call them the same never share it. For accounts of ours it is the same as `actor`. For those of an organization's provider `actor` is still the name from before, because browsers keep unsent edits under it. Their key is of one account in any case. The server takes that older name in `live-actor` only while a single account has the subject. What a comment was written by is kept by the number of the account. If an older comment has a name that two accounts share, a retry or a decision of a commenter about it gets `409 writer`.

## Organizations and the audit log

Somebody can sign in with the identity provider of their organization at `/v1/live/login?org=<handle>`. Whoever runs the service adds the organization in the panel, with "Organizations" on its first page, or with `POST /v1/live/organization`. Their account IDs are in the binding `LIVE_OPERATORS`, a JSON array, and they need a session with a second factor. Accounts of an organization are never operators. The admins of an organization find the same form under "Organization", next to the audit log, for everything but the issuer and the switch: with another issuer all its accounts would be others, and nobody could sign in to undo it. The service asks a new issuer for its discovery document before it saves it. A change is one statement with its record in the audit log, and it is refused with `409 changed` when somebody else has changed the settings since. The settings are in `maktab_live.organizations`:

| Column | Meaning |
|---|---|
| `handle` | What people type to sign in |
| `issuer` | The exact `https` issuer. Its discovery document has to name the same one |
| `client_id` | The client that is registered there, with `/v1/live/callback` as its redirect address |
| `domains` | The domains of verified e-mail addresses that may sign in, as a JSON array. An empty one lets in every account of the provider |
| `admins` | The account IDs that may read the audit log |
| `enabled` | `false` ends every session of the organization |

The client secrets are one secret binding of the Worker, `OIDC_ORG_SECRETS`, a JSON object from `handle` to secret. They are never in the database and never in an answer. The form only says whether there is one. Set the secret and register the redirect address before switching an organization on.

A sign-in that comes back wrong ends there: the cookie of the attempt is taken away, with `400 invalid` for an unknown or broken attempt, `403 denied` for a token or an account that is not accepted, and `503 unavailable` only when the provider does not answer. A provider that announces `iss` in its answer (RFC 9207) has to send it. A session ends with its organization: each statement that writes asks for both.

A token is accepted only when its signature is one of the keys of that issuer (RS256 or ES256), and issuer, audience, authorized party, expiry, start, age and nonce are right. The session belongs to that organization, and its accounts have IDs that no other organization can have. A document of an organization cannot be shared by name with accounts outside it.

Sign-ins, refused sign-ins, changes of access, revocations and readings of the log are recorded for each organization in `maktab_live.audit_events`. Each record has the hash of the one before it, in the format of `crates/maktab-crypto/src/audit.rs`. A change of access and its record are written in one statement. There are only hashes of account and document IDs and fixed words in it, and the database refuses to change or delete a record. `GET /v1/audit?after=<seq>` gives it to an administrator who signed in with a second factor, as on the regional servers. `/v1/live/audit` is the older name of the same. The panel computes every hash again and shows the number of the first record that does not fit. That proves that the records follow from each other. Somebody who controls the database could still write a new chain from the start, so export the log now and then and keep it somewhere else.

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
- The regional servers answer the same requests about versions, people, access, mentions, conflicts, organizations and the audit log. They have accounts, documents and audit chains of their own, which this service does not read.
- Only single documents that somebody shares are here. Folders are not copied to this service or kept the same on several devices: that was decided against in [`docs/spec/03-sharing-only.md`](../../docs/spec/03-sharing-only.md) and [`docs/spec/05-storage-plan-option.md`](../../docs/spec/05-storage-plan-option.md).
- Restoring from the Trash, the end of an account, an independent security review and a restore drill are still open. Do not enable production traffic.

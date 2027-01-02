# `maktab-server` — Regional BFF & PostgreSQL Setup

`maktab-server` implements Maktab's regional BFF, identity/session handling, Drive/ACL/sharing, Standard envelope storage, upload quarantine, tamper-evident audit chain, Arabic/English search, Templates Gallery, and collaboration genesis persistence.

The crate compiles natively and for `wasm32-unknown-unknown`. Regional PostgreSQL adapters are enabled on non-`wasm32` targets.

## The server program

`maktab-server` is also a program (`src/bin/maktab-server`), built as a container image by [`Dockerfile`](Dockerfile).

- `maktab-server serve` exposes `GET /livez` for liveness and `GET /readyz` for database readiness. By default, known service routes return `503 route_closed`, unknown paths return `404 not_found`, and a different regional host returns `403 wrong_region`. The optional loopback mobile gateway and regional live sharing are independent.
- `maktab-server migrate` applies the migrations that are missing, then creates the logins below or sets their passwords to the ones in their addresses. Run it by hand. `serve` never does it.
  - Each migration and its record are committed in one transaction, so a run that is cut off leaves both or neither. `0604_share_audit_regions` has a first part of its own, which can run twice. Run `migrate` again to continue. An error names the migration.
  - SIGTERM and SIGINT stop it. It cancels the statement in the database, which undoes the open migration, and ends with exit code 1.
  - Only one runs at a time. A second one, or `scripts/db/migrate.sh`, stops with "another migration is running".
  - The owner's address and the login addresses must name the same server: the same host, apart from `-pooler` at the end of its first part. That is Neon's rule for names. A provider that names its pooler differently needs a change here first.

| Setting | Used by | Value |
|---|---|---|
| `MAKTAB_ENVIRONMENT` | serve | `production`, `stage` or `qa` |
| `MAKTAB_REGION` | serve | `eu` or `us`. `me-ksa` is refused: no database in the Kingdom has been checked. |
| `PORT` | serve | Optional, `8080` |
| `MAKTAB_SHARING` | serve | Optional, defaults to `off`. Set `on` only with the live configuration below. |
| `MAKTAB_APP_DATABASE_URL` | both | Pooled address, login `maktab_login_app` |
| `MAKTAB_DRIVE_APP_DATABASE_URL` | both | Pooled address, login `maktab_login_drive_app` |
| `MAKTAB_DRIVE_LOCATOR_DATABASE_URL` | both | Pooled address, login `maktab_login_drive_locator` |
| `MAKTAB_COLLAB_DATABASE_URL` | both | Pooled address, login `maktab_login_collab` |
| `MAKTAB_AUDIT_SIGNER_DATABASE_URL` | both | Optional. Pooled address, login `maktab_login_audit_signer`. Without it `GET /v1/audit` answers 503. |
| `MAKTAB_IDENTITY_RESTORE_DATABASE_URL` | both | Required with `MAKTAB_SHARING=on`, otherwise unused. Pooled address, login `maktab_login_identity_restore`. Give it to `migrate` too, which creates the login. |
| `MAKTAB_OWNER_DATABASE_URL` | migrate only | Direct address, database owner. `serve` refuses to start when it is set. |

A missing or invalid setting stops the program with exit code 2 and its name, never its value. The database connection always uses TLS and always checks the certificate and host name, whatever `sslmode` says; `SSL_CERT_FILE` names other trusted roots.

`/readyz` is not ready when the database is unreachable, not migrated, has a different sharing setting from the server, or when a login can do more than its one service role. It checks only when asked and repeats an answer for 5 seconds. A caller that disconnects does not end a check or cause another one. Point a host's regular health check at `/livez`: a regular `/readyz` would keep a database that sleeps when idle awake, and Neon bills that time. Keep `/readyz` off the public address.

### Regional live sharing

Use one regional server and one pre-provisioned tenant and workspace per deployment. Terminate TLS at a trusted proxy, restrict direct access to the listener, preserve Host, Origin and HTTP/1.1 WebSocket upgrade headers, and keep cookies, callback queries and share paths out of logs. The browser application has to be on the same origin: see [the web editor](#the-web-editor). Register `/v1/live/callback` on that origin with the environment's Hamza OIDC issuer.

Run `migrate` first. Provision the enabled default Hamza SSO binding, identities, active organization and workspace members, and a Drive root folder with its depth-zero ancestor record. This server only invites existing workspace members. Set all of the following for `MAKTAB_SHARING=on`.

| Setting | Value |
|---|---|
| `MAKTAB_LIVE_ORIGIN` | Exact HTTPS origin for the configured environment and region, without a trailing slash |
| `MAKTAB_OIDC_CLIENT_ID`, `MAKTAB_OIDC_CLIENT_SECRET` | Exact client ID for this environment and region from `hamza-labs-auth/config/clients.*.json` and its own secret. Both callbacks share one regional client. The server rejects other client IDs at startup. |
| `MAKTAB_LIVE_TENANT`, `MAKTAB_LIVE_WORKSPACE` | Existing tenant and workspace UUIDs |
| `MAKTAB_CHECKPOINT_DIR` | Absolute path to an existing private, writable, durable directory supporting hard links |
| `MAKTAB_LIVE_KEY_ID`, `MAKTAB_LIVE_KEY` | Workspace data key UUID and 32 random bytes in standard base64 |
| `MAKTAB_SESSION_KEY` | Separate regional root of 32 random bytes in standard base64 for session handles, login state, encrypted comments and the history of versions, mentions and conflicts |
| `MAKTAB_LIVE_OPERATORS` | Optional. JSON array of the Hamza account IDs that run this deployment and may set the organization's own sign-in |
| `MAKTAB_ORGANIZATION_SECRET` | Optional. The client secret for the organization's own sign-in. Required before that is switched on |
| `MAKTAB_WEB_DIR` | Optional. Absolute path to the staged web editor of this host, read-only. Without it the server has no pages |

Inject keys from the deployment secret store and retain them with backups. Replacing keys or losing the checkpoint volume can make existing documents unreadable. Keep the volume outside the web root. Back up the volume and database together. The server retains covered WAL rows and moves stopped documents to Drive trash. It does not schedule permanent deletion.

Before enabling sharing, mount a dedicated regional write-once volume at `$MAKTAB_CHECKPOINT_DIR/revocations`. Keep it independent of both database and checkpoint restores. The service needs to list and read existing records and create new ones. Enforce retention and deny overwrites and deletes at the storage layer. The server creates each entry exclusively and syncs it before the database commit. An ordinary writable directory alone provides no protection from external deletion. A missing directory or unreadable record blocks live Drive access.

Mount a second volume of the same kind at `$MAKTAB_CHECKPOINT_DIR/identity-revocations`. It holds one record for every change that moves the organization's sign-in to another provider, switches it on or switches it off. The directory must exist, also when it is empty: while it is missing or a record cannot be read, nobody can sign in and all live routes that need an account answer 503. Keep every record, because the server compares the newest one with the database.

After a restore, keep traffic closed. Read the surviving entries with `drive::pg::live::LiveLedger` and include them in the regional gateway's revocation reconcile before reopening. An entry absent from `drive_ledger_applied` fences the workspace. Reconcile reapplies revoked grants, limits downgraded roles and clears access to stopped documents. An earlier expiry conservatively removes the restored grant. Reconcile also covers a failed database commit after an entry was persisted.

The identity tables are reconciled by the server itself, from the second volume, as it starts. It makes the changes again that the database lacks. If the database is fenced, by hand or because it noticed the restore, the server then signs everybody out and lifts the fence. Until that has worked nobody gets in: all live routes that need the database answer 503, and each new request tries again. So a missing volume, an unreadable record or a refused `maktab_login_identity_restore` keeps the server closed. The log says `live.organization.reconciled` with `accepted` true or false. A fence that is set while the server runs closes it until it is restarted.

If a running server finds an unfenced database behind the ledger, it moves the sign-in on to the newest recorded version, which ends every session of an older one. The restored settings of the sign-in then count for nothing: only operators get in until one of them has saved them again. The same happens when a change of the sign-in failed after it was recorded. See the [restore runbook](../../docs/runbooks/r2-blob-gateway-dr-restore.md#the-organizations-own-sign-in).

The database owner controls the second switch with `UPDATE public.sharing_settings SET enabled = true`. Leave it false for ordinary deployments. A mismatch returns 503 with `sharing_disabled_in_database` when the server is on or `sharing_enabled_in_database` when it is off. Check `/readyz` before admitting traffic. To disable, take the deployment out of service, set the database switch false and restart with sharing off.

The allowlist covers `/v1/live`, its login, callback, logout, signout and organization routes, `/v1/audit` (also as `/v1/live/audit`), `/s/{secret}`, and for each document its room, checkpoint, projection, comments, versions, restore, conflicts, settle, people, mentions, access, invite, link, revoke, stop and recovery routes. With `MAKTAB_WEB_DIR` it also covers `/`, `/manifest.json` and the files under `/assets/` that the manifest lists. A query is accepted only where a route has one, and only one key at a time: `org`, `handle`, `after`, `rev`, `before` or `cursor`. With sharing off the service routes answer 503 and there are no pages. The owner exports the current projection before stopping with its saved revision. Editors use `maktab.collab.v1` and authenticated checkpoints. Viewers, commenters, link readers and waiting editors use `maktab.live.v1` revision notices and fetch only current projections. A configured mobile service still receives native recovery requests and DPoP checkpoint downloads. Other service routes remain closed.

The routes answer as those of the Worker, whose [README](../../workers/cloud-server/README.md) describes them: a version is a revision of the log, restoring and settling are refused when the document moved on, and what a link gives is kept apart from what the owner gave by name. Migrations `0904_live_history` and `0905_member_tenure` add what they need. `/readyz` reports `database_not_migrated` until both are applied. Grants from before it keep working. Names of versions, unread mentions and open conflicts are sealed with a key derived from `MAKTAB_SESSION_KEY`.

Restoring a version that takes several changes writes all of them in one transaction or none. The restore is noted in the history before the document is written, so if the server stops in between, the next request that restores or lists versions puts the list right from the receipt in the log. Comments are not part of the log here. Editors therefore also get text messages next to the binary frames of `maktab.collab.v1`: `comments` when there are new ones to fetch, `mention` when one names them, and `conflicts` when somebody has settled one.

#### The web editor

The server can have the editor on its own address, so that pages, API and sockets are one origin. The browser asks only the address it was loaded from, so there is nothing else to configure, and no other origin is allowed in. The anonymous preview at `app.maktab.hamzalabs.dev` stays as it is, without sharing.

For a signed-in account, `GET /v1/live` returns `subject`, `account` and `originalUploadFormats`, and in the header `live-session` a name for the session. `account` is an opaque name of the provider and the subject together. With it in the header `live-actor`, `POST /v1/live` creates a document for that account only, and otherwise answers `412`. `POST /v1/live/signout` with the name of the session ends that session and no other. The Worker's README describes it. Regional servers return an empty list and accept only the visible document as JSON. The staging Worker lists the original formats it accepts. The editor asks an older server without `account` once more right before it shares, and asks again if it has heard of somebody else meanwhile. If the panel is opened again before the upload begins, nothing is shared. The editor shares visible content by default and offers the original only for a recognized list. An older server that omits the list still supports visible sharing. If support changes after someone chooses the original, the editor stops the upload.

**Roll out the servers first.** `live-actor` on `POST /v1/live` protects only if every server that can get the request enforces it. So put the new Worker, or the new build of every regional instance behind the address, into service first. Check that none of the older ones gets requests any more, and only then publish the page that sends the header. In a mixed deployment a new server can answer the `GET` with an `account`, and an older one can get the `POST`: it ignores the header and creates the document for whoever is signed in then. To roll back, go the other way: first the page, and the servers only after that. A tab that has the newer page open goes on using it, so with an older server behind it the same gap is open until that tab is loaded again. A server without `account` is used with the older comparison of the subject right before the upload. That leaves a short gap, and cannot tell two accounts of one subject apart.

CI makes an archive for each host that it tests. The `regional-archives` job of [`web.yml`](../../.github/workflows/web.yml) keeps them for 30 days, for commits on `main` whose tests passed:

| Host | Archive |
|---|---|
| `eu.maktab.qa.hamzalabs.dev`, `us.maktab.qa.hamzalabs.dev` | Artifact `maktab-web-<host>` |
| `eu` and `us` in `stage` and `production` | None yet. The server and the scripts take these hosts, but no test opens them in a browser. |
| `me` (`me-ksa`) | None, and the scripts refuse it, as the server does: no database in the Kingdom has been checked. |
| `ae` | None. It has no registered host. |
| `app.maktab.hamzalabs.dev` | None. The anonymous preview has its own release, without sharing. |

An archive does not open a region. Admission, database and secrets are separate steps.

1. Take the archive of the exact host from a finished run. The run has to say `push`, `main` and `success`. Files of a pull request are only for its tests.

   ```sh
   run=<run ID> host=eu.maktab.qa.hamzalabs.dev
   gh run view "$run" -R Hamza-Labs-Core/Maktab --json workflowName,event,headBranch,conclusion,headSha
   gh run download "$run" -R Hamza-Labs-Core/Maktab -n "maktab-web-$host"
   ```

2. Check and unpack it. Compare the digest with the one in the summary of the run. The last command needs a checkout of this repository. It checks every file, the host and the commit, which is the `headSha` from above:

   ```sh
   commit=<headSha>
   name="maktab-web-$host-$(printf %.12s "$commit")"
   sha256sum -c "$name.tar.gz.sha256"
   tar -xzf "$name.tar.gz"
   node --experimental-strip-types <checkout>/workers/edge-gateway/scripts/regional-archive.ts check "$name" "$host" "$commit"
   ```

   `release.json` says where the files come from and has the digest of `web/manifest.json`, which has those of all other files.

3. Give the folder `web` to the server. Mount it read-only, for example with `-v "$PWD/$name/web:/web:ro" -e MAKTAB_WEB_DIR=/web`, or build an image on top of the server's with `COPY <name>/web /web` and `ENV MAKTAB_WEB_DIR=/web`. Use a new folder for each archive and never unpack one over another. Keep the one before it, to go back.

4. Start with `MAKTAB_SHARING=on`. With sharing off the setting is not read and `/` answers 404.

To stage a pack by hand, after the web build that the `web-shell-build` job shows:

```sh
npm ci --prefix workers/cloud-server --ignore-scripts
MAKTAB_LIVE=1 MAKTAB_HOST=eu.maktab.qa.hamzalabs.dev \
  node --experimental-strip-types workers/edge-gateway/scripts/stage-release.ts \
  target/web-bindgen target/regional-web target/worker-bindgen target/nosos-fonts/nosos-text/fonts
```

The server reads the whole pack once, as it starts, and checks every file against the manifest, also the whole page. It stops with exit code 2 when the pack is for another host, was staged without sharing, or has a file that is missing or changed. To update or go back, start it with the other pack. A page that was open before may then ask for a file that is gone, and has to be reloaded.

Anybody may load the pages. They hold no document and need no account, no cookie and no database; documents are protected by the API. Another host gets 403 for them too. They have the content security policy of the preview. The server does not compress. Let the proxy compress `/assets/`, and let it change nothing in `/` and `/manifest.json`, because the browser checks their content.

Edits that could not be sent yet are kept under `/v1/live/<id>/recovery`, for the same person on the same device. The browser encrypts them before they leave it, and the server cannot read them. They are in `$MAKTAB_CHECKPOINT_DIR/recovery`, which the server creates. There are at most 8 copies for a person and 32 or 25 MB for a document. They are deleted when they have been sent, when the person may no longer edit, also because the invitation ran out or their membership was suspended, and when the document is stopped. An invitation or membership that is given again after such a break starts with no copies.

#### The organization's own sign-in

A deployment has one organization. Its members can sign in with an OpenID provider of their own instead of Hamza SSO:

1. Register the callback of the live origin at the provider, with authorization code and PKCE, and set `MAKTAB_ORGANIZATION_SECRET`.
2. Provision an identity for each member with the provider's issuer and `sub`, and their organization and workspace membership. No account is created by signing in.
3. An operator signs in with a second factor and enters issuer, client ID and mail domains in the panel, or sends them to `POST /v1/live/organization`. The server asks the issuer for its discovery document first.
4. Switch it on in the same form. That ends all earlier sessions. From then on only accounts of that provider and the operators get in, a share link leads only members to a document, and a link without an account opens nothing.

The issuer must be `https`, without a slash at its end, and must not lead to a private network address. Tokens may be signed with RS256 or ES256. Administrators of the organization (`owner` or `admin` in `org_members`) can change the client ID and the domains. The issuer and the switch are for operators. Who is a member or an administrator comes from the directory and is only shown in the form.

#### The audit log

Sign-ins, refused sign-ins, changes of access, revocations, changes of the sign-in and readings of the log are appended to the chain of the tenant, in the transaction of the change itself where the same role makes both. The setting of the organization's sign-in and its record are saved by the same database function, so there is never one without the other. If the record cannot be written, the answer is 503 and nothing has changed. A document appears as a part of the hash of its ID, as on the Worker. `GET /v1/audit?after=<seq>` gives the log to an administrator who signed in with a second factor, and records that it was read.

The Worker is independently disabled by default. From `workers/cloud-server`, use `npm run dry-run` and `npm run dry-run -- --env live-staging` to inspect the two binding sets. Neither profile configures a public route.

### Regional sign-in identity (verification library only)

`auth::regional_identity::RegionalIdentityVerifier::registered` selects the environment and region from trusted deployment settings. Supply the callback request head, transaction nonce digest (SHA-256), original ID and access tokens, and current time. The verifier checks the exact host, both ES256 signatures against pinned discovery, issuer, single client, expiry, matching subjects and the ID token's mandatory `at_hash`. It requires a password sign-in and an ID token issued within the last five minutes. Both protected types must be exactly `JWT`, so each token also has its own required claims.

The result contains the registration, OIDC subject and Auth user row ID from `properties.id`. This links one exchange only. Never log identifiers, email or tokens, or retain the bearer for matching. The verifier creates no mapping, establishes no membership and has no runtime caller. The contract comes from synthetic ME, EU and US QA exchanges in `hamza-labs-auth/scripts/fixtures/maktab-oidc.test.ts` at issuer `410eff9c` with OpenAuth 1.7.1. Recheck it on issuer upgrades and before live use.

### Regional account events (verification library only)

`auth::account_events::AccountEventVerifier::registered` takes the deployment environment, region and pinned discovery cache. It verifies a compact ES256 `secevent+jwt` (up to 16 KiB) for exactly that issuer and single client. The signed payload must describe one disable, enable, purge, export request or verification event. The verifier allows five minutes of delivery age and 60 seconds of future clock skew on `iat`. Auth signs retries again, so the original `toe` may be older. The delivery `jti` is a canonical UUIDv4 and `seq` is a positive JavaScript safe integer.

For account events, `sub_id.sub` carries Auth's user row ID (`properties.id`). OIDC login uses a separate subject. Verification events identify only the client. Never log the token or identifiers.

Delivery remains disabled. There is no receiver route or account or session change. Activation still requires issuer-side regional filtering, a durable verified identity mapping scoped to the issuer and client, replay and ordering checks, and end-to-end validation. A valid event alone cannot establish regional membership or revoke access.

### Regional sign-in bindings (inactive)

Migration `0906_regional_auth_bindings` adds an empty table that links a Hamza account to an existing regional actor. The key is issuer, client ID and the Auth user row ID. Each row also holds the actor (`identities.id`) and its exact OIDC subject, and the database refuses a pair that `identities` does not have. Row security is forced and no runtime role has table access. Nobody is enrolled. A binding gives no access: `org_members` still decides that for each tenant, and one actor can belong to several.

**Before 0906**, plan for a lock on `identities` while PostgreSQL builds the new index. As the migration owner in each region, check only aggregate byte lengths. A long issuer and subject can approach the index entry limit once the actor UUID and index overhead are added.

```sql
SELECT count(*) FILTER (WHERE pair_bytes >= 2500) AS unusually_long_pairs,
       max(pair_bytes) AS max_pair_bytes
FROM (SELECT octet_length(iss) + octet_length(sub) AS pair_bytes
      FROM public.identities) AS lengths;
```

The threshold is a conservative screen for 8 KiB pages. If any pairs are flagged, pause and validate index creation on an isolated copy before rollout. Keep identifiers out of logs and preserve their exact values.

Migration `0907_regional_binding_restore` requires the 0906 table to be empty. It fences inserts during recovery and gives each new enrollment a fresh UUID. Only the identity restore role can invoke replay through the private definer. The database trusts that reader to supply durable entries. A UUID by itself proves nothing.

Enrollment is not written. Before it may add rows, it has to meet these requirements:

- **Evidence.** The schema checks shapes and pairs, not proof. Only a verified exchange for the client registered for this environment and region may create a row. Never match by email.
- **Access.** Use a narrow `SECURITY DEFINER` function of a role without `BYPASSRLS`, with its own policy. Give the runtime roles no grant on the table.
- **Locks.** An insert takes a key-share lock on the identity row. Deleting that identity, or changing its ID, issuer or subject, waits for it and is then refused. Lock the identity first and the binding second, for enrollment and removal alike.
- **Deletion.** A purge removes the bindings before the identity, in one transaction. Ending a membership leaves the binding in place.
- **A changed subject.** The subject cannot be updated while it is bound. Whether a new subject may keep its actor is still to be decided.
- **Restore.** Before enabling writes, provide an immutable, region-wide `IdentityLedgerSink` outside the database and an authorized removal path that requires a durable `RegionalBinding` entry before commit. The current single-organization file ledger refuses these entries. Never reuse an enrollment ID. Replay removes only the original enrollment and cannot recreate later enrollments missing from a backup. Require new verified evidence for those.

Before the first enrollment, verify both migration prerequisites in every region. These are future requirements. The offline composite below has no supported cutover or import path for an existing deployment.

1. Carry the complete organization `Binding` history from every existing organization ledger into the regional ledger. Preserve entry IDs, tenant and region, timestamps, versions and enabled flags. Account for writes during cutover and verify gap-free replay from the oldest supported backup through the final write. Startup and reconciliation share one checkpoint across entry kinds. A new ledger containing only regional removals could silently skip older organization changes.
2. Retire every server and recovery build that lacks ledger completeness and enrollment conflict checks. Once enrollments exist, exclude those builds from normal operation, failover, restore and rollback. Verify that the replacement refuses incomplete history before allowing it to serve or lift a fence.

#### Exact removal for a single organization (inactive)

Migration `0909_regional_removal_lock` installs a private preflight. No runtime role, including identity restore, receives execute permission. Only synthetic tests opt in. The application writer continues to refuse regional entries before append. The server has no enrollment, lookup or removal endpoint.

`PgIdentityRestore::remove_regional_binding` requires the deployment tenant, the authorized original enrollment and actor IDs, and a current verified exchange for the same registered regional client. A fresh authorization can change the OIDC subject even for the same Auth user. A different subject fails closed. There is no email fallback or automatic rebinding. The operation neither changes membership nor signs out sessions.

The preflight locks the restore state without advancing the checkpoint, takes a key-share lock on the identity before locking the bindings, and checks the 0908 scope. PostgreSQL needs an update privilege for key-share locking. Only the private definer receives it on `identities.created_at` and a restrictive policy rejects every update. Keep all writers, including identity provisioning and recovery, stopped throughout this offline operation. It takes table locks and scans both histories while holding them.

The library requires matching single-tenant full replay and an applied marker for every existing receipt. It records the exact removal through the restore handle's ledger, then reads both histories again to confirm the one new receipt before using 0907 replay. If commit fails after append, verify the inventory and run startup replay before retrying. Only an absent enrollment with an exact applied receipt counts as a successful repeat. A new enrollment has its own ID. Keep the preflight ungranted until the prerequisites above and below are satisfied and a separate authorization workflow is reviewed.

#### One regional workspace membership (inactive)

The Unix-only `PgIdentityRestore::check_regional_membership` requires the trusted deployment scope, original sign-in binding version, current verified exchange, dedicated Drive `MembershipLedger` and an independent `auth::inventory::TrustedInventories` reader. A database, directories and Drive head rolled back together can agree even when a revocation is missing.

On each pass the reader must return the **current** identity and Drive membership histories for the registered environment, region and tenant, with a workspace ID for Drive. The lookup excludes local history IDs so an old handle cannot select a retired history. Each response must match the requested scope, active history UUID and SHA-256 of the exact manifest. Both scans compare the full set of file names and SHA-256 digests of canonical bytes, including checksums. Identity covers UUID files in both `identity-revocations` and `regional-binding-removals`, including organization tenure changes. Drive covers every numbered receipt in addition to the existing predecessor and head checks. Even an empty history needs explicit evidence. Missing, unavailable, mismatched or changing inventories fail closed. Each response must remain within its validity interval through completion.

**Only disposable tests supply storage.** For new offline histories, pass an `auth::inventory::InventoryWriter` to `provision_with_inventory` on both `SingleTenantBindingLedger` and `MembershipLedger`. The independent administrator must first authorize the exact unused scope and history UUID. Provision once on empty mounts before enrollment. Use `open_with_inventory` after a restart with the original history UUIDs and the **latest independently confirmed Drive head**. Both ledgers compare the complete current inventory on reopen and before append. Participating identity manifests use version 2 and participating Drive manifests include the environment. This keeps the original receipt encodings and prevents an ordinary untracked open. Existing local fixtures retain their original APIs and bytes. There is no import or upgrade from local files.

Under the directory lock, the writer reserves the exact successor against the full previous inventory, checks that current evidence is withheld, syncs the canonical file and directory, then publishes and verifies the new inventory **before SQL commit**. A database failure leaves the receipt and its evidence in place for replay. An interrupted reservation, ambiguous file write or failed publication can leave the scope pending indefinitely. Stop and investigate independently. Never discard a pending update, restore a cached answer, or re-provision during recovery. Store calls must release their locks before returning and must never acquire ledger or SQL locks. The observation also reads the authority while holding the Drive directory lock.

The offline `DurableInventories` implementation of `InventoryStore` takes a separately supplied `AtomicInventoryStorage`, a trusted clock and an answer lifetime. Only the administrator can install an initial `InventoryState::authorized` record, once per unused scope. The storage interface only reads and conditionally replaces existing records. Each reservation compares the complete predecessor, pins the manifest and history UUID and permits exactly one new file after provisioning. Identity UUIDs must be unique across both directories. Drive sequence numbers must start at one and have no gaps. Publication requires the exact pending pair. Only published histories yield current evidence. The answer lifetime never expires a reservation.

**After an ambiguous Drive write, keep the workspace offline and discard the handle.** Publication may have succeeded even if the reply was lost or the verifying read failed. In either case `head()` can still return the previous digest. Use `MembershipLedger::recover_with_inventory` with the trusted scope and pinned history UUID. It reads the authority by deployment and workspace, verifies the UUID and manifest, takes the last numbered digest (the manifest digest for an explicitly empty inventory), scans every file and confirms the inventory again. It never uses a cached head or adopts local receipts. If evidence is missing, pending or inconsistent, stop for independent investigation. Restore only independently verified exact files. Once both histories verify, run identity startup through `PgIdentityRestore::open` and use `reconcile_membership` for a nonempty Drive history. Follow the existing fence procedures and repeat the offline observation before retrying any change.

**Production independence remains unverified.** The restart tests run a new disposable authority process per request. Its temporary directory survives process exits and is separate from the test database and ledger directories, but shares the test host. Its checksum detects damage only. There is no production adapter or activation. Require independent authenticated regional administration, rollback-resistant storage outside PostgreSQL and both ledger rollback domains, durable atomic comparison, authoritative latest reads and independent retention of manifests and receipts. Never fall back to a shared restore domain. A validity interval cannot detect a stale provider. Operators still need a trusted clock, exclusive maintenance that excludes bypass writers, a procedure for ambiguous writes and verified backups.

During exclusive offline maintenance the check holds the identity restore and scope locks, the Drive directory lock and the workspace row lock. It checks both histories twice in the same database transaction. Migrations `0910_regional_membership` and `0914_regional_drive_history` keep the observation private. The existing storage and collaboration definers read only the scoped evidence under Drive row security. No runtime role, including identity restore, can call the new functions. Only disposable fixtures opt in.

Even a clear workspace fence can hide an unapplied restriction. The check requires every Drive receipt and rejects unknown or mixed evidence, outstanding audit debt, a stale epoch, a missing or damaged outcome, a reused revoked tenure and an expiry beyond its recorded limit. It uses the same predecessor and replay checks as Drive recovery. A pending restriction for any member blocks the workspace. Once applied, a restriction on another member or a genuinely new tenure can coexist with a successful observation. The check cannot prove who authorized that new tenure.

One final statement must match the exact registered account, subject, actor, active organization and workspace memberships and enabled default sign-in settings. Expiry, a guest role, suspension, a removed enrollment, a separate active provider, `ksa_local_only` or a foreign home fails closed. Success returns no identifier, role or grant. It describes that snapshot only. The check neither reconciles a restore nor creates an enrollment or session. There is no serving caller, cross-region fallback, KSA R2 access or change to regional availability.

#### Organization suspension and removal (inactive)

`PgIdentityRestore::revoke_org_membership` requires an independently authorized tenant, actor, exact current organization tenure and a target of suspended or removed. The single-tenant ledger pins the home and registered client. Migration `0911_regional_org_revocation` keeps the scope lock and transition check private. **Even startup with an empty composite requires the private history check.** Only disposable test databases opt in. No production role gains a privilege.

The offline writer holds the restore fence and scope locks, checks the entire history against the applied IDs and locks the member before appending. It rereads the original history plus exactly one new receipt, uses the existing monotonic membership update and verifies the result before commit. A suspension rotates the tenure. Supply the suspended row's new tenure for removal. A repeat of the original request succeeds only with its matching applied receipt and an absent or sufficiently restricted member. After an ambiguous write, stop, verify the independent inventory and run startup recovery before retrying.

Member receipts have a contiguous sequence independent of wall time. A snapshot must have applied a prefix. For an active member with outstanding receipts, the first missing tenure must match. Replay never grants membership and can escalate a suspension even though the intermediate UUID generated on recovery differs from the original. With all relevant receipts applied, a genuine later active tenure survives. A resurrected revoked tenure blocks observation, writes and fence lift. No changes are made to Drive memberships or session issuance.

**Reactivating a binding requires a version bump.** Once a disable receipt is applied, an enabled binding at that version or earlier blocks startup and fence lift. A later receipt can advance the version during replay but cannot turn sign-in back on. Reactivation requires a separate authorized change. The membership check also requires the sign-in version and saved organization login settings to match the current binding, with the separate provider disabled.

**Ordinary sign-outs have their own receipts.** A sign-out goes ahead when the ledger cannot take it, so its ID may have no file. Migration `0913_signout_receipts` records these IDs with their kind in `auth_signout_applied`. Only lasting changes still use `auth_ledger_applied`, where the composite rejects every ID missing from its history. A sign-out therefore no longer blocks startup, recovery or offline operations, and its receipt never counts as one for a membership, binding or device, even with the same ID. The composite stores no sign-outs. After a restore only the fence covers them: lifting it signs out every restored session. Set the fence by hand after every restore that PostgreSQL may not notice.

- **Databases that recorded a sign-out before 0913 still do not fit.** Their IDs stay in `auth_ledger_applied` without a kind and cannot be told apart from a membership or binding whose file was lost. Startup, recovery and offline operations keep refusing them. 0913 does not move, copy or delete them. Do not do so by hand. There is no adoption or import path.
- **Stop the older servers while 0913 is applied** if the database is meant for the composite. A sign-out already running in the old function can still leave its ID with the lasting changes. Afterwards older servers record sign-outs correctly, because the database functions keep their signatures.
- **Recover with a build that knows 0913.** An older recovery build looks for sign-outs among the lasting changes. With a ledger that contains sign-outs it repeats them at every startup and cannot lift a fence. `FileIdentityLedger` contains none, so the current deployment is not affected.
- **Restoring a backup from before 0913:** keep it fenced and offline, apply the migrations, then reconcile. Without 0913 a new build refuses a ledger that contains sign-outs. Where the ledger names a sign-out that has only the older ID, startup or the reconcile makes it again once. For an upstream sign-out this also ends later sessions of the same upstream session.

This requires exclusive offline maintenance and a verified history from inception. A missing tail lost from both the snapshot and the storage listing still requires independent detection. This cannot prove the provenance of a new tenure or cover changes made by other writers.

#### Drive workspace membership recovery (inactive)

The Unix library `drive::pg::membership::MembershipLedger` uses the v2 manifest and receipt format. It cannot import experimental v1 histories. It covers one dedicated workspace in `me-ksa`, `eu` or `us`. Use it only for exclusive offline maintenance with a complete membership history from inception. Verify operator authority, the tenant, workspace, home, history UUID, current digest and both connections to the same regional primary independently. Stop writers, readers and other recovery jobs before starting. Keep traffic off on any error, even if PostgreSQL shows a clear fence.

- Provision one empty, absolute physical directory on regional write-once storage outside the database restore domain. Protect the mount and all ancestors, require complete listings, exclusive creation, file and directory sync and working directory locks. Never provision during restore. Retain the history UUID and current head independently. The head is the SHA-256 digest of the latest numbered file, or of the manifest before the first write. Each canonical file includes its predecessor digest. Verify the independent inventory through the last append before calling `open`. A stale digest paired with a rolled-back directory and database cannot be detected locally.
- `revoke_membership` uses the verified Drive admin login and requires the exact current tenure. It can remove, deactivate, demote to guest or shorten expiry. A combined demotion and earlier end is a single receipt. Migration `0912_workspace_member_tenure` rotates tenure in both directions between member and guest. **This also invalidates saved live-draft recovery for that member**, even if the previous kind is later restored. The writer checks the entire applied history, locks the workspace and membership rows, updates the epoch and records the receipt ID in the same transaction. It syncs and verifies the file before commit. Treat any interruption as ambiguous. Include a durable append even when SQL rolled back. Stop on a torn file or uncertain inventory.
- `reconcile_membership` requires a nonempty verified history. Only an applied prefix is valid. The Drive app login fences the workspace and inserts the final receipt's reserved fence ID with audit pending in the same transaction. The admin login replays the missing suffix using only narrowing changes and records audit debt. A root restriction requires an exact tenure match on a present row. Each applied ID records the actual resulting tenure on that primary. The checksum detects inconsistent receipt and outcome data. Recovery assumes a trusted primary and cannot detect a privileged rewrite of both the data and its checksum. A successor names its preceding receipt only when the locked tenure matches that result. This lets replay verify continuity when the PostgreSQL trigger produces fresh UUIDs, including after a failed writer commit. Missing rows stay absent. An applied removal cannot delete a new tenure. An unexplained transition, including an intervening promotion absent from the backup, blocks recovery. Retry with the same inventory after interruption. The app rechecks history and debt, advances the epoch past the restored and recorded values, rotates the restore generation, settles debt and appends the audit records atomically. A fully applied, unfenced snapshot is checked without another rotation.
- A recorded end date caps that exact tenure, including the guest tenure after a combined demotion and expiry change. The trigger rejects widening past this cap or clearing it before the row changes. Ordinary future renewals without a cap retain their tenure under 0905. A new enrollment has its own tenure. No renewal or reactivation is replayed.
- Use a consistent backup from outside recovery. A backup taken while fenced can resume only with the same final receipt. If the history has grown, its old pending marker blocks the lift. A backup predating suspension, reinstatement and later removal cannot prove the intervening reinstatement. Recovery refuses that sequence on a surviving row. A missing row is never recreated. A completed removal followed by re-enrollment survives when the backup already contains the removal ID and the fresh tenure.
- This path refuses unrelated fences and unknown applied IDs, including other Drive ledger types. Do not mix it with blob, sharing, group or ceiling histories. It does not restore offers, links or grants. The existing EU/US gateway path is unchanged. KSA membership reductions through the legacy identity fence fail closed, including an ambiguous same-second expiry. The offline ledger never constructs a blob region, calls R2 or rotates blob grant epochs.

The private regional membership observation above only checks an already recovered workspace. It cannot authorize a later operation. Before activation, address mixed histories, independent inventory retention, recovery drills, enrollment provenance and transactional admission against both identity and Drive evidence. Keep all interactive use disabled.

#### File history for a single organization (inactive)

The Unix library `auth::ledger_files::SingleTenantBindingLedger` combines the existing `identity-revocations` files with a separate `regional-binding-removals` directory under one absolute, physical root. Local histories retain the v1 manifest. The optional inventory writer requires a new v2 history and uses the same removal encoding. New membership files use a distinct manifest-bound checksum format in that same mandatory scan. Older readers reject them. Only the combination provides regional replay. The binary still uses `FileIdentityLedger` and refuses regional removals. There is no enrollment or live removal path.

Migration `0908_identity_restore_scope` lets only the identity restore role ask whether the snapshot fits the composite. The check returns one Boolean. Startup replay and fenced recovery check in the replay transaction, even with empty histories. The snapshot must contain exactly the configured organization in the configured region and environment, using `default_hamza_sso`. All stored issuers and web client IDs must match the registered client, including disabled settings and old sessions. A different provider, a KSA-local-only binding, a device, a native transaction or a DPoP reservation blocks replay. On mismatch the checkpoint, applied entries and fence stay unchanged.

A matching snapshot cannot prove external history is complete or durable. It cannot rule out deleted tenants or tenants added after the backup. The composite covers binding changes, regional enrollment removals and organization revocations recorded through the offline writer. Independently verify tenant history and membership changes through the last write before serving. A pooled primary needs complete replay for **every** tenant. Keep recovery offline on any uncertainty.

- **Provision once before any enrollment.** Mount both directories on immutable, access-controlled storage in the same region, outside PostgreSQL backups and rollback. `provision` requires both directories to be empty and writes a versioned manifest for this scope. Use `open` only for an already provisioned composite. Never empty a directory to pass provisioning or overwrite a legacy history. Keep the unique history UUID independently and supply it to `open`. Never provision to repair a missing mount. Preserve historical client registrations across any future rotation.
- **Protect the files.** Require complete, consistent listings, exclusive file creation, working directory locks and durable file and directory sync. Protect ancestors and mounts from replacement. The storage service must enforce retention and prevent modification or deletion. Checksums detect accidental corruption of regional records. Keep identifiers, contents and paths out of logs. Treat a failed write as ambiguous and stop for investigation.
- **Serialize recovery.** Stop all writers for startup replay and the entire fenced restore through commit. The directory lock covers individual composite operations only. Legacy writers do not share it, and live tenant lookups can cache moves. The composite rereads both directories in full, checks the supplied replay snapshot and leaves the time checkpoint unchanged. Plan for full scans and memory proportional to history.
- **Retry a confirmed lock conflict before append.** Autovacuum or `ANALYZE` can hold a [conflicting table lock](https://www.postgresql.org/docs/18/explicit-locking.html#LOCKING-TABLES) even with application writers stopped. The scope check requests `SHARE` and `SHARE ROW EXCLUSIVE` with [`NOWAIT`](https://www.postgresql.org/docs/18/sql-lock.html). If PostgreSQL confirms this conflict during startup or restore, keep the deployment offline and retry the whole operation after maintenance releases the lock. Replay appends no receipts and the failed transaction rolls back. A generic unavailable error alone does not establish a lock conflict. If a writer may have appended, verify the inventory and run startup recovery before retrying the write.
- **Verify both histories independently before serving.** A manifest alone cannot detect a stale snapshot, an empty replacement tenant mount or missing receipts after restart. Compare both stores against an independently retained, current inventory of IDs and digests through the last write. Keep the fence closed on any gap or uncertainty. Drill recovery from the oldest supported backup, including late writes, missing mounts, corruption, re-enrollment and repeated replay, before activation and after storage changes.

### Image verification

CI starts the image against a database with a managed provider's limits in [`tests/image/run.sh`](tests/image/run.sh). [`tests/image/editor.sh`](tests/image/editor.sh) then opens the hosted editor in a browser, where two people edit a document and a guest reads it. CI runs this separately for EU and US QA hosts with fresh databases, regional packages and synthetic sessions. [`tests/image/login.sh`](tests/image/login.sh) makes its sessions by signing in: through a synthetic QA issuer in a container, with a certificate authority that only the test trusts. People then edit together and sign out, and another region, an unknown person or a removed member gets no session. To run it locally, pass the image, the staged directory and its region (`eu` or `us`). To try it on Neon, see [`docs/runbooks/neon-trial-branch.md`](../../docs/runbooks/neon-trial-branch.md).

The image is built from locked versions, [`image/Cargo.lock`](image/Cargo.lock), with only the crates the server needs. The rest of the repository has no lock file on purpose. After a dependency change in one of those crates, or a new workspace version, renew it as [`image/workspace.sh`](image/workspace.sh) says; until then the CI job `server-image` fails. The locked versions do not move by themselves, so renew them for security fixes too: that job also checks them for known problems and licences.

### Neon's rules

From Neon's documentation as read on 24 December 2026. "Tested" means tested in CI against a stand-in, never against Neon.

| Neon's rule | What it means here | State |
|---|---|---|
| The owner is [not a superuser](https://neon.com/docs/reference/compatibility#roles-and-permissions). Its [`neon_superuser` role](https://neon.com/docs/manage/roles#the-neonsuperuser-role) has `CREATEDB`, `CREATEROLE`, `BYPASSRLS` | The migrations need `CREATEROLE`, `BYPASSRLS` and ownership of the database. PostgreSQL does not inherit the first two through a membership, so the owner login must hold them itself. Neon says this of `CREATEROLE` ([switch to a role](https://neon.com/docs/manage/roles#switch-to-a-role-you-created)), but not clearly of `BYPASSRLS`. | Tested, also that `migrate` changes nothing for an owner without `CREATEROLE`, without `BYPASSRLS` or without the database. `BYPASSRLS` on Neon's own login is unproven. |
| Roles made with SQL [get no extra rights](https://neon.com/docs/manage/roles#manage-roles-with-sql); a role made in the Console, the API or (by default) the CLI becomes an administrator | The restricted logins must be made with SQL, which `migrate` does. The server refuses any other login. | Tested |
| Passwords must be [plain text with 60 bits of entropy](https://neon.com/docs/manage/roles#manage-roles-with-sql), checked at commit | `migrate` sends the password over TLS and reports a refusal by its code only | Unproven on Neon |
| The pooler runs in [transaction mode](https://neon.com/docs/connect/connection-pooling#connection-pooling-in-transaction-mode): no session settings, session advisory locks, `LISTEN` or SQL `PREPARE`; protocol-level prepared statements work | See the pooling rules below. `migrate` takes a session lock, on the direct address only. Nothing uses `LISTEN`. | Tested for the program's own queries. The library's stores have not run through a pooler. |
| Migrations need a [direct connection](https://neon.com/docs/connect/connection-pooling#when-to-use-pooled-vs-direct-connections) | `migrate` refuses a `-pooler` host, `serve` refuses a Neon host without it | Tested |
| [Only TLS](https://neon.com/docs/connect/connect-securely), with ECDSA P-384 certificates from a public authority | Always checked against the machine's trusted roots, like `verify-full` | Tested with a P-384 certificate of our own: an unknown authority and a wrong host name are both refused. `PgDriveStore::connect` in the library still connects without TLS and cannot reach Neon. |
| Compute [sleeps after 5 minutes](https://neon.com/docs/introduction/scale-to-zero) and wakes in [a few hundred milliseconds](https://neon.com/docs/connect/connection-latency) | The server starts without the database, and one readiness check may take 20 seconds | Tested with a stopped database, not with a sleeping one |
| Default locale [`C.UTF-8`](https://neon.com/docs/reference/compatibility#collation-support) | Arabic search needs it to split Arabic words | Unproven on Neon |
| A restored branch | Sign-in must close by itself after a restore. That relies on a changed system identifier or timeline, which Neon does not document. | **Unproven.** Close it [by hand](../../docs/runbooks/r2-blob-gateway-dr-restore.md) after every restore. Step 9 of the runbook tests one of three kinds of copy. |

## PostgreSQL Version & Role Model

Supported PostgreSQL versions: **PostgreSQL 18 (target: 18.7 managed)** and **PostgreSQL 16**.

- **Database encoding & locale:** UTF-8 with a Unicode-aware `ctype` / collation (e.g. PostgreSQL 18 `--locale-provider=builtin --builtin-locale=C.UTF-8` or `en_US.UTF-8`) so `pg_trgm` generates Arabic trigrams cleanly.
- **Migration owner login (never used by the server at runtime):** `LOGIN CREATEDB CREATEROLE BYPASSRLS NOSUPERUSER`, owning the regional database. Migrations require no `SUPERUSER` privilege: `pg_trgm` is a trusted extension installed into `public`, `REVOKE TEMP ON DATABASE` and `REVOKE CREATE ON SCHEMA public` operate on objects the owner owns, and `SECURITY DEFINER` function ownership transfers temporarily grant/revoke `SET` and `CREATE ON SCHEMA public` inside the migration transaction.
- **Runtime logins (used by server processes):** Each service uses its own dedicated `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION` login that owns nothing, holds zero direct table/function grants, and is a member of **exactly one** `NOLOGIN` service role granted `WITH INHERIT FALSE, SET TRUE` (no `ADMIN`).
- Every runtime adapter verifies role posture at startup (`maktab_server::db::RUNTIME_ROLE_POSTURE_SQL` / `maktab_server::drive::pg::verify_runtime_login_role`) and refuses to start if connected as the database owner or any privileged/inheriting login.
- Every runtime transaction begins with `SET LOCAL ROLE <service_role>`, `SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)`, and parameterized `pg_catalog.set_config('maktab.*', $n, true)`.

For step-by-step migration, runtime-login provisioning, verification, and rollback procedures, see [`docs/runbooks/postgres-18-setup-and-migrations.md`](../../docs/runbooks/postgres-18-setup-and-migrations.md).

## Connection Pooling: Pooled (PgBouncer Transaction Mode) vs Direct

Managed PostgreSQL deployments typically expose two endpoints:
- **Pooled address** — PgBouncer in **transaction pooling mode** (`pool_mode = transaction`).
- **Direct address** — direct PostgreSQL connection bypassing PgBouncer.

### Why runtime request transactions are safe on the pooled address

Every runtime PostgreSQL adapter in `crates/maktab-server/src/` obeys transaction-pooling invariants:
1. **Role & `search_path` are transaction-local:** `SET LOCAL ROLE <service_role>` and `pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)` expire automatically on `COMMIT` or `ROLLBACK`.
2. **Scope GUCs are transaction-local and parameterized:** `maktab.tenant_id`, `maktab.workspace_id`, `maktab.region`, `maktab.actor_id`, and `maktab.lookup_hex` are bound exclusively via `pg_catalog.set_config(..., $n, true)` inside transactions; no session-level `SET` is issued.
3. **Locks are transaction-scoped:** All production advisory locks use `pg_catalog.pg_advisory_xact_lock(...)` (in `quarantine_tenant_lock` and `PgDriveStore::append_audit_tx`), which release automatically on transaction end.
4. **No SQL-level `PREPARE` and no temp tables:** `0601_drive.sql` revokes `TEMP ON DATABASE` from `PUBLIC`. The PostgreSQL driver does send *named protocol-level* prepared statements for every parameterized query, so the pooler must track them (`max_prepared_statements` above 0; PgBouncer 1.21 or later). [Neon sets 1000](https://neon.com/docs/connect/connection-pooling).
5. **Nothing is reset between transactions:** in transaction mode the pooler does [not reset a connection](https://neon.com/docs/connect/connection-pooling) when it goes back to the pool. Only transaction-local state (`SET LOCAL`, `set_config(..., true)`) is safe there. `maktab_server::db::RESET_ON_RETURN_SQL` (`DISCARD ALL`) is for client-side pools on the **direct** endpoint.

### Endpoint Assignment Table

| Component / Workload | Service Role / Login | Endpoint | Reason |
|---|---|---|---|
| Web/API BFF identity & native auth (`auth::pg_restore::PgIdentityRevocations`, `0401`/`0402`) | `maktab_app` login | **Pooled** (PgBouncer tx) | Transaction-local `SET LOCAL ROLE`, `set_config(..., true)`, unnamed queries |
| Drive API, sharing, search, templates, quota, rate buckets (`drive::pg`, `storage::pg`, `upload::pg`, `middleware::pg`) | `maktab_drive_app` login | **Pooled** (PgBouncer tx) | Transaction-local `SET LOCAL ROLE`, `set_config(..., true)`, `pg_advisory_xact_lock` only |
| Share link / invite / session pre-auth locator (`drive::pg::PgShareLocator`) | `maktab_drive_locator` login | **Pooled** (PgBouncer tx) | Single-statement/short tx binding only `maktab.lookup_hex` (`is_local = true`) |
| Drive admin / identity projection / key rotation (`drive::pg`, `storage::pg`) | `maktab_drive_admin` login | **Pooled** (PgBouncer tx) | Short scoped transactions, transaction-local role/GUCs |
| Drive purge / GC sweeper (`drive::pg`, `drive::gateway::pg_store`) | `maktab_drive_purge` login | **Pooled** (PgBouncer tx) | Short scoped transactions (`FOR UPDATE SKIP LOCKED`), no session state |
| Upload quarantine scanner & tile render worker (`upload::pg`) | `maktab_scanner` login | **Pooled** (PgBouncer tx) | Short scoped transactions, `pg_advisory_xact_lock` only |
| Document worker & search indexer (`drive::pg`) | `maktab_worker` / `maktab_indexer` logins | **Pooled** (PgBouncer tx) | Short scoped transactions, transaction-local role/GUCs |
| Audit chain reader & checkpoint signer (`audit::pg::PgAuditStore`) | `maktab_auditor` / `maktab_audit_signer` logins | **Pooled** (PgBouncer tx) | Short scoped transactions, transaction-local role/GUCs |
| Collaboration genesis store (`collab::pg::PostgresGenesisStore`) | `maktab_collab` login | **Pooled** (PgBouncer tx) | Short scoped transactions, transaction-local role/GUCs |
| Identity restore reconcile (`auth::pg_restore::PgIdentityRestore`) | `maktab_identity_restore` login | **Direct** (recommended; pooled-safe) | Single reconcile transaction; direct avoids pooler timeouts during large sign-out sweeps |
| Startup posture verification (`RUNTIME_ROLE_POSTURE_SQL`, `verify_runtime_login_role`) | Runtime logins | **Pooled** or **Direct** | Read-only single `SELECT` on `session_user`/`current_user`; `PgDriveTx::begin` also re-verifies inside each tx |
| **Schema migrations** (`scripts/db/migrate.sh`, `apply_all_migrations`) | Owner login (`maktab_owner`) | **Direct ONLY** | DDL transactions, `CREATE EXTENSION`, `ALTER TABLE ... VALIDATE CONSTRAINT` outside tx (`0604`), `CREATE/ALTER ROLE`, long locks |
| **Role & login provisioning / password rotation** | Owner login (`maktab_owner`) | **Direct ONLY** | Cluster-level `CREATE/ALTER ROLE` and `GRANT` statements |
| **`LISTEN` / `NOTIFY`** (any future pub/sub or outbox wakeup listener) | Dedicated runtime login | **Direct ONLY** | Session-bound notification state is broken by transaction multiplexing |
| **Session-level advisory locks** (`pg_advisory_lock` / `pg_try_advisory_lock`) | N/A (not used in `src/`) | **Direct ONLY** | Session-bound locks leak or fail to unlock across pooled backends; always use `pg_advisory_xact_lock` on pooled connections |
| **Session-level settings** (`SET`, `set_config(..., false)`, `DISCARD ALL`, `PREPARE`, `WITH HOLD` cursors) | Operator / maintenance | **Direct ONLY** | Session state does not survive or leaks across PgBouncer transaction boundaries |
| **Backup, restore, and DR maintenance** (`pg_dump`, `pg_restore`, manual fence/recovery) | Owner / `maktab_identity_restore` / `maktab_drive_admin` | **Direct ONLY** | Long-running snapshots and maintenance commands must bypass transaction poolers |

## Owner-Owned `SECURITY DEFINER` Functions

Because the managed PostgreSQL 18 owner has `BYPASSRLS`, any `SECURITY DEFINER` function it owns bypasses table RLS. Across all migrations, **64 of 66** `SECURITY DEFINER` functions are owned by dedicated `NOLOGIN NOSUPERUSER NOBYPASSRLS` definer roles (`maktab_preauth`, `maktab_drive_gc`, `maktab_storage_definer`, `maktab_epoch_fence_definer`, `maktab_intake_definer`, `maktab_audit_definer`). Only two read-only search helpers remain owned by the migration owner so PostgreSQL can use the `search_ar`, `search_en`, and `search_trgm` GIN indexes for non-`LEAKPROOF` `@@` and `<<%` operators:

- `public.search_chunks_match(uuid[], text, text, integer, boolean, text, text)`
- `public.search_chunks_suggest(uuid[], text, integer)`

Both pin `search_path = pg_catalog, public, pg_temp`, validate `(maktab.tenant_id, maktab.workspace_id, maktab.region)` against `workspaces.home_region`, filter strictly by `(tenant_id, workspace_id, item_id = ANY (p_items))`, and grant `EXECUTE` exclusively to `maktab_drive_app`.

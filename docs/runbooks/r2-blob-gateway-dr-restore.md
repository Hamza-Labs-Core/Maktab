# EU/US R2 Blob Gateway — Database Restore & WORM Revocation Ledger Runbook

> Applies strictly to the **EU** (`eu.maktab.hamzalabs.dev` / `blobs.eu.maktab.hamzalabs.dev`) and **US** (`us.maktab.hamzalabs.dev` / `blobs.us.maktab.hamzalabs.dev`) planes.
> **KSA (`me-ksa`) and UAE (`ae`) never use Cloudflare R2 or Worker blob gateways** and are outside this runbook.

## Why the Revocation Ledger Lives Outside PostgreSQL

Restoring a regional PostgreSQL database to an earlier point-in-time snapshot rolls back all tables inside that database. If revocation records lived only in PostgreSQL, a restore would resurrect revoked shares and previously valid 30-second grants.

To prevent revocation rollback:

1. Every revocation call (`DriveStore::revoke_subject`) appends an immutable `RevocationLedgerEntry` (`tenant_id`, `workspace_id`, `doc_id`, `subject_id`, `min_generation`, `revoked_at`) to a **separate, in-region, append-only object-locked (WORM) store** (`RevocationLedgerSink` / `ObjectLockedLedgerSink`) BEFORE the revoke API returns success.
2. The WORM store is never restored or truncated during a PostgreSQL DR recovery and stays strictly inside the same regional boundary (`eu` or `us`).
3. With the Drive ACL wired (`PgDriveStoreBuilder::with_acl_authority`), account access is never revoked on the blob side. The sharing side appends the entry instead, in the transaction of the change, before it commits (`AclAuthority::with_revocation_ledger`). Each entry names the change itself (`RevocationLedgerEntry::acl`), so the reconcile can make it again:
   - `user:<actor>` on an item: a direct grant removed, or lowered (Editor to Viewer, or read to signer only). The entry keeps the role and signer flag that were left.
   - `group:<group>` on an item: a group's grant removed or lowered. On the nil document: the group removed.
   - `workspace:<workspace>` on an item: a workspace-wide grant removed or lowered, or the item made restricted.
   - `user:<actor>` on an item: ownership transferred away from that account (to the new owner).
   - `user:<actor>` on the nil document: the account removed from a group, or turned from member into guest.
   - `member:<actor>` on the nil document: the account removed from the workspace, deactivated, or given an earlier end date. The entry keeps that date.
   - `workspace:<workspace>` on the nil document: a permission taken out of the organization ceiling. The entry keeps the new ceiling.
   - `workspace:<workspace>` on an item: the item moved (the entry keeps its new folder), moved to the Trash, or deleted permanently. A permanent deletion writes one entry that lists every item it deleted (`RevocationLedgerEntry::items`). If the deletion's commit fails after the append, the entry names items the database still has: the reconcile puts them back in the Trash to be purged again, restricted.
   - `share:<link>` on the linked item: the link revoked, its secret rotated, or narrowed (passcode set, narrower audience, lower role, earlier expiry, one-time code or tiles-only turned on). A change that only widens a link writes nothing.
   - `invite:<invitation>` on the item: a pending invitation cancelled.
   - `counter:<link>` on the linked item: a browser locked out of a link's passcode, or the link's daily ceiling of wrong passcodes reached. The entry keeps the counts, and the reconcile raises the restored counts back to them. Wrong attempts below the lockout threshold are not recorded, so after a restore a guesser can get back the attempts they made after the backup, up to that threshold but never past a lockout.
   - `offer:<actor>` on the item: a pending ownership transfer to that account withdrawn, or replaced by an offer to someone else.

   `min_generation` is the workspace ACL epoch the change raised (for `invite:` and `offer:`, which change nobody's access, the current one). A failed append fails the change.

4. **The database records which entries it holds.** Every entry has an id (`entry_id`). The change's own transaction inserts that id into `drive_ledger_applied` (migration `0607_restore_reconcile_fence`) before the append, so a database restored from a backup holds the ids of exactly the ledgered changes the backup has. The reconcile decides each entry from that record, never by comparing epochs.

   The append stays inside the workspace lock. Its generation is the epoch the change took under that lock, and the reconcile raises the restored epoch to it. Appending after the commit would leave a window in which the change is committed but has no entry: a restore in that window would bring the access back.

   **Phantom entries fail closed.** If the append succeeds and the transaction then fails to commit, the ledger names a change the database never made, and its id is not recorded. The next startup fences the workspace (below) and the reconcile makes the change: the account loses that access, and an owner grants it again. That is the safe direction, and it is rare (a commit failure right after a successful append).

5. **The restore fence.** A workspace whose database lacks ledgered changes is fenced (`workspaces.reconcile_pending`) until the reconcile has applied them:
   - The restore path sets it for every workspace the ledger names (`PgDriveStore::mark_reconcile_pending`).
   - Startup derives it on its own: building the store (`PgDriveStoreBuilder::with_acl_authority`) reads the region's ledger and fences every workspace with an entry whose id the database has not recorded (`PgDriveStore::fence_unreconciled_workspaces`, logged as `drive.restore_fence_set`). A ledger that cannot be read fails startup.
   - While a workspace is fenced, every ACL, sharing, link and membership change in it is refused with a retryable `unavailable` (HTTP 503, with a 30-second retry hint). The database enforces this: no statement may move the workspace ACL epoch while the mark is set, and every such change moves it. Reads are refused as well, through the Drive API (`unavailable`) and the blob gateway (`authority_unavailable`), and a share link opens no session, because the restored ACL may still grant what the ledger took away.
   - The reconcile fences a workspace with changes left to apply itself if nothing did before, and lifts the fence in the transaction that commits its corrections. No runtime role can write the mark: only `drive_reconcile_lift` clears it, together with the epoch move, and only when every ledger entry of the workspace is recorded as applied.

## Mandatory Restore Sequence (Before Re-Opening Traffic)

1. **Keep the regional blob Worker closed (`ROLLOUT_MODE = "deny_first"`).**
   Do not re-open blob traffic until reconciliation and epoch rotation complete.
2. **Restore PostgreSQL** from the in-region snapshot/WAL archive. **Always fence the identity store by hand, before any server connects to it**, whatever kind of restore it was:

   ```sql
   BEGIN;
   SET LOCAL ROLE maktab_identity_restore;
   SELECT auth_restore_fence();
   SELECT auth_restore_pending();  -- must be true
   COMMIT;
   ```

   Use the `NOINHERIT` identity restore login (`maktab_login_identity_restore`). Do not go on until the last query says `true`.

   > **Not proven on Neon.** The database can also fence itself (see [How a restore is noticed](#how-a-restore-is-noticed)), but only if the restore changed the system identifier or the timeline. Neon does not document either for a branch, an instant restore in place or a snapshot restore. If both stay the same, nothing is fenced and sessions that were signed out after the backup work again. So this step is never optional.
3. **Reconcile from the external in-region WORM revocation ledger:**
   - Read all `RevocationLedgerEntry` records for the region from the object-locked ledger bucket/store.
   - Replay every entry into PostgreSQL via `DriveStore::reconcile_revocation_ledger_and_rotate_epoch`:
     - Marks `(tenant_id, workspace_id, doc_id, subject_id)` revoked with `generation = GREATEST(generation, entry.min_generation)` (and inserts a tombstoned `drive_access_grants` row if the snapshot predates the grant).
     - Monotonically increments `drive_grant_epochs.epoch` (enforced by the `drive_enforce_monotonic_epoch` SQL trigger).
   - Before the reconcile, every workspace the ledger names is fenced (see above): the restore path marks them, and startup derives the mark for any it missed. Nothing needs to be closed by hand beyond the blob Worker's `deny_first`.
   - Corrects the restored ACL itself, per workspace, for every entry whose id the restored database has not recorded in `drive_ledger_applied`, and records it:
     - grants: deletes the entry, or lowers it to the role and signer flag the ledger kept;
     - restricted items: restricts the item again;
     - ownership: gives the item back to the new owner, if the restored owner is still the former one;
     - moves: puts the item back in the folder it was moved to. If the restored database does not have that folder, or has it in the Trash, the item goes to the workspace root, restricted to its owner and the people it is shared with directly, and is logged as `drive.restore_move_restricted`. Its owner can move it and share it again;
     - the Trash: puts the item back in the Trash, and its 30 days start again. **An item that was trashed and taken out again after the backup ends up in the Trash too: tell the owners of the reconciled workspaces to look there.**
     - permanent deletion: the restored database has the item again. It goes to the Trash to be purged again, restricted, with its grants removed and its links revoked, so it opens to nobody but its owner, also if the owner takes it out;
     - identity and the organization ceiling: removes the member or the group or the group membership, deactivates the member, brings their end date forward again, turns them into a guest, or narrows the ceiling. These run first, through an admin connection (`PgDriveStoreBuilder::with_admin_connection`, the `maktab_drive_admin` login), while the workspace is still fenced. Without it the reconcile cannot correct identity changes. It is needed only while one is left to apply.
     - links: revokes the link again (a revoked, rotated or narrowed link is revoked; its owner makes a new one);
     - pending invitations and ownership transfers: cancels **all** of them in every workspace it lifts the fence of, not only the ledgered ones. A restored invitation may have been used, and the access it gave removed, after the backup; it would give that access back. The numbers are logged as `drive.restore_offers_cancelled`. **Tell the owners of those workspaces to send their open invitations and transfers again.**
     - link visits: ends every open one-time code and every link visitor session in the same workspaces. A restored code may have been used after the backup, and would work again with its attempts counted from zero. The numbers are logged as `drive.restore_link_visits_ended`; visitors ask for a new code.
   - Then, in one transaction, lifts the fence, gives the workspace a new `restore_generation`, raises `workspaces.acl_epoch` past every decision made on the restored state and to at least the highest `min_generation` of that workspace's entries, revokes the access rows of the entries applied now at that epoch, and writes one `drive.epoch_reconcile` audit record per change. A retry after a stop partway also writes the records the stopped attempt still owed; after that it finds nothing to change and writes nothing.
   - Cached permission decisions are keyed by the ACL epoch and the `restore_generation`. A server that kept running through the restore cannot reuse a decision cached before it, even when the restored epoch comes back to the same number.
   - From then on the corrected ACL decides, as before the restore: a later ACL change in the workspace does not bring a revoked account back. Only granting the same access again does.
   - A workspace the restored database does not have is logged as `drive.blob_reconcile_missing_workspace` and skipped.
   - **Last resort, manual repair.** Only if a workspace was somehow served unfenced between the restore and the reconcile (for example, a store started against the restored database without the ledger attached): the reconcile still decides every entry from `drive_ledger_applied`, so the ledgered revocations are made either way. Check afterwards that each revoked account in that workspace is refused, and make any revocation that is not again through the permissions service.
4. **Reconcile the identity tables from the identity ledger** before anyone signs in. See [Sign-outs, devices and memberships](#sign-outs-devices-and-memberships) below. Until it has run, the restored region refuses every sign-in, session, refresh and socket ticket. A `maktab-server` with `MAKTAB_SHARING=on` runs it itself when it starts, so start it only after step 3.
5. **Update the regional Worker's `MIN_GRANT_EPOCH` binding** to the new epoch returned by step 3.
   - Note: `MIN_GRANT_EPOCH` is validated strictly as a positive base-10 integer; any malformed value fails closed with HTTP `503`.
6. **Rotate signing keys if compromise is suspected** (`GRANT_VERIFY_KEYS_JSON` + regional signer key), keeping `ROLLOUT_MODE = "deny_first"` until verification succeeds.
7. **Verify via canary workspace (`ROLLOUT_MODE = "canary"`):**
   - Confirm no workspace is still fenced (`SELECT count(*) FROM workspaces WHERE reconcile_pending` is `0`; a fenced workspace answers `503` everywhere).
   - Confirm revoked subjects receive `403` with zero R2 calls, including accounts whose grant, group or membership was removed after the snapshot.
   - Confirm pre-restore grants with the old epoch receive `403` with zero R2 calls.
   - Confirm non-revoked owners can read and write normally.
   - Confirm no identity store is still fenced (`SELECT auth_restore_pending()` is `false`) and that a session signed out after the snapshot is refused.
8. **Restore normal traffic (`ROLLOUT_MODE = "enabled"`).**

## Sign-outs, devices and memberships

A restore also takes the identity tables back (`web_sessions`, `devices`, `grant_families`, `refreshes`, `org_members`, `org_identity_bindings`). Without a record outside the database, a session that was stolen and signed out after the backup would work again. So every change that ends or narrows one of these appends an entry to the region's object-locked identity ledger (`IdentityLedgerSink`, the same kind of bucket as the Drive ledger, kept apart from it) and records the entry's id in the same transaction (migration `0609_identity_restore`). Device, membership and binding changes use `auth_ledger_applied`. Sign-outs use `auth_signout_applied`, with their kind (migration `0913_signout_receipts`):

- a browser sign-out, a rotated session, and a session ended because its membership or binding is no longer current (`session`);
- a back-channel sign-out from the identity provider, which is also how a password change or an account closed there reaches the region (`sessions_for_sid`, `families_for_sid`);
- a native sign-out, a reused refresh secret (`family`), and a device removed (`device`);
- a member suspended or removed, or their account deleted (`member`), and an organization binding moved to a newer version or turned off (`binding`).

The app role cannot make any of these changes by writing the tables: it may only extend a session's idle deadline. Each change goes through a function that takes the entry id, and a missing id refuses it.

Sign-outs go ahead even when the ledger cannot be written, logged as `auth.ledger_unavailable` with `outcome = signed_out`: refusing one would leave a stolen session working now, and the restore signs every restored session out anyway. The sign-out still carries an entry id, one the ledger never took, so the database accepts it. That id is kept apart from the ids of lasting changes, where an id without a ledger entry means lost history. Removing a device, ending a membership or changing a binding outlasts that sign-out, so these are refused (`outcome = refused`) until the ledger takes the entry.

A backup from before migration 0913 has the ids of its sign-outs in `auth_ledger_applied`. Keep it fenced, apply the migrations, then reconcile with a build that knows 0913. Sign-outs the ledger names are made again once. Never move or delete the older rows.

Restore `regional_auth_bindings` together with its enrollment IDs, `auth_ledger_applied`, `auth_signout_applied` and the checkpoint. Migration 0907 fences inserts while recovery is pending. A missing enrollment ID is safe to replay, even if the same pair enrolled again with a fresh ID. When the ID exists, the issuer, client, Auth user ID, actor and OIDC subject must all match. Any conflict aborts the transaction, including earlier changes and applied markers. The checkpoint stays put and a fenced store stays closed. Keep it offline, verify the snapshot and regional ledger belong together, then retry from a consistent copy. Never edit the ledger, clear rows or advance the checkpoint to bypass a conflict.

Keep enrollment and live removal disabled until the [regional ledger and enrollment requirements](../../crates/maktab-server/README.md#regional-sign-in-bindings-inactive) are met. The single-organization file ledger cannot recover a populated regional binding table. A future regional ledger must also preserve the full organization `Binding` history for every supported restore point. Once enrollments exist, use only builds that verify completeness and reject inconsistent enrollments, including during rollback.

### How a restore is noticed

The database fences itself. Migration `0610_identity_restore_fence` records the cluster's system identifier and its timeline in `auth_restore_state`, and `auth_restore_pending()` is true when either no longer matches. So a restore into another cluster, or a point-in-time recovery onto a new timeline, is fenced before any server runs. This is a second safeguard, not a reason to skip the manual step. **It is not proven on Neon**, whose restores may change neither value ([step 9 of the trial](neon-trial-branch.md#9-does-a-new-child-branch-notice-that-it-is-a-copy) tests one kind of copy). A failover or promotion of a replica also changes the timeline and fences the store: everyone signs in again, which is right, because a replica can lose the last commits.

A restore back into the same cluster on the same timeline (a filesystem snapshot put back in place) looks the same as before, and so may a restore on Neon. Only the manual fence closes it, so set it after every restore, before any server connects: `BEGIN; SET LOCAL ROLE maktab_identity_restore; SELECT auth_restore_fence(); COMMIT;` using the `NOINHERIT` identity restore login (`IdentityRestore::mark_restored`).

The restore work runs as its own role, `maktab_identity_restore`, through a login of its own (`PgIdentityRestore::open`). The app role cannot fence, lift or read the applied ids: only the reconcile lifts the fence, and only after it has made every ledgered entry.

### At startup

`PgIdentityRestore::open` (and an in-memory store given a ledger) checks the fence first. If the store is fenced it logs `auth.restore_fence_set` and serves nothing until the reconcile. If not, it reads the ledger and makes only the entries the database has not applied, such as a change whose commit failed after its entry was written, and logs `auth.ledger_entries_applied`. It does not sign anyone else out for that: an entry names what it ends.

The live server (`maktab-server serve` with `MAKTAB_SHARING=on`) opens the store this way when it starts, with the login of `MAKTAB_IDENTITY_RESTORE_DATABASE_URL` and the ledger in `$MAKTAB_CHECKPOINT_DIR/identity-revocations`, and a fenced store is reconciled right away. It logs `live.organization.reconciled`. If that fails it answers 503 and tries again with the next request.

The store keeps a checkpoint (`auth_restore_state.ledger_checkpoint`), an hour behind the newest entry it has read, and reads the ledger from there on. A restore takes the checkpoint back with the database, so the reconcile reads everything written since the backup.

### After a restore

1. Fence the store by hand before any server connects, and check that `auth_restore_pending()` is `true` (step 2 of the [restore sequence](#mandatory-restore-sequence-before-re-opening-traffic)). While it is fenced, nothing can sign in, and no session, refresh secret, sign-in transaction or socket ticket is honored.
2. Run the reconcile (`PgIdentityRestore::reconcile`, or `reconcile_region` over every store of the region). In one transaction it makes every entry the database lacks again, then signs out every session and native sign-in issued no later than the restore point or the newest ledger entry, whichever is later, ends every open sign-in transaction and socket ticket, records the cluster's system identifier, timeline and the new checkpoint, and lifts the fence. It is logged as `auth.restore_reconcile` with the counts. A failure rolls it all back and leaves the store fenced: run it again. For the live server this step is a start: it runs the reconcile once, before it lets anybody in. One that was already running stays closed until it is restarted.
3. **Everyone signs in again.** Devices stay enrolled, and memberships and bindings keep what the ledger says. This is the safe default for what no entry records, such as a refresh secret spent or a session rotated after the backup.

### The organization's own sign-in

`organization_logins` goes back to the backup as well, so a provider that was replaced or switched off since then looks like the current one again. Each row names the version of the binding it was saved with. The live server compares it with the newest version in `$MAKTAB_CHECKPOINT_DIR/identity-revocations` and, when the ledger is ahead, refuses the restored provider and the shared sign-in alike. Operators of the deployment still get in.

1. Keep the `identity-revocations` volume out of the restore, and check that it is mounted before the server starts. Without it the server reconciles nothing and nobody can sign in.
2. After the reconcile, an operator signs in, compares issuer, client ID, mail domains and the switch with what they should be, and saves the form. That is needed also when nothing in it has to change.
3. Compare client ID and mail domains even when the server accepts the restored settings. The ledger records only a change of the provider or of the switch.

## Admin Recovery: Clearing `drive_published_objects.pending_delete_at`

If a referenced published object row was marked `pending_delete_at` and requires recovery via `drive_admin_clear_pending_delete(p_storage_key, p_r2_head_verified)` (executable strictly by `maktab_drive_admin`):

1. **Pause or confirm no regional Worker `scheduled()` GC cron is currently deleting `p_storage_key` and wait for any live deletion ticket to expire (`>= 307 seconds` = `GC_TICKET_TTL_SECS (300) + MAX_GRANT_CLOCK_SKEW_SECS (5) + confirm deadline (2)`).**
   - PostgreSQL enforces this floor directly: `drive_admin_clear_pending_delete` refuses to clear any row whose `pending_delete_at > now() - interval '307 seconds'`.
2. **Issue a `HEAD` request directly against the regional private R2 bucket (`maktab-eu-private` or `maktab-us-private`) for `p_storage_key` and confirm the object still exists.**
   - Clearing a mark while or after R2 deleted the object leaves a live DB row pointing to a missing object (every subsequent GET will `503`).
3. **Only after `>= 307 seconds` have elapsed AND the R2 `HEAD` confirms the object is present**, connect with the `NOINHERIT` admin login, run `SET LOCAL ROLE maktab_drive_admin`, pin `search_path = pg_catalog, public, pg_temp`, bind `maktab.tenant_id` / `maktab.workspace_id` / `maktab.region`, and invoke:
   ```sql
   SELECT drive_admin_clear_pending_delete('<storage_key>', true);
   ```
   The function refuses to clear any unreferenced row, any row marked within the last 307 seconds, or any call where `p_r2_head_verified` is not `true`.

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
   - `workspace:<workspace>` on an item: the item moved (the entry keeps its new folder), moved to the Trash, or deleted permanently. A deleted folder writes one entry per item in it.
   - `share:<link>` on the linked item: the link revoked, its secret rotated, or narrowed (passcode set, narrower audience, lower role, earlier expiry, one-time code or tiles-only turned on). A change that only widens a link writes nothing.
   - `invite:<invitation>` on the item: a pending invitation cancelled.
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
2. **Restore PostgreSQL** from the in-region snapshot/WAL archive.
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
   - Then, in one transaction, lifts the fence, raises `workspaces.acl_epoch` past every decision made on the restored state and to at least the highest `min_generation` of that workspace's entries, revokes the access rows of the entries applied now at that epoch, and writes one `drive.epoch_reconcile` audit record per change. A retry after a stop partway also writes the records the stopped attempt still owed; after that it finds nothing to change and writes nothing.
   - From then on the corrected ACL decides, as before the restore: a later ACL change in the workspace does not bring a revoked account back. Only granting the same access again does.
   - A workspace the restored database does not have is logged as `drive.blob_reconcile_missing_workspace` and skipped.
   - **Last resort, manual repair.** Only if a workspace was somehow served unfenced between the restore and the reconcile (for example, a store started against the restored database without the ledger attached): the reconcile still decides every entry from `drive_ledger_applied`, so the ledgered revocations are made either way. Check afterwards that each revoked account in that workspace is refused, and make any revocation that is not again through the permissions service.
4. **Update the regional Worker's `MIN_GRANT_EPOCH` binding** to the new epoch returned by step 3.
   - Note: `MIN_GRANT_EPOCH` is validated strictly as a positive base-10 integer; any malformed value fails closed with HTTP `503`.
5. **Rotate signing keys if compromise is suspected** (`GRANT_VERIFY_KEYS_JSON` + regional signer key), keeping `ROLLOUT_MODE = "deny_first"` until verification succeeds.
6. **Verify via canary workspace (`ROLLOUT_MODE = "canary"`):**
   - Confirm no workspace is still fenced (`SELECT count(*) FROM workspaces WHERE reconcile_pending` is `0`; a fenced workspace answers `503` everywhere).
   - Confirm revoked subjects receive `403` with zero R2 calls, including accounts whose grant, group or membership was removed after the snapshot.
   - Confirm pre-restore grants with the old epoch receive `403` with zero R2 calls.
   - Confirm non-revoked owners can read and write normally.
7. **Restore normal traffic (`ROLLOUT_MODE = "enabled"`).**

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

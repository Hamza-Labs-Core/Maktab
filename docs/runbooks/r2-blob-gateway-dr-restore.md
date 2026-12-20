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
   - `member:<actor>` on the nil document: the account removed from the workspace or deactivated.
   - `share:<link>` on the linked item: the link revoked, its secret rotated, or narrowed (passcode set, narrower audience, lower role, earlier expiry, one-time code or tiles-only turned on). A change that only widens a link writes nothing.

   `min_generation` is the workspace ACL epoch the change raised. A failed append fails the change.

   The append stays inside the workspace lock. The reconcile decides whether a restored database already has a change by comparing `min_generation` with the restored workspace epoch, so the entry must carry the epoch the change took under that lock. Appending after the commit would leave a window in which the change is committed but has no entry: a restore in that window would bring the access back.

   **Phantom entries fail closed.** If the append succeeds and the transaction then fails to commit, the ledger names a change the database never made. After a restore the reconcile makes it anyway: the account loses that access, and an owner grants it again. That is the safe direction, and it is rare (a commit failure right after a successful append).

## Mandatory Restore Sequence (Before Re-Opening Traffic)

1. **Keep the regional blob Worker closed (`ROLLOUT_MODE = "deny_first"`).**
   Do not re-open blob traffic until reconciliation and epoch rotation complete.
2. **Restore PostgreSQL** from the in-region snapshot/WAL archive.
3. **Reconcile from the external in-region WORM revocation ledger:**
   - Read all `RevocationLedgerEntry` records for the region from the object-locked ledger bucket/store.
   - Replay every entry into PostgreSQL via `DriveStore::reconcile_revocation_ledger_and_rotate_epoch`:
     - Marks `(tenant_id, workspace_id, doc_id, subject_id)` revoked with `generation = GREATEST(generation, entry.min_generation)` (and inserts a tombstoned `drive_access_grants` row if the snapshot predates the grant).
     - Monotonically increments `drive_grant_epochs.epoch` (enforced by the `drive_enforce_monotonic_epoch` SQL trigger).
   - Corrects the restored ACL itself, per workspace, for every entry whose `min_generation` is newer than the restored workspace epoch (an older entry is already in the backup, and a grant made after it must stand):
     - grants: deletes the entry, or lowers it to the role and signer flag the ledger kept;
     - restricted items: restricts the item again;
     - ownership: gives the item back to the new owner, if the restored owner is still the former one;
     - identity: removes the member or the group or the group membership, deactivates the member, or turns them into a guest. These run through an admin connection (`PgDriveStoreBuilder::with_admin_connection`, the `maktab_drive_admin` login). Without it the reconcile cannot correct identity changes.
     - links: revokes the link again (a revoked, rotated or narrowed link is revoked; its owner makes a new one).
   - Then raises `workspaces.acl_epoch` to the highest `min_generation` of that workspace's entries, revokes the ledgered access rows at that epoch, and writes one `drive.epoch_reconcile` audit record per change, all in one transaction. A retry finds nothing to change and writes nothing.
   - From then on the corrected ACL decides, as before the restore: a later ACL change in the workspace does not bring a revoked account back. Only granting the same access again does.
   - A workspace the restored database does not have is logged as `drive.blob_reconcile_missing_workspace` and skipped.
   - **Make no sharing changes between the restore and the reconcile.** The reconcile reads the workspace epoch as the restored state. A change made in between raises that epoch, with two effects:
     - A ledgered revocation at or below the raised epoch looks like it is already in the backup, so the reconcile skips its ACL correction and only revokes the access row. The restored ACL then still grants that access, and the next ACL change in the workspace re-opens it. **This fails open.**
     - A grant made in between can be undone by a newer ledgered revocation for the same account. This fails closed; make the grant again after the reconcile.

     Keep the region's Drive sharing API closed (not only the blob Worker in `deny_first`) from the restore until the reconcile finishes. If a sharing change was made anyway, list the ledger entries whose `min_generation` lies between the restored epoch (from the backup) and the epoch at reconcile time, and make each of them again through the permissions service.
4. **Update the regional Worker's `MIN_GRANT_EPOCH` binding** to the new epoch returned by step 3.
   - Note: `MIN_GRANT_EPOCH` is validated strictly as a positive base-10 integer; any malformed value fails closed with HTTP `503`.
5. **Rotate signing keys if compromise is suspected** (`GRANT_VERIFY_KEYS_JSON` + regional signer key), keeping `ROLLOUT_MODE = "deny_first"` until verification succeeds.
6. **Verify via canary workspace (`ROLLOUT_MODE = "canary"`):**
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

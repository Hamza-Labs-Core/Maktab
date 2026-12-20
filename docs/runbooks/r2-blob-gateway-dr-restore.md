# EU/US R2 Blob Gateway — Database Restore & WORM Revocation Ledger Runbook

> Applies strictly to the **EU** (`eu.maktab.hamzalabs.dev` / `blobs.eu.maktab.hamzalabs.dev`) and **US** (`us.maktab.hamzalabs.dev` / `blobs.us.maktab.hamzalabs.dev`) planes.
> **KSA (`me-ksa`) and UAE (`ae`) never use Cloudflare R2 or Worker blob gateways** and are outside this runbook.

## Why the Revocation Ledger Lives Outside PostgreSQL

Restoring a regional PostgreSQL database to an earlier point-in-time snapshot rolls back all tables inside that database. If revocation records lived only in PostgreSQL, a restore would resurrect revoked shares and previously valid 30-second grants.

To prevent revocation rollback:

1. Every revocation call (`DriveStore::revoke_subject`) appends an immutable `RevocationLedgerEntry` (`tenant_id`, `workspace_id`, `doc_id`, `subject_id`, `min_generation`, `revoked_at`) to a **separate, in-region, append-only object-locked (WORM) store** (`RevocationLedgerSink` / `ObjectLockedLedgerSink`) BEFORE the revoke API returns success.
2. The WORM store is never restored or truncated during a PostgreSQL DR recovery and stays strictly inside the same regional boundary (`eu` or `us`).

## Mandatory Restore Sequence (Before Re-Opening Traffic)

1. **Keep the regional blob Worker closed (`ROLLOUT_MODE = "deny_first"`).**
   Do not re-open blob traffic until reconciliation and epoch rotation complete.
2. **Restore PostgreSQL** from the in-region snapshot/WAL archive.
3. **Reconcile from the external in-region WORM revocation ledger:**
   - Read all `RevocationLedgerEntry` records for the region from the object-locked ledger bucket/store.
   - Replay every entry into PostgreSQL via `DriveStore::reconcile_revocation_ledger_and_rotate_epoch`:
     - Marks `(tenant_id, workspace_id, doc_id, subject_id)` revoked with `generation = GREATEST(generation, entry.min_generation)` (and inserts a tombstoned `drive_access_grants` row if the snapshot predates the grant).
     - Monotonically increments `drive_grant_epochs.epoch` (enforced by the `drive_enforce_monotonic_epoch` SQL trigger).
4. **Update the regional Worker's `MIN_GRANT_EPOCH` binding** to the new epoch returned by step 3.
   - Note: `MIN_GRANT_EPOCH` is validated strictly as a positive base-10 integer; any malformed value fails closed with HTTP `503`.
5. **Rotate signing keys if compromise is suspected** (`GRANT_VERIFY_KEYS_JSON` + regional signer key), keeping `ROLLOUT_MODE = "deny_first"` until verification succeeds.
6. **Verify via canary workspace (`ROLLOUT_MODE = "canary"`):**
   - Confirm revoked subjects receive `403` with zero R2 calls.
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

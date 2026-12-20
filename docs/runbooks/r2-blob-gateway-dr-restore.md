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

# `maktab-server` — Regional BFF & PostgreSQL Setup

`maktab-server` implements Maktab's regional BFF, identity/session handling, Drive/ACL/sharing, Standard envelope storage, upload quarantine, tamper-evident audit chain, Arabic/English search, Templates Gallery, and collaboration genesis persistence.

The crate compiles natively and for `wasm32-unknown-unknown`. Regional PostgreSQL adapters are enabled on non-`wasm32` targets.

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
4. **No named prepared statements or temp tables:** Adapters issue unnamed extended-query statements (no explicit `Client::prepare`) and `0601_drive.sql` revokes `TEMP ON DATABASE` from `PUBLIC`.
5. **No `DISCARD ALL` assumption on pooled hops:** `maktab_server::db::RESET_ON_RETURN_SQL` (`DISCARD ALL`) is for client-side pools talking to the **direct** endpoint. On a PgBouncer transaction pool, PgBouncer resets backend connections via `server_reset_query` and client-side `DISCARD ALL` is neither required nor bound to a pinned backend; transaction-local `SET LOCAL` + `set_config(..., true)` ensures zero state leakage even without client-issued `DISCARD ALL`.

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

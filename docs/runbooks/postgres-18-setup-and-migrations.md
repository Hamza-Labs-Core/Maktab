# PostgreSQL 18 Regional Database Setup & Migration Runbook

> Applies to every regional Maktab PostgreSQL 18 (e.g. managed 18.7) primary database (`me-ksa`, `eu`, `us`, `ae`).
> Every region is provisioned independently. **Never** run application servers as the database owner login, and **never** commit passwords or connection strings into source control or shell history.

## 0. Prerequisites

1. **Direct (non-pooled) owner URL:** Export `DIRECT_OWNER_DATABASE_URL` pointing at the **direct** (non-PgBouncer) regional endpoint as the managed database owner login (shaped `LOGIN CREATEDB CREATEROLE BYPASSRLS NOSUPERUSER`, owning the target database).
   - Never run migrations or role provisioning through a PgBouncer transaction pooler.
2. **UTF-8 locale:** Confirm the database uses UTF-8 with a Unicode-aware collation/ctype (e.g. PostgreSQL 18 `--locale-provider=builtin --builtin-locale=C.UTF-8` or `en_US.UTF-8`) so `pg_trgm` generates Arabic trigrams.
3. **Pre-migration snapshot:** For any existing database that already holds data, take a point-in-time snapshot/branch before starting so you can roll back cleanly if a check fails.
4. **Tools required:** `psql` (PostgreSQL 18 client), `bash`, `openssl`, and `sha256sum` (or `shasum`).

Confirm the owner posture before applying anything:

```bash
psql "$DIRECT_OWNER_DATABASE_URL" -v ON_ERROR_STOP=1 -c "
SELECT current_user,
       rolsuper, rolcreatedb, rolcreaterole, rolbypassrls, rolcanlogin,
       pg_catalog.pg_get_userbyid(d.datdba) AS db_owner,
       pg_catalog.pg_encoding_to_char(d.encoding) AS encoding
  FROM pg_catalog.pg_roles r
  JOIN pg_catalog.pg_database d ON d.datname = current_database()
 WHERE r.rolname = current_user;
"
```

Expected: `rolsuper = f`, `rolcreatedb = t`, `rolcreaterole = t`, `rolbypassrls = t`, `rolcanlogin = t`, `db_owner = current_user`, `encoding = UTF8`.

## 1. Apply Migrations (and Verify Rerun Safety)

> `maktab-server migrate` does this step and creates the server's four logins of step 2, without `psql` or this repository. Both ways keep the same record, so either can continue after the other. See the [server README](../../crates/maktab-server/README.md#the-server-program).

Migrations **must** be applied in the explicit `MIGRATIONS` slice order in `crates/maktab-server/src/lib.rs` (never lexical filename order). Run the repository runner against the **direct** owner URL:

```bash
DATABASE_URL="$DIRECT_OWNER_DATABASE_URL" bash scripts/db/migrate.sh
```

`scripts/db/migrate.sh` creates `public.schema_migrations` (with `FORCE ROW LEVEL SECURITY` and no runtime grants), applies each unapplied migration in `MIGRATIONS` order, and records its normalized SHA-256 checksum.

Immediately re-run it to prove idempotency:

```bash
DATABASE_URL="$DIRECT_OWNER_DATABASE_URL" bash scripts/db/migrate.sh
```

Expected: `applied=0 skipped=<total> total=<total>` with exit code `0`.

**If a run is cut off** (for example, the connection drops): run it again. Each migration and its record in `public.schema_migrations` are committed in one transaction, so both are there or neither is. `0604_share_audit_regions` has a first part that commits earlier; it can run twice.

If a run still stops with "already exists" on a migration, the database was changed in another way, or by a version of this repository from before December 2026, which wrote the record after the migration's commit. Do not insert the missing row by hand on a guess. On a new, empty database, recreate the database and run again. On a database with data, go back to the snapshot from step 0 and run again.

The script and `maktab-server migrate` take the same lock. The one that comes second stops with "another migration is running".

## 2. Create Runtime Logins with Random Passwords

Each service role receives its **own dedicated** `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION` login granted **only** that single service role `WITH INHERIT FALSE, SET TRUE` (and no `ADMIN`).

| Runtime Login | Service Role | Typical Endpoint |
|---|---|---|
| `maktab_login_app` | `maktab_app` | Pooled (PgBouncer tx) |
| `maktab_login_identity_restore` | `maktab_identity_restore` | Direct for restore work by hand. `maktab-server` with sharing uses it at every start, on the pooled address |
| `maktab_login_collab` | `maktab_collab` | Pooled (PgBouncer tx) |
| `maktab_login_drive_app` | `maktab_drive_app` | Pooled (PgBouncer tx) |
| `maktab_login_drive_purge` | `maktab_drive_purge` | Pooled (PgBouncer tx) |
| `maktab_login_drive_admin` | `maktab_drive_admin` | Pooled (PgBouncer tx) |
| `maktab_login_drive_locator` | `maktab_drive_locator` | Pooled (PgBouncer tx) |
| `maktab_login_worker` | `maktab_worker` | Pooled (PgBouncer tx) |
| `maktab_login_indexer` | `maktab_indexer` | Pooled (PgBouncer tx) |
| `maktab_login_scanner` | `maktab_scanner` | Pooled (PgBouncer tx) |
| `maktab_login_auditor` | `maktab_auditor` | Pooled (PgBouncer tx) |
| `maktab_login_audit_signer` | `maktab_audit_signer` | Pooled (PgBouncer tx) |

Provision the logins by generating fresh 256-bit random passwords from the OS CSPRNG, passing each password through the environment of one `psql` process (never on a command line, in a script file or in a log), and storing each secret directly in your regional secret manager:

```bash
set -euo pipefail
umask 077

db_name="$(psql "$DIRECT_OWNER_DATABASE_URL" -At -c 'SELECT current_database()')"

# Format: "<login_name>:<service_role>"
pairs=(
  "maktab_login_app:maktab_app"
  "maktab_login_identity_restore:maktab_identity_restore"
  "maktab_login_collab:maktab_collab"
  "maktab_login_drive_app:maktab_drive_app"
  "maktab_login_drive_purge:maktab_drive_purge"
  "maktab_login_drive_admin:maktab_drive_admin"
  "maktab_login_drive_locator:maktab_drive_locator"
  "maktab_login_worker:maktab_worker"
  "maktab_login_indexer:maktab_indexer"
  "maktab_login_scanner:maktab_scanner"
  "maktab_login_auditor:maktab_auditor"
  "maktab_login_audit_signer:maktab_audit_signer"
)

for pair in "${pairs[@]}"; do
  login="${pair%%:*}"
  role="${pair##*:}"
  pw="$(openssl rand -hex 32)"

  # Create or rotate password without mentioning SUPERUSER/REPLICATION in ALTER ROLE
  # (non-superuser CREATEROLE owners cannot specify NOSUPERUSER/NOREPLICATION in ALTER ROLE).
  # The password reaches psql through its environment, never its arguments, which other
  # processes on the machine can list.
  MAKTAB_NEW_LOGIN_PW="$pw" psql "$DIRECT_OWNER_DATABASE_URL" -v ON_ERROR_STOP=1 -q \
    -v login="$login" -v role="$role" -v db="$db_name" <<'SQL'
\getenv pw MAKTAB_NEW_LOGIN_PW
SELECT format(
    'CREATE ROLE %I LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION',
    :'login'
) WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = :'login')
\gexec

SELECT format(
    'ALTER ROLE %I LOGIN NOINHERIT NOBYPASSRLS NOCREATEROLE NOCREATEDB PASSWORD %L',
    :'login', :'pw'
)
\gexec

SELECT format('GRANT %I TO %I WITH INHERIT FALSE, SET TRUE', :'role', :'login') \gexec
SELECT format('GRANT CONNECT ON DATABASE %I TO %I', :'db', :'login') \gexec
SQL

  # Hand "$login" and "$pw" directly to your regional secret manager here, then clear pw.
  # Example: secret-manager put "maktab/${REGION}/db/${login}" <<<"$pw"
  unset pw
  echo "provisioned $login -> $role"
done
```

> **Note:** Store each login's password strictly in the in-region secret manager; configure each service's `DATABASE_URL` with its dedicated runtime login against the pooled (or direct, for `maktab_identity_restore`) endpoint from [`crates/maktab-server/README.md`](../../crates/maktab-server/README.md). Never pass `DIRECT_OWNER_DATABASE_URL` to any application service.

## 3. Check the Result

Run these read-only verification queries as the owner on `$DIRECT_OWNER_DATABASE_URL`:

```sql
-- 1. All migrations recorded.
SELECT id, applied_at FROM public.schema_migrations ORDER BY applied_at, id;

-- 2. Every runtime login is unprivileged, NOINHERIT, non-owner, has 0 direct grants,
--    and belongs to exactly one service role with INHERIT FALSE, SET TRUE, ADMIN FALSE.
SELECT r.rolname AS login,
       r.rolsuper OR r.rolbypassrls OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication AS privileged,
       r.rolinherit AS inherits,
       ARRAY(
           SELECT g.rolname::text
             FROM pg_catalog.pg_auth_members m
             JOIN pg_catalog.pg_roles g ON g.oid = m.roleid
            WHERE m.member = r.oid
            ORDER BY 1
       ) AS member_of,
       (SELECT count(*) FROM pg_catalog.pg_auth_members m
         WHERE m.member = r.oid
           AND (m.inherit_option OR m.admin_option OR NOT m.set_option)) AS bad_grants
  FROM pg_catalog.pg_roles r
 WHERE r.rolname LIKE 'maktab_login_%'
 ORDER BY r.rolname;

-- 3. Every SECURITY DEFINER function pins search_path = pg_catalog, public, pg_temp;
--    only search_chunks_match and search_chunks_suggest are owned by the BYPASSRLS owner.
SELECT p.oid::regprocedure AS fn,
       r.rolname AS owner,
       r.rolbypassrls,
       p.proconfig
  FROM pg_catalog.pg_proc p
  JOIN pg_catalog.pg_roles r ON r.oid = p.proowner
 WHERE p.pronamespace = 'public'::regnamespace
   AND p.prosecdef
   AND (r.rolbypassrls OR r.rolsuper
        OR NOT coalesce(p.proconfig, '{}') @> ARRAY['search_path=pg_catalog, public, pg_temp'])
 ORDER BY 1;

-- 4. FORCE ROW LEVEL SECURITY on all scoped tables (expect 0 rows).
SELECT c.relname
  FROM pg_catalog.pg_class c
  JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
 WHERE n.nspname = 'public'
   AND c.relkind = 'r'
   AND c.relname NOT IN ('drive_grant_epochs', 'drive_blob_nonces')
   AND (NOT c.relrowsecurity OR NOT c.relforcerowsecurity);

-- 5. Arabic pg_trgm trigram support (expect > 0 trigrams).
SELECT pg_catalog.cardinality(
    public.show_trgm(
        pg_catalog.chr(1605) || pg_catalog.chr(1585) || pg_catalog.chr(1581)
        || pg_catalog.chr(1576) || pg_catalog.chr(1575)
    )
) AS arabic_trgm_count;
```

Expected:
- Query 1 lists every migration in `MIGRATIONS`.
- Query 2 shows `privileged = f`, `inherits = f`, `bad_grants = 0`, and a 1-element `member_of` array for all 12 logins.
- Query 3 returns **only** `search_chunks_match` and `search_chunks_suggest`, both with `{search_path=pg_catalog, public, pg_temp}`.
- Query 4 returns **0 rows**.
- Query 5 returns `arabic_trgm_count > 0` (6 for `'مرحبا'`).

Finally, connect once with a runtime login over the **pooled** URL and confirm that direct table queries fail outside `SET LOCAL ROLE` and succeed inside a scoped transaction:

```bash
# Outside SET LOCAL ROLE: MUST fail with permission denied.
psql "$POOLED_DRIVE_APP_URL" -c "SELECT count(*) FROM public.drive_items;"

# Inside SET LOCAL ROLE + pinned search_path: MUST return 0 (unscoped RLS).
psql "$POOLED_DRIVE_APP_URL" -v ON_ERROR_STOP=1 -c "
BEGIN;
SET LOCAL ROLE maktab_drive_app;
SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);
SELECT count(*) FROM public.drive_items;
COMMIT;
"
```

## 4. Roll Back

### Case A: Initial setup or pre-traffic failure (no live customer traffic yet)

1. Stop any service instances pointed at the database.
2. **Revoke and drop the runtime logins** (so no credential remains usable) and either drop/recreate the empty database or restore the pre-migration snapshot/branch:

```bash
psql "$DIRECT_OWNER_DATABASE_URL" -v ON_ERROR_STOP=1 <<'SQL'
DO $$
DECLARE
    l text;
    db text := current_database();
BEGIN
    FOREACH l IN ARRAY ARRAY[
        'maktab_login_app', 'maktab_login_identity_restore', 'maktab_login_collab',
        'maktab_login_drive_app', 'maktab_login_drive_purge', 'maktab_login_drive_admin',
        'maktab_login_drive_locator', 'maktab_login_worker', 'maktab_login_indexer',
        'maktab_login_scanner', 'maktab_login_auditor', 'maktab_login_audit_signer'
    ] LOOP
        IF EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = l) THEN
            EXECUTE format('REVOKE ALL ON DATABASE %I FROM %I', db, l);
            EXECUTE format('DROP ROLE %I', l);
        END IF;
    END LOOP;
END
$$;
SQL
```

3. For a fresh database, recreate it from the managed provider console (or restore the pre-migration snapshot/branch) and re-run from Step 1 after fixing the issue. Delete the rolled-back passwords from the secret manager.

### Case B: Post-traffic rollback (database already served live traffic)

Maktab migrations are **forward-only** once live traffic has written rows (earlier migrations drop or tighten privileges and audit/ledger invariants; running hand-written down-DDL risks re-opening revoked access or breaking audit chains).

1. **Keep traffic closed** (for EU/US blob Workers, set `ROLLOUT_MODE = "deny_first"`).
2. **Restore the pre-migration managed PostgreSQL snapshot / PITR** to a new branch/timeline and **fence the identity store by hand before any server connects** (step 2 of [the restore runbook](r2-blob-gateway-dr-restore.md#mandatory-restore-sequence-before-re-opening-traffic)). Migration `0610_identity_restore_fence` also does it by itself when the cluster system identifier or the WAL timeline changed, but do not rely on that: it is not proven on Neon, where a restored branch may keep both values.
3. **Run the mandatory revocation-ledger reconciliation** for both Drive and Identity before reopening traffic — follow [`docs/runbooks/r2-blob-gateway-dr-restore.md`](r2-blob-gateway-dr-restore.md) step by step.
4. Rotate any runtime login passwords that may have been exposed during the incident using Step 2 above.

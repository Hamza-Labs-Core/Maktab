#!/usr/bin/env bash
# Apply every regional Maktab PostgreSQL migration in the explicit `MIGRATIONS` order
# defined in `crates/maktab-server/src/lib.rs` (never lexical filename order).
#
# Tracks applied migrations and their normalized SHA-256 checksums in
# `public.schema_migrations` (forced RLS, no runtime grants), so rerunning this script
# against an already-migrated database verifies every checksum and skips already-applied
# files cleanly without re-executing earlier DDL or re-opening revoked grants.
#
# Usage:
#   DATABASE_URL=postgres://maktab_owner:...@host:5432/maktab ./scripts/db/migrate.sh
#   ./scripts/db/migrate.sh --with-sql-tests   # CI mode: also runs tests/sql/<id>_test.sql
#
# Always point DATABASE_URL at the DIRECT (non-pooled) PostgreSQL endpoint, never PgBouncer
# transaction pooling.
#
# Each migration and its record are committed in one transaction, so a cut leaves both or
# neither. Each transaction takes the lock that `maktab-server migrate` holds while it runs,
# and this script stops with "another migration is running" when it cannot have it.

set -euo pipefail

with_sql_tests=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --with-sql-tests)
      with_sql_tests=1
      shift
      ;;
    -h|--help)
      sed -n '2,15p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$script_dir/../.." && pwd)"
server_dir="$repo_root/crates/maktab-server"

if [ -n "${DATABASE_URL:-}" ]; then
  psql_base=(psql "$DATABASE_URL" -v ON_ERROR_STOP=1)
else
  psql_base=(psql -v ON_ERROR_STOP=1)
fi

hash_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    tr -d '\r' < "$1" | sha256sum | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    tr -d '\r' < "$1" | shasum -a 256 | awk '{print $1}'
  else
    echo "missing sha256sum/shasum" >&2
    exit 1
  fi
}

# MIGRATE_LOCK in crates/maktab-server/src/bin/maktab-server/database.rs. Released at commit.
# shellcheck disable=SC2016
lock_sql='DO $$ BEGIN IF NOT pg_catalog.pg_try_advisory_xact_lock(120265182044514) THEN RAISE EXCEPTION '\''another migration is running'\''; END IF; END $$;'
record_sql="INSERT INTO public.schema_migrations (id, sha256) VALUES (:'mig_id', :'mig_sha');"

# The migration file with the lock and its own record inside its last transaction. The same
# as `with_record` in crates/maktab-server/src/drive/pg.rs, which says why 0604 differs.
# Every file has exactly one line `BEGIN;` and one line `COMMIT;` (tested there).
with_record() {
  local sql after_commit
  sql="$(tr -d '\r' < "$1")"
  after_commit="$(sed '1,/^COMMIT;$/d' <<<"$sql")"
  if grep -qvE '^[[:space:]]*(--.*)?$' <<<"$after_commit"; then
    awk -v lock="$lock_sql" -v record="$record_sql" '
      $0 == "BEGIN;" { $0 = "BEGIN; " lock }
      $0 == "COMMIT;" { $0 = "COMMIT; BEGIN; " lock " " record }
      { print }
      END { print "COMMIT;" }' <<<"$sql"
  else
    awk -v lock="$lock_sql" -v record="$record_sql" '
      $0 == "BEGIN;" { $0 = "BEGIN; " lock " " record }
      { print }' <<<"$sql"
  fi
}

ids="$(sed -n '/^pub const MIGRATIONS/,/^];/s/.*id: "\([^"]*\)".*/\1/p' "$server_dir/src/lib.rs")"
if [ -z "$ids" ]; then
  echo "failed to parse MIGRATIONS from $server_dir/src/lib.rs" >&2
  exit 1
fi

expected_count="$(printf '%s\n' "$ids" | wc -l | tr -d ' ')"
file_count="$(find "$server_dir/migrations" -maxdepth 1 -name '*.sql' | wc -l | tr -d ' ')"
if [ "$file_count" -ne "$expected_count" ]; then
  echo "migration file count ($file_count) != MIGRATIONS count ($expected_count)" >&2
  exit 1
fi

{ printf '%s\n' "$lock_sql"; cat <<'SQL'; } | "${psql_base[@]}" -q --single-transaction -f -
CREATE TABLE IF NOT EXISTS public.schema_migrations (
    id         text COLLATE "C" PRIMARY KEY,
    sha256     text COLLATE "C" NOT NULL CHECK (octet_length(sha256) = 64),
    applied_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE public.schema_migrations ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.schema_migrations FORCE ROW LEVEL SECURITY;
REVOKE ALL ON public.schema_migrations FROM PUBLIC;
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
          FROM pg_catalog.pg_policies
         WHERE schemaname = 'public'
           AND tablename = 'schema_migrations'
           AND policyname = 'schema_migrations_owner'
    ) THEN
        CREATE POLICY schema_migrations_owner ON public.schema_migrations
            USING (current_user = (
                SELECT pg_catalog.pg_get_userbyid(relowner)
                  FROM pg_catalog.pg_class
                 WHERE oid = 'public.schema_migrations'::pg_catalog.regclass))
            WITH CHECK (current_user = (
                SELECT pg_catalog.pg_get_userbyid(relowner)
                  FROM pg_catalog.pg_class
                 WHERE oid = 'public.schema_migrations'::pg_catalog.regclass));
    END IF;
END
$$;
SQL

applied=0
skipped=0
ran_tests=0

for id in $ids; do
  sql_path="$server_dir/migrations/$id.sql"
  if [ ! -f "$sql_path" ]; then
    echo "missing migration file: $sql_path" >&2
    exit 1
  fi
  checksum="$(hash_file "$sql_path")"
  recorded="$("${psql_base[@]}" -At -v mig_id="$id" \
    <<<"SELECT sha256 FROM public.schema_migrations WHERE id = :'mig_id';")"
  if [ -n "$recorded" ]; then
    if [ "$recorded" != "$checksum" ]; then
      echo "checksum mismatch for already-applied migration $id (db=$recorded file=$checksum)" >&2
      exit 1
    fi
    echo "already applied: migrations/$id.sql"
    skipped=$((skipped + 1))
    continue
  fi

  echo "applying migrations/$id.sql"
  with_record "$sql_path" |
    "${psql_base[@]}" -q -v mig_id="$id" -v mig_sha="$checksum" -f -
  applied=$((applied + 1))

  if [ "$with_sql_tests" -eq 1 ] && [ -f "$server_dir/tests/sql/${id}_test.sql" ]; then
    echo "running tests/sql/${id}_test.sql"
    "${psql_base[@]}" -q -f "$server_dir/tests/sql/${id}_test.sql"
    ran_tests=$((ran_tests + 1))
  fi
done

if [ "$with_sql_tests" -eq 1 ] && [ "$applied" -eq "$expected_count" ]; then
  test_file_count="$(find "$server_dir/tests/sql" -maxdepth 1 -name '*_test.sql' | wc -l | tr -d ' ')"
  if [ "$test_file_count" -ne "$ran_tests" ]; then
    echo "SQL test file count ($test_file_count) != executed tests ($ran_tests)" >&2
    exit 1
  fi
fi

echo "migrations complete: applied=$applied skipped=$skipped total=$expected_count"

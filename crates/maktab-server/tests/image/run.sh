#!/usr/bin/env bash
# Starts the server image against the database in compose.yaml and checks what it does.
# Usage: run.sh <image>. Needs docker, curl and openssl. Runs in CI.
set -euo pipefail

image="$1"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
export CERTS="$work/certs"
compose=(docker compose -p maktab-image -f "$here/compose.yaml")
base="http://127.0.0.1:8080"
own_host="host: eu.maktab.qa.hamzalabs.dev"

fail() { echo "FAILED: $*" >&2; exit 1; }
passed() { echo "ok: $*"; }

finish() {
  local code=$?
  if [ "$code" -ne 0 ]; then
    docker logs maktab-server 2>&1 | tail -n 30 || true
    "${compose[@]}" logs --tail 40 || true
  fi
  docker rm -f maktab-server maktab-migrate >/dev/null 2>&1 || true
  "${compose[@]}" down -v >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap finish EXIT

# --- a certificate authority of our own, and one certificate for both addresses
mkdir "$CERTS"
chmod 755 "$work" "$CERTS"
(
  cd "$CERTS"
  curve=(-newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes)
  openssl req -x509 "${curve[@]}" -days 2 -subj "/CN=Maktab test CA" -keyout ca.key -out ca.crt
  openssl req "${curve[@]}" -subj "/CN=db" -keyout server.key -out server.csr
  printf 'subjectAltName=DNS:db,DNS:db-pooler\n' > san
  openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -sha384 \
    -extfile san -out server.crt
  chmod 644 ./*
) 2>/dev/null

logins="$work/logins.env"
cat > "$logins" <<'ENV'
MAKTAB_APP_DATABASE_URL=postgresql://maktab_login_app:test-app-password@db-pooler/maktab?sslmode=verify-full
MAKTAB_DRIVE_APP_DATABASE_URL=postgresql://maktab_login_drive_app:test-drive-app-password@db-pooler/maktab?sslmode=require
MAKTAB_DRIVE_LOCATOR_DATABASE_URL=postgresql://maktab_login_drive_locator:test-drive-locator-password@db-pooler/maktab?sslmode=require
MAKTAB_COLLAB_DATABASE_URL=postgresql://maktab_login_collab:test-collab-password@db-pooler/maktab?sslmode=require
ENV
# Only a server that shares documents has this one.
restore="MAKTAB_IDENTITY_RESTORE_DATABASE_URL=postgresql://maktab_login_identity_restore:test-identity-restore-password@db-pooler/maktab?sslmode=require"
site=(-e MAKTAB_ENVIRONMENT=qa -e MAKTAB_REGION=eu)
trust=(-v "$CERTS/ca.crt:/ca.crt:ro" -e SSL_CERT_FILE=/ca.crt)
owner="postgresql://test_owner:test-owner-password@db/maktab?sslmode=require&channel_binding=require"
locked=(--network maktab-image_default --read-only --cap-drop ALL --security-opt no-new-privileges)

# once <exit code> <docker run arguments...>: output goes to $work/out.
once() {
  local want="$1" got=0
  shift
  timeout 120 docker run --rm "${locked[@]}" "$@" > "$work/out" 2>&1 || got=$?
  [ "$got" -eq "$want" ] || { cat "$work/out" >&2; fail "exit code $got, expected $want"; }
  no_password "$work/out"
}
no_password() { ! grep -q -e 'test-[a-z-]*password' "$1" || fail "a password was printed"; }
said() { grep -qF -- "$1" "$work/out" || { cat "$work/out" >&2; fail "did not say: $1"; }; }

# start <docker run arguments...>
start() {
  docker rm -f maktab-server >/dev/null 2>&1 || true
  docker run -d --name maktab-server "${locked[@]}" "${site[@]}" --env-file "$logins" \
    -p 127.0.0.1:8080:8080 "$@" "$image" >/dev/null
  curl -fsS --retry 20 --retry-delay 1 --retry-all-errors "$base/livez" >/dev/null
}

# answers <status> <text in the body> <curl arguments...>
answers() {
  local want="$1" text="$2" got
  shift 2
  got="$(curl -s -o "$work/body" -w '%{http_code}' --max-time 30 "$@")" || fail "no answer: $*"
  [ "$got" = "$want" ] || { cat "$work/body" >&2; fail "$* answered $got, expected $want"; }
  grep -qF -- "$text" "$work/body" || { cat "$work/body" >&2; fail "$* did not say $text"; }
}
# The server repeats a readiness answer for 5 seconds.
fresh() { sleep 6; }
# sql <statement> [database] [login]
sql() {
  "${compose[@]}" exec -T db psql -v ON_ERROR_STOP=1 -U "${3:-postgres}" -d "${2:-maktab}" -qAtc "$1"
}

"${compose[@]}" up -d --wait --quiet-pull

# --- settings
once 2 "$image"
for name in MAKTAB_ENVIRONMENT MAKTAB_REGION MAKTAB_APP_DATABASE_URL \
  MAKTAB_DRIVE_APP_DATABASE_URL MAKTAB_DRIVE_LOCATOR_DATABASE_URL MAKTAB_COLLAB_DATABASE_URL; do
  said "$name is missing"
done
once 2 "${site[@]}" --env-file "$logins" -e MAKTAB_SHARING=invalid "$image"
said "MAKTAB_SHARING must be off or on"
once 2 "${site[@]}" --env-file "$logins" -e MAKTAB_SHARING=on "$image"
for name in MAKTAB_LIVE_ORIGIN MAKTAB_OIDC_CLIENT_ID MAKTAB_OIDC_CLIENT_SECRET MAKTAB_CHECKPOINT_DIR \
  MAKTAB_IDENTITY_RESTORE_DATABASE_URL; do
  said "$name is missing"
done
once 2 "${site[@]}" --env-file "$logins" -e "MAKTAB_OWNER_DATABASE_URL=$owner" "$image"
said "MAKTAB_OWNER_DATABASE_URL must not be given to the server"
once 2 "${site[@]}" --env-file "$logins" -e "MAKTAB_APP_DATABASE_URL=$owner" "$image"
said "MAKTAB_APP_DATABASE_URL must use its own restricted login"
once 2 --env-file "$logins" -e "MAKTAB_OWNER_DATABASE_URL=${owner/@db/@db-pooler}" "$image" migrate
said "MAKTAB_OWNER_DATABASE_URL must be the direct address"
once 2 --env-file "$logins" -e "MAKTAB_OWNER_DATABASE_URL=${owner/@db/@another}" "$image" migrate
said "MAKTAB_APP_DATABASE_URL names another server than the owner's"
passed "missing and invalid settings stop the program, by name and without values"

# --- before the migration
start "${trust[@]}"
answers 200 ok "$base/livez"
answers 503 '"ready":false' "$base/readyz"
passed "an empty database is not ready"

# --- migrate, twice
migrate=("${trust[@]}" --env-file "$logins" -e "$restore" -e "MAKTAB_OWNER_DATABASE_URL=$owner"
  "$image" migrate)
once 1 --env-file "$logins" -e "MAKTAB_OWNER_DATABASE_URL=$owner" "$image" migrate
said "could not connect as the owner"
said "UnknownIssuer"
untouched() {
  [ "$(sql "SELECT to_regclass('public.schema_migrations') IS NULL")" = t ] || fail "touched the database"
}
untouched
passed "a certificate from an unknown authority is refused"

other_name="$work/other-name.env"
sed 's/@db-pooler/@db-other-name-pooler/' "$logins" > "$other_name"
once 1 "${trust[@]}" --env-file "$other_name" \
  -e "MAKTAB_OWNER_DATABASE_URL=${owner/@db/@db-other-name}" "$image" migrate
said "could not connect as the owner"
said "not valid for name"
untouched
passed "a trusted certificate for another host name is refused"

for right in CREATEROLE BYPASSRLS; do
  sql "ALTER ROLE test_owner NO$right"
  once 1 "${migrate[@]}"
  said "nothing was changed: the owner login lacks CREATEROLE or BYPASSRLS"
  sql "ALTER ROLE test_owner $right"
done
sql "ALTER DATABASE maktab OWNER TO postgres"
once 1 "${migrate[@]}"
said "nothing was changed: the login does not own this database"
sql "ALTER DATABASE maktab OWNER TO test_owner"
untouched
passed "an owner without CREATEROLE, BYPASSRLS or the database is refused"

# schema <database>
schema() {
  "${compose[@]}" exec -T db pg_dump -U postgres -d "$1" --schema-only | grep -vE '^\\(un)?restrict '
}
state() {
  sql "SELECT id, sha256, applied_at FROM public.schema_migrations ORDER BY id"
  schema maktab
}
once 0 "${migrate[@]}"
state > "$work/first"
once 0 "${migrate[@]}"
state > "$work/second"
[ "$(sql "SELECT count(*) FROM public.schema_migrations")" -eq \
  "$(ls "$here"/../../migrations/*.sql | wc -l)" ] || fail "not every migration is recorded"
cmp "$work/first" "$work/second" || fail "the second run changed the database"
passed "migrate works twice, and the second run changes nothing"

# --- two migrations at once, and interrupted ones, in a second database that makes the
# second migration wait in the middle, right after it created its fourth table
sql "CREATE DATABASE maktab_cut OWNER test_owner"
sql "CREATE SCHEMA ci; GRANT USAGE ON SCHEMA ci TO PUBLIC;
  CREATE FUNCTION ci.wait() RETURNS event_trigger LANGUAGE plpgsql AS \$\$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_catalog.pg_event_trigger_ddl_commands()
                WHERE object_identity = 'public.refreshes') THEN
      PERFORM pg_catalog.pg_sleep(600);
    END IF;
  END \$\$;
  CREATE EVENT TRIGGER wait ON ddl_command_end WHEN TAG IN ('CREATE TABLE')
    EXECUTE FUNCTION ci.wait()" maktab_cut
sed 's#/maktab?#/maktab_cut?#' "$logins" > "$work/cut.env"
cut_owner="${owner/\/maktab\?//maktab_cut?}"
cut=("${trust[@]}" --env-file "$work/cut.env" -e "MAKTAB_OWNER_DATABASE_URL=$cut_owner" "$image" migrate)
script=(--tmpfs /tmp -v "$here/../../../..:/repo:ro" -e "DATABASE_URL=$cut_owner"
  "$(docker inspect -f '{{.Config.Image}}' "$("${compose[@]}" ps -q db)")"
  bash /repo/scripts/db/migrate.sh)
waiting="datname = 'maktab_cut' AND wait_event = 'PgSleep'"

begin() {
  docker run -d --name maktab-migrate "${locked[@]}" "${cut[@]}" >/dev/null
  for _ in $(seq 60); do
    [ "$(sql "SELECT count(*) FROM pg_stat_activity WHERE $waiting")" != 1 ] || return 0
    sleep 1
  done
  docker logs maktab-migrate >&2
  fail "the migration did not get to its waiting point"
}
# The interrupted migration ended with an error that names it, and left nothing behind.
undone() {
  local got
  got="$(timeout 30 docker wait maktab-migrate)" || fail "migrate did not stop"
  docker logs maktab-migrate > "$work/out" 2>&1
  docker rm maktab-migrate >/dev/null
  [ "$got" = 1 ] || { cat "$work/out" >&2; fail "exit code $got, expected 1"; }
  no_password "$work/out"
  said "migration 0402_devices did not finish"
  [ "$(sql "SELECT string_agg(id, ' ') FROM public.schema_migrations" maktab_cut)" = 0401_identity ] \
    || fail "the interrupted migration is recorded"
  [ "$(sql "SELECT to_regclass('public.devices') IS NULL" maktab_cut)" = t ] \
    || fail "the interrupted migration left a table"
}

begin
once 1 "${cut[@]}"
said "another migration is running"
once 3 "${script[@]}"
said "another migration is running"
sql "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE $waiting" >/dev/null
undone
passed "a second migration is refused, and a cut connection leaves nothing half done"
for signal in TERM INT; do
  begin
  docker kill -s "$signal" maktab-migrate >/dev/null
  undone
  said "stopped by a signal"
done
passed "migrate stops on SIGTERM and SIGINT and undoes the open migration"
sql "DROP EVENT TRIGGER wait; DROP SCHEMA ci CASCADE" maktab_cut
once 0 "${cut[@]}"
once 0 "${script[@]}"
said "applied=0"
schema maktab > "$work/whole"
schema maktab_cut > "$work/continued"
cmp "$work/whole" "$work/continued" || fail "an interrupted database ends up different"
passed "after an interruption migrate continues to the same database"

# --- the question of docs/runbooks/neon-trial-branch.md, step 9, as the owner
fence="BEGIN; GRANT maktab_identity_restore TO CURRENT_USER WITH INHERIT FALSE, SET TRUE;
  SET LOCAL ROLE maktab_identity_restore; SELECT public.auth_restore_pending(); ROLLBACK"
[ "$(sql "$fence" maktab test_owner)" = f ] || fail "a database that was not restored is fenced"
sql "UPDATE public.auth_restore_state SET timeline = timeline + 1"
[ "$(sql "$fence" maktab test_owner)" = t ] || fail "another timeline does not fence sign-in"
sql "UPDATE public.auth_restore_state SET timeline = timeline - 1"
passed "the owner can ask whether the restore fence is closed"

# --- ready, and closed
fresh
answers 200 '"ready":true' "$base/readyz"
answers 503 route_closed -H "$own_host" "$base/v1/workspaces/x/items"
answers 503 route_closed -H "$own_host" -X POST -d x "$base/auth/start"
answers 503 route_closed -H "$own_host" "$base/s/token"
answers 403 wrong_region "$base/v1/workspaces/x/items"
answers 404 not_found -H "$own_host" "$base/other"
passed "ready through the transaction-mode pooler, with every other route closed"

sql "UPDATE public.sharing_settings SET enabled = true" >/dev/null
fresh
answers 503 sharing_enabled_in_database "$base/readyz"
sql "UPDATE public.sharing_settings SET enabled = false" >/dev/null
sql "GRANT pg_read_all_data TO maktab_login_app" >/dev/null
fresh
answers 503 login_not_restricted "$base/readyz"
sql "REVOKE pg_read_all_data FROM maktab_login_app" >/dev/null
fresh
answers 200 '"ready":true' "$base/readyz"
passed "sharing switched on in the database, or a login with more rights, is not ready"

# The reverse mismatch also closes the request path, even on a valid host.
start "${trust[@]}" --tmpfs /checkpoints:uid=65532,mode=0700 -e MAKTAB_SHARING=on -e "$restore" \
  -e MAKTAB_LIVE_ORIGIN=https://eu.maktab.qa.hamzalabs.dev -e MAKTAB_CHECKPOINT_DIR=/checkpoints \
  -e MAKTAB_OIDC_CLIENT_ID=f1f371d7-6894-41f8-b7b9-5e37d1eaa26a -e MAKTAB_OIDC_CLIENT_SECRET=test-oidc-password \
  -e MAKTAB_LIVE_TENANT=10000000-0000-0000-0000-000000000001 \
  -e MAKTAB_LIVE_WORKSPACE=10000000-0000-0000-0000-000000000002 \
  -e MAKTAB_LIVE_KEY_ID=10000000-0000-0000-0000-000000000003 \
  -e "MAKTAB_LIVE_KEY=$(openssl rand -base64 32)" -e "MAKTAB_SESSION_KEY=$(openssl rand -base64 32)"
answers 503 sharing_disabled_in_database "$base/readyz"
answers 503 sharing_disabled_in_database -H "$own_host" "$base/v1/live"
sql "UPDATE public.sharing_settings SET enabled = true"
fresh
answers 200 '"ready":true' "$base/readyz"
for path in /mcp /v1/agents/a /internal/blob/a /v1/workspaces/x/items /v1/live/unknown; do
  answers 503 route_closed -H "$own_host" "$base$path"
done
answers 403 wrong_region "$base/v1/live"
sql "UPDATE public.sharing_settings SET enabled = false"
start "${trust[@]}"
passed "sharing needs agreement between the regional host and the database"

# --- the database goes away and comes back
"${compose[@]}" stop db
fresh
answers 503 '"ready":false' "$base/readyz"
answers 200 ok "$base/livez"
"${compose[@]}" up -d --wait
curl -fsS --retry 10 --retry-delay 3 --retry-all-errors --max-time 30 "$base/readyz" >/dev/null
passed "not ready while the database is down, and ready again without a restart"

# --- a clean stop, with a request that never finishes
exec 3<>/dev/tcp/127.0.0.1/8080
printf 'GET /livez HTTP/1.1\r\n' >&3
docker stop -t 10 maktab-server >/dev/null
exec 3>&-
[ "$(docker inspect -f '{{.State.ExitCode}}' maktab-server)" = 0 ] || fail "did not stop cleanly"
docker logs maktab-server 2>&1 | grep -x stopped >/dev/null || fail "did not say that it stopped"
passed "stops cleanly on SIGTERM"

# --- the server's own log, after every failure above and after a refused password
docker logs maktab-server > "$work/log" 2>&1
start "${trust[@]}" \
  -e MAKTAB_APP_DATABASE_URL=postgresql://maktab_login_app:test-wrong-password@db-pooler/maktab
answers 503 '"ready":false' "$base/readyz"
docker logs maktab-server >> "$work/log" 2>&1
no_password "$work/log"
passed "no password in the server's log"

#!/usr/bin/env bash
# Signs in to the web editor that a regional server hosts, and out again, in a real browser. The
# released image, a staged pack for its host and the database in compose.yaml are as in editor.sh.
# The QA issuer is played by login-issuer.ts: the server finds that container under the issuer's
# name, and trusts no authority but the one made here. Nothing leaves this machine.
# Usage: login.sh <image> <pack> [eu|us]. Needs docker, curl, openssl, node and Playwright's Chromium.
# Runs in CI, and never against a real region.
set -euo pipefail

image="$1"
pack="$(cd "$2" && pwd)"
export MAKTAB_TEST_REGION="${3-eu}"
eu=f1f371d7-6894-41f8-b7b9-5e37d1eaa26a
us=81e568ad-d675-4afd-8a12-6662e0eab529
case "$MAKTAB_TEST_REGION" in
  eu) client=$eu; other=us; other_client=$us ;;
  us) client=$us; other=eu; other_client=$eu ;;
  *) echo "Expected eu or us" >&2; exit 2 ;;
esac
node_image=node:22-trixie-slim@sha256:45721e27b64d8e502e2f73c1662ecc4ec1e21da6c750402cbff7b508b4e42298
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
export CERTS="$work/certs"
compose=(docker compose -p maktab-login -f "$here/compose.yaml")
host="$MAKTAB_TEST_REGION.maktab.qa.hamzalabs.dev"
issuer=auth.qa.hamzalabs.dev
base="http://127.0.0.1:8080"

fail() { echo "FAILED: $*" >&2; exit 1; }
passed() { echo "ok: $*"; }
# What containers and responses say may have a code, a cookie or a token in it, so none of it is
# printed. tally <phrases...>: how often each of these fixed phrases is in the input.
tally() {
  local text phrase count
  text="$(tail -n 2000)"
  for phrase in "$@"; do
    count="$(grep -cF -- "$phrase" <<< "$text" || true)"
    [ "$count" = 0 ] || echo "  \"$phrase\" in $count lines"
  done
}
# diagnose <name to print> <container> <phrases...>
diagnose() {
  local name="$1" container="$2"
  shift 2
  echo "$name: $(docker inspect -f '{{.State.Status}}, exit code {{.State.ExitCode}}, out of memory {{.State.OOMKilled}}' \
    "$container" 2>/dev/null || echo "no container")"
  { docker logs --tail 2000 "$container" 2>&1 || true; } | tally "$@"
}
diagnostics() {
  diagnose server maktab-login "listening on port" "did not start" "is missing" "is invalid" \
    "could not start" "log initialization failed" "could not listen" "stopped on an error" "panicked at"
  diagnose issuer maktab-login-issuer "Error: Set ISSUER_" SyntaxError EACCES EADDRINUSE ENOENT \
    ERR_MODULE_NOT_FOUND ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX
  local service
  for service in db pooler; do
    diagnose "$service" "$("${compose[@]}" ps -aq "$service" 2>/dev/null)" \
      "ready to accept connections" "ERROR:" "FATAL:" "PANIC:" "permission denied" "TLS handshake failed"
  done
}
finish() {
  local code=$?
  [ "$code" -eq 0 ] || diagnostics >&2 || true
  docker rm -f maktab-login maktab-login-issuer >/dev/null 2>&1 || true
  "${compose[@]}" down -v >/dev/null 2>&1 || true
  # The server's account owns what it wrote.
  sudo rm -rf "$work" 2>/dev/null || rm -rf "$work"
}
trap finish EXIT

mkdir "$CERTS"
chmod 755 "$work" "$CERTS"
# What the server logged is only copied here, and goes with the rest.
private="$work/private"
mkdir -m 700 "$private"
(
  cd "$CERTS"
  curve=(-newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes)
  openssl req -x509 "${curve[@]}" -days 2 -subj "/CN=Maktab test CA" -keyout ca.key -out ca.crt
  certificate() {
    openssl req "${curve[@]}" -subj "/CN=$1" -keyout "$1.key" -out "$1.csr"
    printf 'subjectAltName=DNS:%s\n' "$2" > san
    openssl x509 -req -in "$1.csr" -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -sha384 \
      -extfile san -out "$1.crt"
  }
  certificate server db,DNS:db-pooler
  certificate front "$host"
  certificate issuer "$issuer"
  chmod 644 ./*
) 2>/dev/null

login() { echo "$1=postgresql://$2:$3@db-pooler/maktab?sslmode=require"; }
{
  login MAKTAB_APP_DATABASE_URL maktab_login_app test-app-password
  login MAKTAB_DRIVE_APP_DATABASE_URL maktab_login_drive_app test-drive-app-password
  login MAKTAB_DRIVE_LOCATOR_DATABASE_URL maktab_login_drive_locator test-drive-locator-password
  login MAKTAB_COLLAB_DATABASE_URL maktab_login_collab test-collab-password
  login MAKTAB_IDENTITY_RESTORE_DATABASE_URL maktab_login_identity_restore test-identity-restore-password
} > "$work/logins.env"
locked=(--network maktab-login_default --read-only --cap-drop ALL --security-opt no-new-privileges)
run=("${locked[@]}" -v "$CERTS/ca.crt:/ca.crt:ro" -e SSL_CERT_FILE=/ca.crt --env-file "$work/logins.env")

"${compose[@]}" up -d --wait --quiet-pull
docker run --rm "${run[@]}" \
  -e "MAKTAB_OWNER_DATABASE_URL=postgresql://test_owner:test-owner-password@db/maktab?sslmode=require" \
  "$image" migrate > "$work/out" 2>&1 || {
  tally "could not connect as the owner" UnknownIssuer "not valid for name" "did not finish" \
    "nothing was changed" "another migration is running" < "$work/out" >&2
  fail "the migration failed"
}
"${compose[@]}" exec -T db psql -v ON_ERROR_STOP=1 -v "region=$MAKTAB_TEST_REGION" -U postgres -d maktab -q \
  < "$here/login-seed.sql"

# --- the issuer
MAKTAB_OIDC_CLIENT_SECRET="$(openssl rand -hex 32)"
export MAKTAB_OIDC_CLIENT_SECRET
ISSUER_SECRET="$MAKTAB_OIDC_CLIENT_SECRET" docker run -d --name maktab-login-issuer "${locked[@]}" \
  --user 65532:65532 -p 127.0.0.1:8443:443 \
  -v "$here/login-issuer.ts:/issuer/login-issuer.ts:ro" \
  -v "$CERTS/issuer.key:/tls/issuer.key:ro" -v "$CERTS/issuer.crt:/tls/issuer.crt:ro" \
  -e "ISSUER_CLIENT=$client" -e "ISSUER_OTHER_CLIENT=$other_client" -e ISSUER_SECRET \
  -e "ISSUER_REDIRECT=https://$host/v1/live/callback" \
  "$node_image" node --experimental-strip-types /issuer/login-issuer.ts >/dev/null
curl -fsS --retry 20 --retry-delay 1 --retry-all-errors --max-time 10 --cacert "$CERTS/ca.crt" \
  --connect-to "$issuer:443:127.0.0.1:8443" "https://$issuer/.well-known/openid-configuration" >/dev/null
address="$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' maktab-login-issuer)"
[ -n "$address" ] || fail "the issuer has no address"

# --- the server. Its name for the issuer is fixed, so it never asks a name server for the real one.
mkdir -p "$work/checkpoints/revocations" "$work/checkpoints/identity-revocations"
chmod -R 777 "$work/checkpoints"
MAKTAB_SESSION_KEY="$(openssl rand -base64 32)"
MAKTAB_LIVE_KEY="$(openssl rand -base64 32)"
export MAKTAB_SESSION_KEY MAKTAB_LIVE_KEY
settings=("${run[@]}" --add-host "$issuer:$address"
  -e MAKTAB_ENVIRONMENT=qa -e "MAKTAB_REGION=$MAKTAB_TEST_REGION" -e MAKTAB_SHARING=on
  -e "MAKTAB_LIVE_ORIGIN=https://$host" -e MAKTAB_CHECKPOINT_DIR=/checkpoints
  -v "$work/checkpoints:/checkpoints" -v "$pack:/web:ro" -e MAKTAB_WEB_DIR=/web
  -e "MAKTAB_OIDC_CLIENT_ID=$client" -e MAKTAB_OIDC_CLIENT_SECRET
  -e MAKTAB_LIVE_TENANT=10000000-0000-0000-0000-000000000001
  -e MAKTAB_LIVE_WORKSPACE=10000000-0000-0000-0000-000000000002
  -e MAKTAB_LIVE_KEY_ID=10000000-0000-0000-0000-000000000003
  -e MAKTAB_LIVE_KEY -e MAKTAB_SESSION_KEY)
refused() {
  local name="$1" got=0
  timeout 60 docker run --rm "${settings[@]}" -e "$name=$2" "$image" > "$work/out" 2>&1 || got=$?
  [ "$got" = 2 ] || fail "exit code $got for a wrong $name, expected 2"
  grep -qF -- "$name is invalid" "$work/out" || fail "did not refuse $name"
}
refused MAKTAB_OIDC_CLIENT_ID "$other_client"
refused MAKTAB_LIVE_ORIGIN "https://$other.maktab.qa.hamzalabs.dev"
passed "the client or the origin of another region stops the start"

# Its structured log is in memory of this one container, which only the server's account can read,
# and which is gone with the container.
logs=(--tmpfs "/logs:rw,noexec,nosuid,nodev,size=8m,mode=0700,uid=65532,gid=65532" -e MAKTAB_LOG_DIR=/logs)
docker run -d --name maktab-login "${settings[@]}" "${logs[@]}" -p 127.0.0.1:8080:8080 "$image" >/dev/null
curl -fsS --retry 20 --retry-delay 1 --retry-all-errors "$base/livez" >/dev/null
curl -fsS --max-time 30 "$base/readyz" >/dev/null || fail "not ready"
[ "$(docker exec maktab-login stat -c '%a %u:%g' /logs)" = "700 65532:65532" ] || fail "the structured log is not private"

# elsewhere <name to print> <curl arguments...>: refused, without a way to the issuer and without
# a cookie.
elsewhere() {
  local name="$1" got
  shift
  got="$(curl -sS -i -o "$work/out" -w '%{http_code}' --max-time 30 \
    -H "host: $other.maktab.qa.hamzalabs.dev" "$@")" || fail "no answer to a $name"
  [ "$got" = 403 ] || fail "answers a $name of another region with $got"
  ! grep -qiE '^(location|set-cookie):' "$work/out" || fail "begins something with a $name of another region"
}
elsewhere sign-in "$base/v1/live/login"
elsewhere callback "$base/v1/live/callback?code=a&state=b"
elsewhere sign-out -X POST -H "origin: https://$other.maktab.qa.hamzalabs.dev" "$base/v1/live/logout"
elsewhere "sign-out of one session" -X POST -H "origin: https://$other.maktab.qa.hamzalabs.dev" "$base/v1/live/signout"
passed "nobody signs in or out under the host of another region"

MAKTAB_TEST_CERTS="$CERTS" node --test --test-timeout=300000 --experimental-strip-types "$here/login.ts"

docker logs maktab-login > "$private/console" 2>&1
docker exec maktab-login sh -c 'cat /logs/maktab.*.json' > "$private/structured" 2>/dev/null ||
  fail "could not read the structured log"
for log in console structured; do
  [ -s "$private/$log" ] || fail "the $log log is empty"
  for pattern in canary '[?&](code|state)=' cookie eyJ; do
    ! grep -qiE -- "$pattern" "$private/$log" ||
      fail "the $log log has something of a request, which matches $pattern"
  done
  for key in MAKTAB_OIDC_CLIENT_SECRET MAKTAB_SESSION_KEY MAKTAB_LIVE_KEY; do
    ! grep -qF -- "${!key}" "$private/$log" || fail "the $log log has the value of $key"
  done
done
passed "people sign in, edit and sign out in the region, and neither log has anything of them"

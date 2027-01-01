#!/usr/bin/env bash
# Opens the web editor that a regional server hosts, in a real browser: the released image, a
# staged pack for its host, the database in compose.yaml and a proxy with TLS in front.
# Usage: editor.sh <image> <pack> [eu|us]. Needs docker, curl, openssl, node and Playwright's Chromium.
# Runs in CI, and never against a real region.
set -euo pipefail

image="$1"
pack="$(cd "$2" && pwd)"
export MAKTAB_TEST_REGION="${3-eu}"
case "$MAKTAB_TEST_REGION" in
  eu) client=f1f371d7-6894-41f8-b7b9-5e37d1eaa26a; other=us ;;
  us) client=81e568ad-d675-4afd-8a12-6662e0eab529; other=eu ;;
  *) echo "Expected eu or us" >&2; exit 2 ;;
esac
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
export CERTS="$work/certs"
compose=(docker compose -p maktab-editor -f "$here/compose.yaml")
host="$MAKTAB_TEST_REGION.maktab.qa.hamzalabs.dev"
base="http://127.0.0.1:8080"

fail() { echo "FAILED: $*" >&2; exit 1; }
passed() { echo "ok: $*"; }
finish() {
  local code=$?
  if [ "$code" -ne 0 ]; then
    docker logs maktab-editor 2>&1 | tail -n 30 || true
    "${compose[@]}" logs --tail 40 || true
  fi
  docker rm -f maktab-editor >/dev/null 2>&1 || true
  "${compose[@]}" down -v >/dev/null 2>&1 || true
  # The server's account owns what it wrote.
  sudo rm -rf "$work" 2>/dev/null || rm -rf "$work"
}
trap finish EXIT

mkdir "$CERTS"
chmod 755 "$work" "$CERTS"
(
  cd "$CERTS"
  curve=(-newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes)
  openssl req -x509 "${curve[@]}" -days 2 -subj "/CN=Maktab test CA" -keyout ca.key -out ca.crt
  for name in server front; do
    openssl req "${curve[@]}" -subj "/CN=$name" -keyout "$name.key" -out "$name.csr"
    printf 'subjectAltName=DNS:%s\n' "$([ "$name" = front ] && echo "$host" || echo "db,DNS:db-pooler")" > san
    openssl x509 -req -in "$name.csr" -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -sha384 \
      -extfile san -out "$name.crt"
  done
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
run=(--network maktab-editor_default --read-only --cap-drop ALL --security-opt no-new-privileges
  -v "$CERTS/ca.crt:/ca.crt:ro" -e SSL_CERT_FILE=/ca.crt --env-file "$work/logins.env")

"${compose[@]}" up -d --wait --quiet-pull
docker run --rm "${run[@]}" \
  -e "MAKTAB_OWNER_DATABASE_URL=postgresql://test_owner:test-owner-password@db/maktab?sslmode=require" \
  "$image" migrate

MAKTAB_SESSION_KEY="$(openssl rand -base64 32)"
export MAKTAB_SESSION_KEY
node --experimental-strip-types "$here/editor-seed.ts" > "$work/seed.sql"
"${compose[@]}" exec -T db psql -v ON_ERROR_STOP=1 -U postgres -d maktab -q < "$work/seed.sql"

mkdir -p "$work/checkpoints/revocations" "$work/checkpoints/identity-revocations"
chmod -R 777 "$work/checkpoints"

# serve <more arguments>: the exit code and the output of a server that does not start.
settings=("${run[@]}" -e MAKTAB_ENVIRONMENT=qa -e "MAKTAB_REGION=$MAKTAB_TEST_REGION" -e MAKTAB_SHARING=on
  -e "MAKTAB_LIVE_ORIGIN=https://$host" -e MAKTAB_CHECKPOINT_DIR=/checkpoints
  -v "$work/checkpoints:/checkpoints" -v "$pack:/web:ro" -e MAKTAB_WEB_DIR=/web
  -e "MAKTAB_OIDC_CLIENT_ID=$client" -e MAKTAB_OIDC_CLIENT_SECRET=test-oidc-secret
  -e MAKTAB_LIVE_TENANT=10000000-0000-0000-0000-000000000001
  -e MAKTAB_LIVE_WORKSPACE=10000000-0000-0000-0000-000000000002
  -e MAKTAB_LIVE_KEY_ID=10000000-0000-0000-0000-000000000003
  -e "MAKTAB_LIVE_KEY=$(openssl rand -base64 32)" -e MAKTAB_SESSION_KEY)
refused() {
  local why="$1" got=0
  shift
  timeout 60 docker run --rm "${settings[@]}" "$@" "$image" > "$work/out" 2>&1 || got=$?
  [ "$got" = 2 ] || { cat "$work/out" >&2; fail "exit code $got, expected 2"; }
  grep -qF -- "MAKTAB_WEB_DIR $why" "$work/out" || { cat "$work/out" >&2; fail "did not say: $why"; }
}
mkdir "$work/foreign"
sed "s/$host/$other.maktab.qa.hamzalabs.dev/" "$pack/manifest.json" > "$work/foreign/manifest.json"
refused "holds a web editor that was staged for another host" -v "$work/foreign:/foreign:ro" \
  -e MAKTAB_WEB_DIR=/foreign
refused "has no readable manifest.json" -e MAKTAB_WEB_DIR=/checkpoints
# The page is cut off after the name of its manifest.
cp -r "$pack" "$work/short"
sed -i '/maktab-manifest-sha256/q' "$work/short/index.html"
refused "has an index.html that is not the one in its manifest.json" -v "$work/short:/short:ro" \
  -e MAKTAB_WEB_DIR=/short
passed "a pack of another region, a page that is cut off, or no pack stops the start"

docker run -d --name maktab-editor "${settings[@]}" -p 127.0.0.1:8080:8080 "$image" >/dev/null
curl -fsS --retry 20 --retry-delay 1 --retry-all-errors "$base/livez" >/dev/null
curl -fsS --max-time 30 "$base/readyz" >/dev/null || fail "not ready"

code() { curl -s -o /dev/null -w '%{http_code}' --path-as-is "$@"; }
for path in / /manifest.json /assets/x.js /v1/live; do
  [ "$(code "$base$path")" = 403 ] || fail "$path answers on another host"
  [ "$(code -H "host: app.maktab.hamzalabs.dev" "$base$path")" = 403 ] || fail "$path answers the preview's host"
done
[ "$(code -H "host: $host" "$base/")" = 200 ] || fail "the page is not served"
[ "$(code -H "host: $host" "$base/v1/live")" = 401 ] || fail "the API is not served beside the page"
[ "$(code -H "host: $host" "$base/v1/workspaces/x/items")" = 503 ] || fail "a closed route is open"
[ "$(code -H "host: $host" "$base/assets/../manifest.json")" = 404 ] || fail "a path leads out of the assets"
passed "the page and the API share the host of the region, and no other host has them"

MAKTAB_TEST_CERTS="$CERTS" node --test --test-timeout=300000 --experimental-strip-types \
  "$here/editor.ts"

docker logs maktab-editor > "$work/log" 2>&1
! grep -qiE 'canary|/s/|#s/|cookie' "$work/log" || fail "the log has something of a request"
passed "people write one document in the editor of the region, and the log has nothing of it"

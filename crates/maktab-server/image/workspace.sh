#!/usr/bin/env bash
# Writes the workspace that the server image is built from into <directory>: the server, the
# crates it needs, and the locked versions in Cargo.lock next to this file.
# Usage: workspace.sh <directory>
#
# The repository itself has no Cargo.lock on purpose. This one covers these crates only, so
# a change to the web or desktop crates cannot make it stale. A dependency change in the
# crates below, or a new workspace version, does: the image build then stops at `--locked`.
# To renew it, from the repository root:
#
#   dir="$(mktemp -d)"
#   bash crates/maktab-server/image/workspace.sh "$dir"
#   (cd "$dir" && cargo update --workspace)   # without --workspace: also newer versions
#   cp "$dir/Cargo.lock" crates/maktab-server/image/Cargo.lock
set -euo pipefail

crates=(collab crypto protocol server sign-pki sign-service telemetry)

to="$1"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"

mkdir -p "$to/crates"
for crate in "${crates[@]}"; do
  cp -R "$repo/crates/maktab-$crate" "$to/crates/"
done
keep="$(IFS='|'; echo "${crates[*]}")"
# The web-only Kit adapter isn't copied into the server workspace.
awk -v keep="\"crates/maktab-($keep)\"," '
  /^\[/ { skip = ($0 == "[patch.\"https://github.com/Hamza-Labs-Core/Maktab-Kit\"]") }
  skip || (/^ *"crates\// && $0 !~ keep) { next }
  { print }
' \
  "$repo/Cargo.toml" > "$to/Cargo.toml"
cp "$here/Cargo.lock" "$to/Cargo.lock"

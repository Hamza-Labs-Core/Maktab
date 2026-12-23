#!/usr/bin/env bash
# Installs Playwright browsers and their Ubuntu packages on a CI runner.
# A package download sometimes stalls. Stopping npx leaves its apt-get running
# as root, and that process holds the dpkg lock, so a plain retry always fails.
set -euo pipefail
[ $# -gt 0 ] || { echo "usage: $0 <browser>..." >&2; exit 2; }

sudo tee /etc/apt/apt.conf.d/99-ci-network >/dev/null <<'CONF'
Acquire::Retries "3";
Acquire::http::Timeout "30";
Acquire::https::Timeout "30";
DPkg::Lock::Timeout "120";
CONF

install() { timeout --kill-after=15s 6m npx playwright install --with-deps "$@"; }

install "$@" && exit 0
echo "::warning::Browser installation failed or timed out. Retrying once."
# Ask first, so that dpkg can finish the package it is writing.
sudo pkill -TERM -x apt-get || true
for _ in $(seq 30); do
  pgrep -x 'apt-get|dpkg' >/dev/null || break
  sleep 1
done
sudo pkill -KILL -x apt-get || true
sudo dpkg --configure -a
install "$@"

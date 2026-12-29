#!/usr/bin/env bash
# The Share Extension must have no engine and no part of the core in it. The same search has to
# find them in the app, or it would prove nothing.
#   check_share_extension.sh <Maktab.app>
set -euo pipefail

app="$1"
names='mk_acquire|mk_release|uniffi|maktab_mobile|wathaeq|nosos|jadawel|shara2e7|rosoom'

symbols() {
  find "$1" -type f ! -path "$2" | while read -r file; do
    if file -b "$file" | grep -q Mach-O; then nm "$file" 2>/dev/null || true; fi
  done
}

extension="$app/PlugIns/MaktabShareExtension.appex"
test -f "$extension/MaktabShareExtension"
all="$(symbols "$extension" '-' | wc -l)"
found="$(symbols "$extension" '-' | grep -ciE "$names" || true)"
control="$(symbols "$app" "$extension/*" | grep -ciE "$names" || true)"
echo "Extension: $all symbols, $found of the core. App: $control of the core."
du -sh "$extension" "$app"
test "$all" -gt 100
test "$found" -eq 0
test "$control" -gt 100

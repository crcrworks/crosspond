#!/bin/bash
# Report where this checkout's build artifacts go, by category.
#
#   scripts/disk-usage.sh
#
# Sizes are KiB (du -sk) plus a human-readable column. Categories match the
# numbers in docs/BUILD.md ("Build disk usage"); the measurement works with
# stock Cargo and with the machine-local shared-cache Cargo fork (which keeps
# its cache outside the checkout).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

kb() {
  if [ -e "$1" ]; then du -sk "$1" | awk '{print $1}'; else echo 0; fi
}

sum_kb() {
  local total=0 path n
  for path in "$@"; do
    n="$(kb "$path")"
    total=$((total + n))
  done
  echo "$total"
}

human() {
  awk -v kb="$1" 'BEGIN {
    mib = kb / 1024
    if (mib >= 1024) printf "%.2f GiB", mib / 1024
    else printf "%.1f MiB", mib
  }'
}

row() {
  local label="$1" value="$2"
  printf '%-58s %10d KiB  %s\n' "$label" "$value" "$(human "$value")"
}

target_kb="$(kb target)"
debug_kb="$(kb target/debug)"
incremental_kb="$(kb target/debug/incremental)"
release_kb="$(kb target/release)"

row "target/debug/incremental" "$incremental_kb"
row "target/debug (excluding incremental)" "$((debug_kb - incremental_kb))"
row "target/release" "$release_kb"
row "other target profiles/targets" "$((target_kb - debug_kb - release_kb))"
row "target/ total" "$target_kb"

row "apps/zgx/target (desktop workspace)" "$(kb apps/zgx/target)"
row "generated bundles (edge/dist, edge/public, apps/*/dist)" \
  "$(sum_kb edge/dist edge/public apps/landing/dist apps/card-web/dist crates/desktop/helper/dist)"

node_modules_kb=0
while IFS= read -r dir; do
  [ -n "$dir" ] || continue
  node_modules_kb=$((node_modules_kb + $(kb "$dir")))
done < <(find . -path ./target -prune -o -path ./.git -prune -o \
  -name node_modules -type d -prune -print 2>/dev/null)
row "node_modules" "$node_modules_kb"

row "other ignored build dirs (Android, zgx UI)" \
  "$(sum_kb apps/android/build apps/android/.gradle apps/android/.kotlin \
    apps/android/app/build apps/zgx/ui/.zgx crates/desktop/helper/target)"

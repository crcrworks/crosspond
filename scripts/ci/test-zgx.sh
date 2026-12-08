#!/usr/bin/env bash
# The apps/zgx tests CI runs (.github/workflows/zgx-tests.yml), with the known
# failures in scripts/ci/zgx-known-failures.txt let through:
#
#   scripts/ci/test-zgx.sh rust      cargo test --bin zeron-zgx (its unit tests,
#                                    src/plugins/*_tests.rs among them), the
#                                    known ones skipped by exact name
#   scripts/ci/test-zgx.sh tests     cargo test --test '*' (apps/zgx/tests/*.rs,
#                                    the app's integration tests), every binary
#                                    run however others fail (--no-fail-fast),
#                                    the known ones skipped by exact name
#   scripts/ci/test-zgx.sh ui [zgx]  zgx test ui (the Luau UI tests) in
#                                    parallel (scripts/ci/zgx-ui-parallel.py),
#                                    with the zgx CLI given or on PATH; fails on
#                                    any FAIL not listed, and names listed ones
#                                    that pass. ZGX_UI_JOBS sets the workers; a
#                                    ZGX_UI_PARALLEL=0 runs it sequentially, as
#                                    `zgx test ui` does.
#
# The whole Luau suite this runs is about 1 600 tests and tens of minutes: it is
# CI's gate and a PR's, not the loop you work in. Locally, run only what you
# touched, from apps/zgx, with the name filter — a substring of test names only,
# never a file name or path, and a filter that names no test prints
# `0 passed, 0 failed` and exits 0:
#
#   zgx test ui <name filter>
#   zgx test ui "Cloud machine: the rate"   # one test, in under a second
#
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
known="$root/scripts/ci/zgx-known-failures.txt"

listed() { sed -n "s/^$1: //p" "$known"; }

case "${1:-}" in
  rust)
    skips=()
    while IFS= read -r name; do skips+=(--skip "$name"); done < <(listed rust)
    cd "$root/apps/zgx"
    # (`${a[@]+…}`: an empty list under `set -u`, which macOS's bash 3.2
    # calls unbound.)
    exec cargo test --locked --bin zeron-zgx -- --exact ${skips[@]+"${skips[@]}"}
    ;;
  tests)
    skips=()
    while IFS= read -r name; do skips+=(--skip "$name"); done < <(listed tests)
    cd "$root/apps/zgx"
    exec cargo test --locked --no-fail-fast --test '*' -- --exact ${skips[@]+"${skips[@]}"}
    ;;
  ui)
    zgx="${2:-zgx}"
    log="$(mktemp)"
    cd "$root/apps/zgx"
    status=0
    # The files, one per worker, instead of the whole suite one after another:
    # about 12 minutes of `zgx test ui` becomes a couple (zgx-ui-parallel.py
    # explains how; the lines it prints are `zgx test`'s own, which the summary
    # below reads as it reads a plain run's).
    if [ "${ZGX_UI_PARALLEL:-1}" = 0 ]; then
      run=( "$zgx" test ui )
    else
      run=( python3 "$root/scripts/ci/zgx-ui-parallel.py" ui --zgx "$zgx" )
      jobs="${ZGX_UI_JOBS:-}"
      [ -z "$jobs" ] || run+=( -j "$jobs" )
    fi
    "${run[@]}" 2>&1 | tee "$log" | grep -vE '^warning: Luau was built with its asserts' || status=$?
    # `FAIL <name> (<file>)`. A file that took the runner down has no test to
    # blame, so zgx-ui-parallel.py names it instead: `FAIL (file) (<path>)`.
    failed="$(sed -n 's/^FAIL \(.*\) ([^()]*)$/\1/p' "$log" | grep -v '^(file)$' | sort -u || true)"
    crashed="$(sed -n 's/^FAIL (file) (\(.*\))$/\1/p' "$log" | sort -u || true)"
    expected="$(listed luau | sort -u)"
    new="$(comm -23 <(printf '%s\n' "$failed") <(printf '%s\n' "$expected") | sed '/^$/d')"
    # A crashed file is a failure of its own, never a known one.
    new="$(printf '%s\n%s\n' "$new" "$crashed" | sed '/^$/d')"
    fixed="$(comm -13 <(printf '%s\n' "$failed") <(printf '%s\n' "$expected") | sed '/^$/d')"
    ran="$(grep -cE '^(ok|FAIL) ' "$log" || true)"
    crashed_count="$(printf '%s' "$crashed" | grep -c . || true)"
    echo "zgx test ui: $ran tests, $(printf '%s' "$failed" | grep -c . || true) failed, $crashed_count files crashed"
    if [ -n "$fixed" ]; then
      echo "::notice::known zgx UI failures that passed (delete them from scripts/ci/zgx-known-failures.txt):"
      printf '  %s\n' "$fixed"
    fi
    if [ -n "$new" ]; then
      echo "::error::zgx UI tests that failed and aren't known failures:"
      printf '  %s\n' "$new"
      exit 1
    fi
    # Failed for something other than tests (no tests ran, a crash).
    if [ "$ran" -eq 0 ] || { [ "$status" -ne 0 ] && [ -z "$failed$crashed" ]; }; then
      echo "::error::zgx test ui exited $status with no test failures to show for it"
      exit 1
    fi
    ;;
  *)
    echo "usage: $0 rust | tests | ui [zgx]" >&2
    exit 2
    ;;
esac

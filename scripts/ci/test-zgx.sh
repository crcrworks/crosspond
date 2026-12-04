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
#   scripts/ci/test-zgx.sh ui [zgx]  zgx test ui (the Luau UI tests), with the
#                                    zgx CLI given or on PATH; retries each unlisted
#                                    FAIL alone once, and when ZGX_BASELINE_REF is a
#                                    commit hash lets through one failing there too
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
known="$root/scripts/ci/zgx-known-failures.txt"

listed() { sed -n "s/^$1: //p" "$known"; }

# Whether one `zgx test ui` log says a test passed or failed. The name is data,
# not a pattern: several names hold regex or shell characters, and parentheses of
# their own.
test_outcome() {
  python3 - "$1" "$2" <<'PYEOF'
import sys

path, name = sys.argv[1], sys.argv[2]
outcome = "absent"
try:
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            line = raw.rstrip("\n")
            if line.startswith("FAIL " + name + " ("):
                outcome = "failed"
                break
            if line.startswith("ok   " + name + " ("):
                outcome = "passed"
except OSError:
    pass
print(outcome)
PYEOF
}

zgx_pin() {
  sed -n 's/^zgx = .*rev = "\([0-9a-f]*\)".*/\1/p' "$1/apps/zgx/Cargo.toml" | head -1
}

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
    baseline="${ZGX_BASELINE_REF:-}"
    log="$(mktemp)"
    baseline_tree=""
    cleanup_baseline() {
      if [ -n "$baseline_tree" ]; then
        git -C "$root" worktree remove --force "$baseline_tree" >/dev/null 2>&1 || true
      fi
    }
    trap cleanup_baseline EXIT
    cd "$root/apps/zgx"
    status=0
    "$zgx" test ui 2>&1 | tee "$log" | grep -vE '^warning: Luau was built with its asserts' || status=$?
    # `FAIL <name> (<file>)`
    failed="$(sed -n 's/^FAIL \(.*\) ([^()]*)$/\1/p' "$log" | sort -u)"
    expected="$(listed luau | sort -u)"
    new="$(comm -23 <(printf '%s\n' "$failed") <(printf '%s\n' "$expected") | sed '/^$/d')"
    fixed="$(comm -13 <(printf '%s\n' "$failed") <(printf '%s\n' "$expected") | sed '/^$/d')"
    ran="$(grep -cE '^(ok|FAIL) ' "$log" || true)"
    echo "zgx test ui: $ran tests, $(printf '%s' "$failed" | grep -c . || true) failed"

    # A full run mounts hundreds of app instances one after another. Retry each
    # unlisted failure alone once: a test that then passes did not fail because
    # of this change deterministically, but because of full-run interference or
    # timing. It is still reported, so the noise stays visible.
    retry_passed=""
    still=""
    if [ -n "$new" ]; then
      while IFS= read -r name; do
        [ -n "$name" ] || continue
        one="$(mktemp)"
        set +e
        (cd "$root/apps/zgx" && "$zgx" test ui "$name" >"$one" 2>&1)
        set -e
        outcome="$(test_outcome "$one" "$name")"
        if [ "$outcome" = passed ]; then
          retry_passed="${retry_passed}${name}
"
        else
          still="${still}${name}
"
        fi
        rm -f "$one"
      done <<EOF
$new
EOF
    fi
    new="$(printf '%s' "$still" | sed '/^$/d')"

    # On a pull request or merge group, compare failures which still reproduce
    # alone with the target branch. A failure already present there is not this
    # change's regression; main runs pass no baseline and therefore stay strict.
    preexisting=""
    if [ -n "$baseline" ]; then
      case "$baseline" in
        *[!0-9a-fA-F]*|'')
          echo "::warning::zgx UI baseline is not a commit hash; failures stay strict"
          baseline=""
          ;;
      esac
    fi
    if [ -n "$new" ] && [ -n "$baseline" ]; then
      if ! git -C "$root" rev-parse --verify --quiet "$baseline^{commit}" >/dev/null; then
        git -C "$root" fetch --no-tags --depth=1 origin "$baseline" >/dev/null 2>&1 || true
      fi
      if git -C "$root" rev-parse --verify --quiet "$baseline^{commit}" >/dev/null; then
        baseline_tree="$(mktemp -d "${TMPDIR:-/tmp}/zgx-baseline.XXXXXX")"
        rmdir "$baseline_tree"
        if git -C "$root" worktree add --detach "$baseline_tree" "$baseline" >/dev/null 2>&1; then
          remaining=""
          current_pin="$(zgx_pin "$root")"
          baseline_pin="$(zgx_pin "$baseline_tree")"
          if [ -z "$current_pin" ] || [ -z "$baseline_pin" ] || [ "$current_pin" != "$baseline_pin" ]; then
            echo "::warning::zgx UI baseline uses another or an unknown zgx rev; failures stay strict"
          else
            while IFS= read -r name; do
              [ -n "$name" ] || continue
              one="$(mktemp)"
              set +e
              (cd "$baseline_tree/apps/zgx" && "$zgx" test ui "$name" >"$one" 2>&1)
              set -e
              outcome="$(test_outcome "$one" "$name")"
              if [ "$outcome" = failed ]; then
                preexisting="${preexisting}${name}
"
              else
                remaining="${remaining}${name}
"
              fi
              rm -f "$one"
            done <<EOF
$new
EOF
          fi
          new="$(printf '%s' "$remaining" | sed '/^$/d')"
        else
          echo "::warning::could not check out zgx UI baseline $baseline; failures stay strict"
        fi
        cleanup_baseline
        baseline_tree=""
      else
        echo "::warning::zgx UI baseline $baseline is not available; failures stay strict"
      fi
    fi

    if [ -n "$fixed" ]; then
      echo "::notice::known zgx UI failures that passed (delete them from scripts/ci/zgx-known-failures.txt):"
      printf '%s\n' "$fixed" | sed 's/^/  /'
    fi
    if [ -n "$retry_passed" ]; then
      echo "::notice::zgx UI failures that passed when run alone (full-run interference or flake):"
      printf '%s' "$retry_passed" | sed 's/^/  /'
    fi
    if [ -n "$preexisting" ]; then
      echo "::notice::zgx UI failures also present at baseline $baseline (not introduced by this change):"
      printf '%s' "$preexisting" | sed 's/^/  /'
    fi
    if [ -n "$new" ]; then
      echo "::error::zgx UI tests that failed and aren't known or baseline failures:"
      printf '%s\n' "$new" | sed 's/^/  /'
      exit 1
    fi
    # Failed for something other than tests (no tests ran, a crash).
    if [ "$ran" -eq 0 ] || { [ "$status" -ne 0 ] && [ -z "$failed" ]; }; then
      echo "::error::zgx test ui exited $status with no test failures to show for it"
      exit 1
    fi
    ;;
  *)
    echo "usage: $0 rust | tests | ui [zgx]" >&2
    exit 2
    ;;
esac

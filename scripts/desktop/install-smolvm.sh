#!/bin/sh
# Fetch and verify smolvm, the GUI machines' runtime (issue #412).
#
# **The engine does this itself now** (issue #474): the first `desktop` call
# that needs a machine downloads the same pinned, checksum-verified release
# into `{data dir}/runtime/smolvm-<version>` and installs it, so a clean
# Crosspond needs no script and no `desktop.json` edit. This script is what is
# left for a person who wants a copy of their own, on a machine whose network
# the app cannot reach, or in a CI job.
#
# smolvm is an **external runtime**, not something Crosspond bundles. Two
# reasons, both of them the issue's:
#
# 1. **Licence.** smolvm is Apache-2.0, but the `libkrunfw` beside it carries a
#    Linux kernel under GPL-2.0 (and the library under LGPL-2.1). Crosspond is
#    MIT, so the distribution duty stays with smolvm's own release: this script
#    downloads *their* archive, checks *their* checksums, and runs the result.
#    Nothing of it is copied into a Crosspond package.
# 2. **Signing.** A `.dylib` inside an app bundle means hardened-runtime and
#    entitlement work on every macOS release. Run from the person's own folder,
#    it is an ordinary downloaded program.
#
# The version is pinned here, not "latest": a machine's behaviour (and the
# startup flags the supervisor passes) is tested against one release.
set -eu
VERSION=${SMOLVM_VERSION:-1.40.4}
base=${SMOLVM_DIR:-"$HOME/.zeron/runtime/smolvm-$VERSION"}
root=$(cd "$(dirname "$0")/../.." && pwd)

os=$(uname -s)
arch=$(uname -m)
case "$os-$arch" in
  Darwin-arm64) asset="smolvm-$VERSION-darwin-arm64.tar.gz" ;;
  Linux-aarch64 | Linux-arm64) asset="smolvm-$VERSION-linux-arm64.tar.gz" ;;
  Linux-x86_64) asset="smolvm-$VERSION-linux-x86_64.tar.gz" ;;
  *)
    echo "smolvm $VERSION has no archive for $os-$arch (macOS intel and Windows are not" >&2
    echo "supported by this engine's GUI machines; see docs/design/desktop-mapless.md)" >&2
    exit 1
    ;;
esac
url="https://github.com/smol-machines/smolvm/releases/download/v$VERSION"
if [ -x "$base/smolvm" ] && [ -f "$base/checksums.txt" ]; then
  echo "smolvm $VERSION is already installed at $base"
  "$base/smolvm" --version 2>/dev/null || true
  exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
echo "downloading smolvm $VERSION ($asset)"
curl -fsSL -o "$work/$asset" "$url/$asset"
curl -fsSL -o "$work/checksums.sha256" "$url/checksums.sha256"

cd "$work"
# The release's own checksums: a whole-archive check, then each file's.
if ! grep -E "  $asset\$" checksums.sha256 >/dev/null 2>&1; then
  echo "the release's checksums do not list $asset" >&2
  exit 1
fi
shasum -a 256 -c <(grep -E "  $asset\$" checksums.sha256) 2>/dev/null \
  || sha256sum -c <(grep -E "  $asset\$" checksums.sha256)

mkdir -p "$base"
tar -xzf "$asset" -C "$work"
# The archive holds one directory named after the release.
inner=$(find "$work" -maxdepth 1 -type d -name "smolvm-$VERSION-*" | head -1)
[ -n "$inner" ] || { echo "the archive has no smolvm-$VERSION-* directory" >&2; exit 1; }
cp -R "$inner"/. "$base"/
cp checksums.sha256 "$base/checksums.txt" 2>/dev/null || true
chmod +x "$base/smolvm" "$base/smolvm-bin"
echo "smolvm $VERSION installed at $base"

# Prove the install: an ephemeral machine runs one command. This is the only
# step that needs the network, and it is why the first `desktop` call is fast.
"$base/smolvm" machine run --image alpine -- echo "smolvm $VERSION works" 2>&1 | tail -2 || {
  echo "smolvm installed but could not start a machine: see its own output above" >&2
  exit 1
}

cat <<NOTE

A Crosspond engine on this machine finds a runtime by itself, and rescues no
`desktop.json` edit for it: what it fetches it keeps under its data dir. This
copy is what an explicit setting names, and the whole setting is:

  {"smolvm": "$base/smolvm"}

(point at it only to override the engine's own — a local build, or a machine
with no network). Then build the OS floor once (scripts/desktop/build-image.sh)
and the operation helper (scripts/desktop/build-helper.sh). Nothing else is
manual.
NOTE

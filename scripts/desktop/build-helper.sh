#!/bin/sh
# Build Crosspond's AT-SPI2 operation helper for the GUI machine (issue #412).
#
# The helper runs *inside* a Linux arm64 machine, injected at start over a
# read-only share rather than baked into the base image. It is static musl, so
# the guest needs nothing installed for it: not glibc, not a Rust toolchain.
#
# The linker is the `rust-lld` that ships with the host toolchain: linking a
# musl target on macOS with the host's `cc` fails (`ld` does not know `-Bstatic`
# or `--eh-frame-hdr`), and `zig cc` produces a duplicate `_start` against the
# musl self-contained crt objects.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-"$root/crates/desktop/helper/dist"}
target=${TARGET:-aarch64-unknown-linux-musl}
host=$(rustc -vV | sed -n 's/^host: //p')
lld=$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld
if [ ! -x "$lld" ]; then
  echo "no rust-lld at $lld: install the toolchain's llvm-tools component" >&2
  exit 1
fi
rustup target add "$target" >/dev/null 2>&1 || true
mkdir -p "$out"
cd "$root/crates/desktop/helper"
var=$(printf '%s' "CARGO_TARGET_$(printf '%s' "$target" | tr a-z- A-Z_)_LINKER")
env "$var=$lld" cargo build --release --target "$target"
built="target/$target/release/zeron-atspi-helper"
if [ ! -x "$built" ]; then
  echo "the build produced no $built" >&2
  exit 1
fi
cp "$built" "$out/zeron-atspi-helper"
chmod 755 "$out/zeron-atspi-helper"
echo "helper: $out/zeron-atspi-helper ($(wc -c < "$out/zeron-atspi-helper") bytes)"

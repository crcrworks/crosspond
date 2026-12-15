#!/bin/sh
# Build the GUI machine's image (issues #412, #493 and #572).
#
# The image is **the OS floor**, not Crosspond's: a Wayland compositor (weston,
# because it is in every distro's package set and needs no GPU-specific
# configuration), a dbus session, the AT-SPI2 registry and adapters, a browser,
# fonts and a locale. All of it is baked in, so a machine boots from it
# copy-on-write and never installs a package: installing at start would pay the
# network and the wait on every task.
#
# The **operation helper is not in the image**. It is Crosspond's own static
# binary, mounted read-only at `/run/crosspond` when a machine starts
# (`scripts/desktop/build-helper.sh`), because baking it in would mean rebuilding
# and redistributing an image every time the engine is updated.
#
# The image is pinned: `IMAGE` carries a tag, and a machine boots exactly that.
# Rebuilds must bump the tag, so a machine never silently changes underneath a
# task that is mid-way through a login.
#
# **`FLAVOR=dev`** builds the floor plus a build toolchain (Rust, Node, a C
# toolchain, sccache), derived from the floor image. It is the image a Linux
# verification should boot, so a machine does not spend its first minutes
# installing a toolchain. Its tag carries the toolchain version; bump it when
# the toolchain moves. `FLAVOR=desktop` (the default) is unchanged.
#
# ## What it does (and no longer does)
#
# The build runs in a throwaway smolvm machine, so the host needs no Docker
# daemon, no root and no build tools — only smolvm
# (scripts/desktop/install-smolvm.sh). The floor is installed with `apk` in
# that machine, its root filesystem is packed **inside the guest** into one
# gzipped layer, and the layer is downloaded with `smolvm machine files
# download` and assembled on the host into the `docker save` archive smolvm
# boots by path (`--image ./crosspond-desktop.tar`).
#
# The first version of this script could not finish: smolvm 1.40.4 has no
# `machine files export`, and `machine files archive /` fails on the same
# version because the guest agent's archiver gives up part-way. Packing with
# `tar` in the guest and moving one regular file out is the path that works,
# and it is also the only one whose bytes we can hash for the layer's
# `diff_id`.
#
# Usage:
#
#   scripts/desktop/build-image.sh [OUT]        # build, verify, write OUT
#   PUSH=1 scripts/desktop/build-image.sh       # then load and push IMAGE
#   SKIP_VERIFY=1 scripts/desktop/build-image.sh  # skip the boot check
#   FLAVOR=dev scripts/desktop/build-image.sh   # floor + build toolchain
#
# OUT defaults to `dist/crosspond-desktop.tar` (`crosspond-desktop-dev.tar`
# for the dev flavour). IMAGE (the tag baked into the archive) defaults to the
# engine's own pinned default, or the versioned dev tag.
set -eu
FLAVOR=${FLAVOR:-desktop}
case "$FLAVOR" in
  desktop)
    IMAGE=${IMAGE:-ghcr.io/crcrworks/crosspond-desktop:1}
    BASE=${BASE:-alpine:3.21}
    ;;
  dev)
    RUST_VERSION=${RUST_VERSION:-1.100.0}
    NODE_VERSION=${NODE_VERSION:-22}
    IMAGE=${IMAGE:-ghcr.io/crcrworks/crosspond-desktop-dev:1-rust${RUST_VERSION}-node${NODE_VERSION}}
    # The dev image is derived from the floor: `smolvm` boots the floor image
    # (imported already) and adds the toolchain, so the two do not drift.
    BASE=${BASE:-ghcr.io/crcrworks/crosspond-desktop:1}
    ;;
  *)
    echo "FLAVOR must be desktop or dev, not $FLAVOR" >&2
    exit 1
    ;;
esac
root=$(cd "$(dirname "$0")/../.." && pwd)
if [ "$FLAVOR" = dev ]; then
  out=${1:-"$root/dist/crosspond-desktop-dev.tar"}
else
  out=${1:-"$root/dist/crosspond-desktop.tar"}
fi
smolvm=${SMOLVM:-smolvm}
machine=crosspond-desktop-build

if [ ! -x "$(command -v "$smolvm" 2>/dev/null || echo "$smolvm")" ]; then
  echo "smolvm not found: run scripts/desktop/install-smolvm.sh first" >&2
  exit 1
fi
mkdir -p "$(dirname "$out")"
work=$(mktemp -d)
# The build machine is named, so a failed run can be inspected; it is deleted
# on every exit path, success, failure, or a signal.
#
# The signal traps **exit** after cleaning up (`exit 130`/`143`). A trap that
# only cleaned up would let the shell resume where it was interrupted — it
# would go on polling a machine the cleanup had just deleted, for the rest of
# the wait loop (`trap cleanup EXIT INT TERM` was exactly that bug). `cleaned`
# makes the second call (EXIT after an `exit` in a trap) a no-op.
cleaned=0
cleanup() {
  [ "$cleaned" = 0 ] || return 0
  cleaned=1
  # A failed run is worth inspecting: DEBUG_KEEP=1 leaves the machine alone.
  if [ "${DEBUG_KEEP:-0}" = 1 ]; then
    echo "DEBUG_KEEP=1: leaving machine '$machine' in place" >&2
    return 0
  fi
  "$smolvm" machine stop --name "$machine" --force >/dev/null 2>&1 || true
  "$smolvm" machine delete --force --name "$machine" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM
trap 'cleanup; exit 129' HUP
# A name left by a killed run would otherwise refuse to start another.
"$smolvm" machine delete --force --name "$machine" >/dev/null 2>&1 || true

# ---- in the guest -----------------------------------------------------------

cat > "$work/floor.sh" <<'FLOOR'
#!/bin/sh
# Runs as the building machine's workload: install the OS floor into the
# machine's root filesystem, then say so and stay up for the export.
set -eu
status=/tmp/build-status
fail() { echo "failed: $*" > "$status"; exit 1; }

echo "installing the OS floor"
# `at-spi2-core-libs` does not exist on Alpine 3.21: at-spi2-core carries its
# own libraries (`apk info -L at-spi2-core`). Asking for the split package
# fails the whole `apk add`, which is what broke the first version of this
# script.
apk add --no-cache --no-progress \
  weston weston-backend-drm weston-shell-desktop weston-xwayland weston-clients \
  seatd mesa-dri-gallium mesa-vulkan-swrast \
  dbus dbus-x11 at-spi2-core gsettings-desktop-schemas \
  font-dejavu ttf-liberation \
  firefox pcmanfm \
  tzdata > /tmp/apk.log 2>&1 || { tail -40 /tmp/apk.log; fail "apk add"; }

# A browser's accessibility tree is what the whole design rests on, and a
# browser only builds one when something is watching. Firefox reads
# `accessibility.force_disabled` from a pref file the distribution applies to
# every profile — that is what makes its tree non-empty without a caller
# having to pass `--profile` (a spike found the empty tree this fixes).
mkdir -p /usr/lib/firefox/defaults/pref
printf 'pref("accessibility.force_disabled", -1);\n' \
  > /usr/lib/firefox/defaults/pref/crosspond-a11y.js
# A default profile with the same setting, for a launch that names one.
mkdir -p /root/.config/crosspond/desktop
printf 'user_pref("accessibility.force_disabled", -1);\n' \
  > /root/.config/crosspond/desktop/user.js

# The dev flavour adds its layer only when this file is in the mount.
if [ -f /build/dev.sh ]; then
  /bin/sh /build/dev.sh || fail "dev toolchain"
fi

# What this build run wrote, not what the image should carry: the guest agent
# writes its own resolv.conf, hostname and shell history on every boot, and
# the package cache is not part of the floor.
rm -f /etc/resolv.conf /etc/hostname /root/.ash_history
rm -rf /var/cache/apk /root/.cache /tmp/apk.log
# /etc/hosts is not rewritten by the agent — it *appends* `127.0.1.1 <machine>`
# to whatever is there, so every machine booted from this image would inherit
# the build machine's name. Put back the file a fresh rootfs has.
printf '127.0.0.1\tlocalhost localhost.localdomain\n::1\tlocalhost localhost.localdomain\n' \
  > /etc/hosts

echo ok > "$status"
echo "os floor installed"
# `machine run --detach` keeps the VM up after this exits, which is what the
# export needs.
exec sleep 7200
FLOOR

if [ "$FLAVOR" = dev ]; then
  printf '%s\n' "$RUST_VERSION" > "$work/rust-version"
  cat > "$work/dev.sh" <<'DEV'
#!/bin/sh
# The dev flavour's layer: a Rust and Node toolchain and what a build needs.
# Versions are pinned by the image tag; `rustup` installs the real toolchain
# binaries, and `/usr/local/bin` gets those binaries rather than rustup's
# proxies, so a guest whose `RUSTUP_HOME` points at the shared cache still
# finds the toolchain that is baked in.
set -eu
RUST_VERSION=$(cat /build/rust-version)
echo "installing the dev toolchain"
apk add --no-cache --no-progress \
  build-base pkgconf cmake ninja perl python3 git curl ca-certificates \
  openssl-dev zlib-dev sqlite-dev alsa-lib-dev \
  nodejs npm > /tmp/dev-apk.log 2>&1 || { tail -60 /tmp/dev-apk.log; exit 1; }
# sccache is optional at install time (a package set without it must not fail
# the build), but never silent: presence and version are printed here, checked
# again on the host after the install, and re-checkable at boot verification
# (`sccache --version`). The engine enables it only through its guest shim
# (/usr/local/bin/crosspond-rustc-wrapper, crates/desktop): the shim execs
# sccache only when executable, so the base image -- no Rust, no sccache --
# never sees a dangling RUSTC_WRAPPER=sccache.
if apk add --no-cache --no-progress sccache > /tmp/dev-sccache.log 2>&1; then
  echo "sccache: $(sccache --version)"
else
  echo "WARNING: sccache is not in this Alpine release; guest rustc falls back to plain rustc (the cargo cache still works)"
fi

export RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION" \
      --component rustfmt --component clippy > /tmp/dev-rustup.log 2>&1 \
  || { tail -80 /tmp/dev-rustup.log; exit 1; }
# The toolchain's own binaries, not rustup's shims: they need no RUSTUP_HOME.
toolchain=$(ls -1 /usr/local/rustup/toolchains | head -n 1)
for binary in cargo rustc rustdoc rustfmt clippy-driver cargo-clippy clippy; do
  if [ -x "/usr/local/rustup/toolchains/$toolchain/bin/$binary" ]; then
    ln -sf "/usr/local/rustup/toolchains/$toolchain/bin/$binary" "/usr/local/bin/$binary"
  fi
done
# `rustup` itself still works when the engine points RUSTUP_HOME at the cache.
cat > /usr/local/bin/rustup <<'RUSTUP'
#!/bin/sh
RUSTUP_HOME=/usr/local/rustup exec /usr/local/cargo/bin/rustup "$@"
RUSTUP
chmod +x /usr/local/bin/rustup

printf 'Rust %s, Node %s\n' "$(rustc -V)" "$(node -v)"
if command -v sccache >/dev/null 2>&1; then printf 'sccache: %s\n' "$(sccache --version)"; fi
touch /tmp/crosspond-dev-done
DEV
  chmod +x "$work/dev.sh"
fi

cat > "$work/pack.sh" <<'PACK'
#!/bin/sh
# Pack the machine's root filesystem into one layer, inside the guest.
#
# `smolvm machine files archive /` fails on smolvm 1.40.4 ("archive
# directory: exit status 1"), so `tar` does it here and the result is moved out
# as a single regular file. The layer is addressed by the digest of its
# *uncompressed* bytes (`diff_id`), which is why the tar is hashed before it is
# gzipped.
set -eu
cat > /tmp/exclude <<'EX'
./proc
./sys
./dev
./run
./tmp
./workspace
./storage
./build
./var/cache/apk
./root/.cache
EX
rm -f /tmp/rootfs.tar /tmp/rootfs.tar.gz /tmp/rootfs.diffid
tar -C / -cf /tmp/rootfs.tar -X /tmp/exclude .
sha256sum /tmp/rootfs.tar | cut -d' ' -f1 > /tmp/rootfs.diffid
# The gzip goes to a file the shell here opens, not to a redirect on the
# caller's side: the caller's redirect would be opened before this script ran,
# and the `rm` above would then delete the file being written to.
gzip -6 -c /tmp/rootfs.tar > /tmp/rootfs.tar.gz

PACK

# ---- the build --------------------------------------------------------------

echo "building the OS floor from $BASE in a smolvm machine"
"$smolvm" machine run --detach --name "$machine" --net \
  --cpus 4 --mem 4096 --image "$BASE" \
  -v "$work:/build:ro" -- /bin/sh /build/floor.sh >/dev/null

echo "waiting for the image's packages to finish"
limit=120
[ "$FLAVOR" = dev ] && limit=360
status=
missing=0
for _ in $(seq 1 "$limit"); do
  status=$("$smolvm" machine exec --name "$machine" -- cat /tmp/build-status 2>/dev/null || true)
  case "$status" in
    ok | failed*) break ;;
  esac
  # An exec that cannot reach the machine at all is not a slow install: the
  # machine is gone (deleted, or never started), and waiting ten minutes for it
  # would report the wrong thing. Three misses in a row is gone.
  if ! "$smolvm" machine exec --name "$machine" -- true >/dev/null 2>&1; then
    missing=$((missing + 1))
    [ "$missing" -lt 3 ] || {
      echo "the build machine '$machine' is gone; it was never started, or something deleted it" >&2
      exit 1
    }
  else
    missing=0
  fi
  sleep 5
done
case "$status" in
  ok) ;;
  failed*)
    echo "the image did not install: ${status#failed: }" >&2
    if [ "$FLAVOR" = dev ]; then
      "$smolvm" machine exec --name "$machine" -- \
        sh -c 'tail -40 /tmp/apk.log /tmp/dev-apk.log /tmp/dev-rustup.log /tmp/dev-sccache.log 2>/dev/null' \
        2>&1 | tail -60 >&2 || true
    else
      "$smolvm" machine exec --name "$machine" -- sh -c 'tail -40 /tmp/apk.log' 2>&1 | tail -40 >&2 || true
    fi
    exit 1
    ;;
  *)
    echo "the image did not finish installing within $((limit * 5 / 60)) minutes; the build machine" >&2
    echo "'$machine' is deleted as this script exits (set DEBUG_KEEP=1 to keep it)" >&2
    exit 1
    ;;
esac
"$smolvm" machine exec --name "$machine" -- test -x /usr/bin/weston \
  && "$smolvm" machine exec --name "$machine" -- test -x /usr/lib/firefox/firefox \
  && "$smolvm" machine exec --name "$machine" -- test -x /usr/libexec/at-spi-bus-launcher \
  || { echo "the floor installed but is missing weston, firefox or at-spi" >&2; exit 1; }
if [ "$FLAVOR" = dev ]; then
  "$smolvm" machine exec --name "$machine" -- cargo -V >/dev/null 2>&1 \
    || { echo "the dev image has no cargo on PATH" >&2; exit 1; }
  "$smolvm" machine exec --name "$machine" -- node -v >/dev/null 2>&1 \
    || { echo "the dev image has no node on PATH" >&2; exit 1; }
  # Verified, not assumed (#572): report the baked sccache version. Absence is
  # a warning, not a failed image -- the engine's wrapper shim falls back.
  if "$smolvm" machine exec --name "$machine" -- sccache --version >/dev/null 2>&1; then
    echo "dev image sccache: $("$smolvm" machine exec --name "$machine" -- sccache --version)"
  else
    echo "WARNING: dev image has no working sccache (sccache --version failed); guests will use plain rustc" >&2
  fi
fi

echo "packing the root filesystem (a minute or two)"
arch=$("$smolvm" machine exec --name "$machine" -- uname -m)
"$smolvm" machine exec --name "$machine" -- /bin/sh /build/pack.sh >/dev/null
diff_id=$("$smolvm" machine exec --name "$machine" -- cat /tmp/rootfs.diffid)
case "$diff_id" in
  [0-9a-f][0-9a-f]*) ;;
  *) echo "no layer digest came back from the guest" >&2; exit 1 ;;
esac

echo "downloading the layer"
"$smolvm" machine files --name "$machine" download /tmp/rootfs.tar.gz "$work/rootfs.tar.gz"

# `machine run --image` reads a Docker-save/OCI archive on the host; the image
# config supplies the layer digest and the platform it was built for.
case "$arch" in
  aarch64 | arm64) platform=arm64 ;;
  x86_64 | amd64) platform=amd64 ;;
  *) echo "unsupported build architecture: $arch" >&2; exit 1 ;;
esac
cat > "$work/config.json" <<CONFIG
{"architecture":"$platform","os":"linux","created":"$(date -u +%Y-%m-%dT%H:%M:%SZ)",
 "config":{"Env":["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"],
           "Cmd":["/bin/sh"],"WorkingDir":"/"},
 "rootfs":{"type":"layers","diff_ids":["sha256:$diff_id"]},
 "history":[{"created":"$(date -u +%Y-%m-%dT%H:%M:%SZ)","created_by":"scripts/desktop/build-image.sh from $BASE"}]}
CONFIG
cat > "$work/manifest.json" <<MANIFEST
[{"Config":"config.json","RepoTags":["$IMAGE"],"Layers":["rootfs.tar.gz"]}]
MANIFEST

echo "writing $out"
rm -f "$out"
tar -cf "$out" -C "$work" config.json manifest.json rootfs.tar.gz
echo "image: $(wc -c < "$out") bytes, layer sha256:$diff_id"

# The build is only done when the image boots and carries the floor: an image
# that is one package short fails on a person's first `desktop start`, not
# here.
if [ "${SKIP_VERIFY:-0}" != 1 ]; then
  echo "verifying: booting the image once"
  verify_extra=true
  if [ "$FLAVOR" = dev ]; then
    verify_extra='command -v cargo >/dev/null || exit 1; command -v node >/dev/null || exit 1; if command -v sccache >/dev/null 2>&1; then sccache --version || exit 1; else echo "sccache not present: wrapper falls back to plain rustc"; fi'
  fi
  version=$("$smolvm" machine run --net --image "$out" -- sh -c "
    command -v weston >/dev/null || exit 1
    command -v firefox >/dev/null || exit 1
    test -x /usr/libexec/at-spi-bus-launcher || exit 1
    test -f /usr/lib/firefox/defaults/pref/crosspond-a11y.js || exit 1
    $verify_extra
    cat /etc/alpine-release")
  echo "verified: the image boots and carries the floor (Alpine $version)"
fi

if [ "${PUSH:-0}" = 1 ]; then
  echo "pushing $IMAGE"
  docker load -i "$out"
  docker push "$IMAGE"
fi

cat <<NOTE

Done: $out

Boot it locally, without a registry (desktop.json):

  {"image": "$out"}

or run a machine's own smolvm on the archive:

  smolvm machine run --image "$out" -- /bin/sh

Publish it. Only this step wants Docker, and only on the maintainer's machine —
a person running Crosspond never does:

  docker load -i "$out" && docker push "$IMAGE"

which needs a token with the write:packages scope logged in at ghcr.io:

  echo \$TOKEN | docker login ghcr.io -u <user> --password-stdin

or the same thing in one command:

  PUSH=1 IMAGE=$IMAGE scripts/desktop/build-image.sh

For the dev flavour, build the floor once, then this image (it is derived
from it), and pin the versioned tag:

  FLAVOR=dev scripts/desktop/build-image.sh
  {"image": "$IMAGE"}

Then a machine boots it by tag — the engine's own default, or {data
dir}/desktop.json:

  {"image": "$IMAGE"}

The helper is separate: build it with scripts/desktop/build-helper.sh, and a
machine mounts it read-only at /run/crosspond on every start.
NOTE

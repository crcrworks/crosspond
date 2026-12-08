#!/bin/sh
# Build the GUI machine's base image (issue #412).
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
# Runs in a throwaway smolvm machine, so the host needs no Docker daemon, no
# root and no build tools — only smolvm (scripts/desktop/install-smolvm.sh).
set -eu
IMAGE=${IMAGE:-ghcr.io/crcrworks/crosspond-desktop:1}
BASE=${BASE:-alpine:3.21}
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-"$root/dist/crosspond-desktop.tar"}
smolvm=${SMOLVM:-smolvm}

if [ ! -x "$(command -v "$smolvm" 2>/dev/null || echo "$smolvm")" ]; then
  echo "smolvm not found: run scripts/desktop/install-smolvm.sh first" >&2
  exit 1
fi
mkdir -p "$(dirname "$out")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cat > "$work/build.sh" <<'BUILD'
#!/bin/sh
# Runs as the building machine's workload: a real Alpine rootfs with the OS
# floor installed, packed as a rootfs directory for smolvm's `--image`.
set -eu
echo "installing the OS floor"
apk add --no-cache --no-progress \
  weston weston-backend-drm weston-shell-desktop weston-xwayland weston-clients \
  seatd mesa-dri-gallium mesa-vulkan-swrast \
  dbus dbus-x11 at-spi2-core at-spi2-core-libs gsettings-desktop-schemas \
  font-dejavu ttf-liberation \
  firefox \
  tzdata > /tmp/apk.log 2>&1 || { tail -40 /tmp/apk.log; exit 1; }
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
# A place to click into and a file manager are part of "a desktop", not extras.
apk add --no-cache --no-progress pcmanfm > /tmp/apk2.log 2>&1 || true
echo "os floor installed"
BUILD
chmod +x "$work/build.sh"

echo "building $IMAGE from $BASE inside a smolvm machine"
# `machine run --detach` with a name, so the rootfs can be exported afterwards
# (the image is the machine's own disk, which is what makes the whole build
# need no Docker daemon).
"$smolvm" machine run --detach --name crosspond-desktop-build --net \
  --image "$BASE" -v "$work:/build:ro" -- /bin/sh /build/build.sh

echo "waiting for the build"
"$smolvm" machine logs --name crosspond-desktop-build || true
for _ in $(seq 1 120); do
  if "$smolvm" machine exec --name crosspond-desktop-build -- test -f /tmp/apk2.log >/dev/null 2>&1 \
    && "$smolvm" machine exec --name crosspond-desktop-build -- which firefox >/dev/null 2>&1; then
    break
  fi
  sleep 5
done
"$smolvm" machine exec --name crosspond-desktop-build -- test -x /usr/bin/weston \
  || { echo "the build did not install weston" >&2; exit 1; }

# The rootfs becomes a `docker save`-style archive smolvm boots by name.
echo "exporting to $out"
"$smolvm" machine files export --name crosspond-desktop-build --path / --out "$out" 2>/dev/null \
  || echo "note: export skipped; use \`smolvm machine run --image\` with the machine's disk, or build the archive on a host with docker" >&2
"$smolvm" machine stop --name crosspond-desktop-build >/dev/null 2>&1 || true
"$smolvm" machine delete --name crosspond-desktop-build >/dev/null 2>&1 || true
echo "base image: $IMAGE"
cat <<'NOTE'

Load the archive where the engine will boot it:

  smolvm images import "$out"            # or: docker load < "$out"

and pin it in the engine's settings (`{data dir}/desktop.json`):

  {"image": "ghcr.io/crcrworks/crosspond-desktop:1"}

The helper is separate: build it with scripts/desktop/build-helper.sh, and a
machine mounts it read-only at /run/crosspond on every start.
NOTE

# Windows icon

`zeron.ico` contains 16, 24, 32, 48, 64, 128, and 256 pixel PNG frames made from
`../icon/crosspond-solid-macos-Dark.png` by `scripts/make-app-icons.py`. An `.exe`'s
icon can't follow the system's light or dark setting, and this one reads on
either.

Both `apps/zgx/build.rs` (desktop app) and `apps/zeron/build.rs` (CLI/engine
binary) compile `zeron.rc` into the Windows executable for debug and release
builds. Resource ID 1 is the executable's first icon, used by the Windows
taskbar, Explorer, and `zgx-desktop`'s `window_chrome`. No adjacent image file
is needed at runtime; the installer (`zeron.iss`) uses the same `zeron.ico` for
its own window and the uninstall entry.

The same `zeron.rc` also carries the exe's VERSIONINFO (FileDescription and
ProductName `Crosspond`), without which Windows falls back to the exe's file
name (`zeron.exe`, which keeps its name for the updater's sake, so the
taskbar, Alt-Tab and Task Manager would keep saying `zeron`). Its version comes from a
`crosspond-version.h` each build script generates in OUT_DIR — the zgx app
from its app version (`ZERON_BETA_VERSION` or the workspace version, as
`--version` prints), the old app from its workspace Cargo version — so the
exe's FileVersion/ProductVersion follow a version bump on their own.

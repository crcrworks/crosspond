# Sidebar device switcher screenshots

Offscreen `audit_shots` captures of the sidebar foot's device switcher
(issue #812), driven on `ui/shell_fixture.luau` with the synthetic hosts from
`ui/settings_stub.luau` (Mac Studio active, MacBook Air paired):

```sh
AUDIT_OUT=docs/screenshots/sidebar-device-switcher \
AUDIT_SHOTS='shell@1240x820|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|~switcher,shell@1240x820|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|#sidebar-devices-menu|~switcher-menu' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_LIGHT=1 AUDIT_OUT=docs/screenshots/sidebar-device-switcher \
AUDIT_SHOTS='shell@1240x820|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|~switcher-light' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `shell-switcher.png`: the full window (dark) with the menu open above the
  bottom-left foot row.
- `shell-switcher-menu.png`: the menu cropped: paired hosts, the active one
  checked, and the Devices… row that opens Settings → Devices.
- `shell-switcher-light.png`: the full window in the light scheme.

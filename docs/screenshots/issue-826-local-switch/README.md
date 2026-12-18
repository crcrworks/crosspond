# Switching back to this machine (issue #826)

Offscreen `audit_shots` captures of the Local ("This machine") option in the
sidebar device switcher and in Settings → Devices, on
`ui/shell_fixture.luau` with the synthetic hosts from `ui/settings_stub.luau`
(Mac Studio active, MacBook Air paired).

```sh
AUDIT_OUT=docs/screenshots/issue-826-local-switch \
AUDIT_SHOTS='shell@1240x900|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|~switcher,shell@1240x900|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|#sidebar-devices-menu|~switcher-menu,shell@1240x1600|!shell.settings|+300|^#settings-nav >> role:tab "Devices"|+300|~settings-devices' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT=docs/screenshots/issue-826-local-switch \
AUDIT_SHOTS='shell@1240x900|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|+150|^#sidebar-devices-menu >> role:menuitem "This machine"|+250|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|~switcher-local-active,shell@1240x900|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|+150|^#sidebar-devices-menu >> role:menuitem "This machine"|+250|^#shell-sidebar >> #sidebar-foot >> role:button "MacBook Pro"|#sidebar-devices-menu|~switcher-menu-local-active,shell@1240x1600|!shell.settings|+300|^#settings-nav >> role:tab "Devices"|+300|^#settings-page >> role:button "Use this machine"|+400|~settings-devices-local-active' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `shell-switcher.png`, `shell-switcher-menu.png`: the sidebar foot menu with
  the This machine / Local row above the paired hosts.
- `shell-switcher-local-active.png`,
  `shell-switcher-menu-local-active.png`: after switching to This machine, the
  row is checked and both paired hosts stay listed.
- `shell-settings-devices.png`: Settings → Devices → Computers you work with,
  with the This machine row and its Use this machine button.
- `shell-settings-devices-local-active.png`: after switching to This machine,
  it is badged Using now and both paired hosts remain with Switch buttons.

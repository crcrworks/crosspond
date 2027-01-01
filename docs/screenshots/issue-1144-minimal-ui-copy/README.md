# Minimal UI copy cleanup, batch 2 screenshots (issue #1144)

Offscreen `audit_shots` captures, dark theme, matching viewport for every
before/after pair. Before captures came from `origin/main` `b82b79a25` in a
throwaway worktree (`/tmp/base-1144`); after captures came from the
implementation worktree. The UI copy cleanup touches more screens than the
pairs below; the set covers each changed surface group and the new visual
states (Devices env badge, Presets `Not declared` badges, shortened Settings
and panel prose, Bot Dashboard edit hint).

- `models_settings_fixture-settings-models-before.png` / `models_settings_fixture-settings-models.png` — Settings → Models at 1100×2200: duplicate ownership paragraph removed; undeclared preset items show `Not declared` badges; descriptions shortened.
- `plugins_fixture-settings-plugins-before.png` / `plugins_fixture-settings-plugins.png` — Settings → Plugins at 1200×900: shorter page description.
- `themes_fixture-settings-themes-before.png` / `themes_fixture-settings-themes.png` — Settings → Themes at 1000×900: repeated “works with any template” deduped, hint and empty-state copy shortened.
- `templates_fixture-settings-templates-before.png` / `templates_fixture-settings-templates.png` — Settings → Templates at 1200×900: shorter page description.
- `themes_fixture-settings-appearance-before.png` / `themes_fixture-settings-appearance.png` — Settings → Appearance at 1000×1500: accent catalogue description removed; reduce-motion copy deduped.
- `shell_fixture-settings-devices-env-before.png` / `shell_fixture-settings-devices-env.png` — Settings → Devices at 1240×1500 with `settings_stub.direct_sync_env_off`: `ZERON_DIRECT_SYNC` env prose replaced by a badge beside the disabled switch.
- `mcp_page_fixture-settings-mcp-before.png` / `mcp_page_fixture-settings-mcp.png` — Settings → MCP at 1240×900 with `mcp_page.add`: shortened page description (local server sync state is now the per-row badge, covered by the MCP/Plugins tests).
- `shell_fixture-bot-dashboard-edit-before.png` / `shell_fixture-bot-dashboard-edit.png` — Bot Dashboard in edit mode at 1240×1100: shorter edit-mode instruction; KPI clickable-cells caption removed and the USD estimate note consolidated.
- `shell_fixture-settings-appshots-before.png` / `shell_fixture-settings-appshots.png` — Settings → Appshots at 1240×1500: page description removed and row descriptions shortened, macOS permission attribution preserved.

## Capture commands

```sh
# Before (throwaway worktree at origin/main b82b79a25)
CMAKE_ARGS='-DGGML_CCACHE=OFF' AUDIT_OUT=/tmp/shots-before AUDIT_DARK=1 \
AUDIT_SHOTS='models_settings_fixture.luau@1100x2200|~settings-models-before,plugins_fixture.luau@1200x900|~settings-plugins-before,themes_fixture.luau@1000x900|!themes|~settings-themes-before,templates_fixture.luau@1200x900|~settings-templates-before,themes_fixture.luau@1000x1500|!appearance|~settings-appearance-before,shell_fixture.luau@1240x1500|!settings_stub.direct_sync_env_off|!shell.settings|+300|^#settings-nav >> role:tab "Devices"|+300|~settings-devices-env-before,mcp_page_fixture.luau@1240x900|!mcp_page.add|~settings-mcp-before,shell_fixture.luau@1240x1100|!fixture.bot_chats|!fixture.bot_work|^#shell-sidebar >> role:button "Umi"|+300|^#bot-dashboard-edit|+200|~bot-dashboard-edit-before,shell_fixture.luau@1240x1500|!fixture.bots|!shell.settings|+300|^#settings-nav >> role:tab "Appshots"|+300|~settings-appshots-before' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

# After (implementation worktree)
CMAKE_ARGS='-DGGML_CCACHE=OFF' AUDIT_OUT="$PWD/docs/screenshots/issue-1144-minimal-ui-copy" AUDIT_DARK=1 \
AUDIT_SHOTS='models_settings_fixture.luau@1100x2200|~settings-models,plugins_fixture.luau@1200x900|~settings-plugins,themes_fixture.luau@1000x900|!themes|~settings-themes,templates_fixture.luau@1200x900|~settings-templates,themes_fixture.luau@1000x1500|!appearance|~settings-appearance,shell_fixture.luau@1240x1500|!settings_stub.direct_sync_env_off|!shell.settings|+300|^#settings-nav >> role:tab "Devices"|+300|~settings-devices-env,mcp_page_fixture.luau@1240x900|!mcp_page.add|~settings-mcp,shell_fixture.luau@1240x1100|!fixture.bot_chats|!fixture.bot_work|^#shell-sidebar >> role:button "Umi"|+300|^#bot-dashboard-edit|+200|~bot-dashboard-edit,shell_fixture.luau@1240x1500|!fixture.bots|!shell.settings|+300|^#settings-nav >> role:tab "Appshots"|+300|~settings-appshots' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

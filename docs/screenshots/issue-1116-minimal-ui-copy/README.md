# Minimal UI copy cleanup screenshots (issue #1116)

Offscreen `audit_shots` captures, dark theme, matching viewport for every
before/after pair:

- `shell-settings-bot-before.png` / `shell-settings-bot.png` — Settings → Bot at 1240×900.
- `shell-settings-workflow-before.png` / `shell-settings-workflow.png` — Settings → Workflow at 1240×650.
- `shell-settings-subbots-before.png` / `shell-settings-subbots.png` — Settings → Subbot at 1240×1500 (row badges trimmed: no "Never talks to you" pill).
- `bot_pane_fixture-bot-detail-before.png` / `bot_pane_fixture-bot-detail.png` — a bot's detail card at 460×2100, with the Model, Thread Limits, Send Mode, Projects, Zeron tools and Memory groups open.

Before captures came from `origin/main` (`103c9ee24`, before the copy cleanup) in a throwaway worktree (`/tmp/base-meadow-main`); after captures came from the implementation branch merged with main:

```sh
# Before, from the throwaway base worktree
AUDIT_OUT=<repo>/docs/screenshots/issue-1116-minimal-ui-copy \
AUDIT_SHOTS='shell@1240x900|!fixture.bots|!shell.settings|+300|^#settings-nav >> role:tab "Bot"|+300|~settings-bot-before,shell@1240x650|!shell.settings|+300|^#settings-nav >> role:tab "Workflow"|+300|~settings-workflow-before,shell@1240x1500|!shell.settings|+300|^#settings-nav >> role:tab "Subbot"|+300|~settings-subbots-before,bot_pane_fixture.luau@460x2100|^#panel-bot-info-gear|+200|^#panel-bot-info-group-model|+200|^#panel-bot-info-group-limits|+200|^#panel-bot-info-group-send-mode|+200|^#panel-bot-info-group-projects|+200|^#panel-bot-info-group-tools|+200|^#panel-bot-info-group-memory|+200|~bot-detail-before' \
  cargo test --bin zeron-zgx audit_shots -- --ignored --nocapture

# After, from the implementation worktree
AUDIT_OUT=<repo>/docs/screenshots/issue-1116-minimal-ui-copy \
AUDIT_SHOTS='shell@1240x900|!fixture.bots|!shell.settings|+300|^#settings-nav >> role:tab "Bot"|+300|~settings-bot,shell@1240x650|!shell.settings|+300|^#settings-nav >> role:tab "Workflow"|+300|~settings-workflow,shell@1240x1500|!shell.settings|+300|^#settings-nav >> role:tab "Subbot"|+300|~settings-subbots,bot_pane_fixture.luau@460x2100|^#panel-bot-info-gear|+200|^#panel-bot-info-group-model|+200|^#panel-bot-info-group-limits|+200|^#panel-bot-info-group-send-mode|+200|^#panel-bot-info-group-projects|+200|^#panel-bot-info-group-tools|+200|^#panel-bot-info-group-memory|+200|~bot-detail' \
  cargo test --bin zeron-zgx audit_shots -- --ignored --nocapture
```

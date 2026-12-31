# Sidebar bot tree line: Show more / Show less instead of folding (issue #1201)

Offscreen `audit_shots` captures of the sidebar bots tree on
`ui/shell_fixture.luau`, dark scheme, branch crops of `#bot-branch-umi` at
2× scale.

## Before (base `da24eee19`)

- `shell-before-short-click.png`: `fixture.bot_chats` (Umi has two chats, no
  pager) after clicking `#bot-tree-umi` — every chat is folded away and the
  expand arrow appears at the bot row's left.
- `shell-before-many-rest.png`: `fixture.bot_many_chats` at rest (1240×2000) —
  the first five chats with `Show 36 more`.
- `shell-before-many-click.png`: the same fixture after clicking
  `#bot-tree-umi` — all chats and the pager are folded away behind the expand
  arrow.

## After (fix, commit `cc7fbc660`)

- `shell-after-short-click.png`: `fixture.bot_chats` after clicking
  `#bot-tree-umi` — the two chats remain and no expand arrow appears; with no
  Show more / Show less the click is a no-op.
- `shell-after-many-click.png`: `fixture.bot_many_chats` after clicking
  `#bot-tree-umi` — all 41 chats are shown with `Show less` at the bottom, and
  the bot is not folded.
- `shell-after-many-toggle-back.png`: clicking `#bot-tree-umi` a second time
  returns to the first five chats and `Show 36 more`, matching
  `shell-before-many-rest.png` without folding the bot.

Captured with (from the worktree root; before captures temporarily restored the
six UI files from `da24eee19`, then restored the fix):

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1201-bot-tree-pager" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|^#bot-tree-umi|#bot-branch-umi|~after-short-click,shell@1240x2000|!fixture.bot_many_chats|^#bot-tree-umi|#bot-branch-umi|~after-many-click,shell@1240x2000|!fixture.bot_many_chats|^#bot-tree-umi|^#bot-tree-umi|#bot-branch-umi|~after-many-toggle-back' \
cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture

AUDIT_OUT="$PWD/docs/screenshots/issue-1201-bot-tree-pager" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|^#bot-tree-umi|#bot-branch-umi|~before-short-click,shell@1240x2000|!fixture.bot_many_chats|#bot-branch-umi|~before-many-rest,shell@1240x2000|!fixture.bot_many_chats|^#bot-tree-umi|#bot-branch-umi|~before-many-click' \
cargo test --locked --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

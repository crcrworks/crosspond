# Sidebar bot fold (issue #1092, spec #1086)

Offscreen `audit_shots` captures of the sidebar bots tree on
`ui/shell_fixture.luau` (`fixture.bot_chats`), dark scheme, at
1240×900 (the branch crops are the `#bot-branch-umi` box at 2× scale).

Before the change:

- `shell-before-sidebar.png`: the full sidebar with Umi's and Sora's chats under
  their rows.
- `shell-before-selected.png`: `Wiki articles` selected — the row's wash starts
  at the sidebar card's left edge and covers the tree's gutter and vertical line.
- `shell-before-hover.png`: `Wiki articles` hovered — the same wash covers the
  tree line.

After the change:

- `shell-after-sidebar.png`: the full sidebar, unchanged at rest.
- `shell-after-selected.png`: `Wiki articles` selected — the wash starts past
  the tree's 21-point gutter, leaving the vertical line visible to its left.
- `shell-after-hover.png`: `Wiki articles` hovered — the same separation.
- `shell-after-tree-hover.png`: the pointer resting on `#bot-tree-umi` (the
  wide 21-point gutter band around the trunk) — the band lights and every
  branch in the bot's tree draws in the brighter ink.
- `shell-after-collapsed.png`: after clicking `#bot-tree-umi` — Umi's chats and
  pager are folded away, and an arrow sits at the leftmost of Umi's row.
- `shell-after-collapsed-sidebar.png`: the same collapsed state in the full
  sidebar.

The after captures were made with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1086-bot-fold" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|#shell-sidebar|~after-sidebar,shell@1240x900|!fixture.bot_chats|^#bot-chat-bot-umi-2|#bot-branch-umi|~after-selected,shell@1240x900|!fixture.bot_chats|*#bot-chat-bot-umi-2|#bot-branch-umi|~after-hover,shell@1240x900|!fixture.bot_chats|*#bot-tree-umi|#bot-branch-umi|~after-tree-hover,shell@1240x900|!fixture.bot_chats|^#bot-tree-umi|#bot-branch-umi|~after-collapsed,shell@1240x900|!fixture.bot_chats|^#bot-tree-umi|#shell-sidebar|~after-collapsed-sidebar' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

## Follow-up: quiet gutter hover and fold arrow

After the visual review of #1097, the tree-gutter hover was too bright (its
band and its line both stood out) and the collapsed bot row's arrow read
taller and firmer than the pager's chevrons. Before/after pairs:

- `shell-before-tree-hover-quiet.png` / `shell-after-tree-hover-quiet.png`:
  the band takes a 3% ink whisper (it was the shared 5% hover wash, 38→33 RGB
  on the dark backdrop) and the line only rises from 12% to 20% ink (157→73
  RGB), instead of jumping to the 60% secondary text ink.
- `shell-before-collapsed-quiet.png` / `shell-after-collapsed-quiet.png`: the
  expand arrow is the same quiet 12-point chevron the pager uses (was a
  14-point secondary-ink glyph), while the bot's avatar stays its 22-point
  circle before and after folding.
- `shell-before-collapsed-sidebar-quiet.png` /
  `shell-after-collapsed-sidebar-quiet.png`: the same collapsed state in the
  full sidebar.

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1086-bot-fold" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|*#bot-tree-umi|#bot-branch-umi|~after-tree-hover-quiet,shell@1240x900|!fixture.bot_chats|^#bot-tree-umi|#bot-branch-umi|~after-collapsed-quiet,shell@1240x900|!fixture.bot_chats|^#bot-tree-umi|#shell-sidebar|~after-collapsed-sidebar-quiet' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

# Sidebar bot tree hover: band stays transparent, only the line lights

Offscreen `audit_shots` captures of the sidebar bots tree on
`ui/shell_fixture.luau` (`fixture.bot_chats`), dark scheme, at 1240×900
(branch crops are the `#bot-branch-umi` box at 2× scale), with the pointer on
`#bot-tree-umi` (the 21-point gutter hit band).

- `shell-before-tree-hover.png`: before — the hovered band paints the 3%
  `tree_fold.hover` wash (band interior RGB `33,33,34` against the sidebar's
  `26,26,27`).
- `shell-after-tree-hover.png`: after — the band is transparent on hover (band
  interior RGB `26,26,27`, the same as the sidebar), while the tree line still
  brightens from `$zeron.tree` (12% ink) to `$zeron.tree_fold.ink` (20% ink).
- `shell-after-tree-rest.png`: the same crop at rest (no hover), for the line
  ink comparison.
- `shell-before-sidebar.png` / `shell-after-sidebar.png`: the full sidebar in
  the same hovered state.

The before captures were made with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1125-tree-hover" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|*#bot-tree-umi|#bot-branch-umi|~before-tree-hover,shell@1240x900|!fixture.bot_chats|*#bot-tree-umi|#shell-sidebar|~before-sidebar' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The after captures were made with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1125-tree-hover" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|*#bot-tree-umi|#bot-branch-umi|~after-tree-hover,shell@1240x900|!fixture.bot_chats|*#bot-tree-umi|#shell-sidebar|~after-sidebar,shell@1240x900|!fixture.bot_chats|#bot-branch-umi|~after-tree-rest' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

(`TRANSCRIBE_CMAKE_ARGS='-DGGML_CCACHE=OFF -DGGML_NATIVE=OFF'` was set for the
local builds on this machine because the long worktree path makes ggml's
sccache discovery fail with `path must be shorter than SUN_LEN`.)

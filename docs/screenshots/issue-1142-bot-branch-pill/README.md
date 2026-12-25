# Sidebar bot tree: branch stops at the highlight pill's left edge

Offscreen `audit_shots` captures of the sidebar bots tree on
`ui/shell_fixture.luau` (`fixture.bot_chats`), dark scheme, at 1240×900
(the branch crops are the `#bot-branch-umi` box at 2× scale).

## Before

- `shell-before-selected.png`: `Wiki articles` selected — the curved branch
  from the 21-point gutter runs 4 points into the selected pill (branch tip
  x = 25, pill left edge x = 21).
- `shell-before-hover.png`: `Wiki articles` hovered — the same 4-point
  intrusion into the hover pill.
- `shell-before-rest.png`: the resting rows, whose branches end 4 points
  before their 14-point chat glyph.

## After

- `shell-after-selected.png`: `Wiki articles` selected — the branch arm ends
  at the 21-point gutter (the pill's left edge, x = 21), clear of the pill.
- `shell-after-hover.png`: `Wiki articles` hovered — the same shortened arm,
  clear of the hover pill.
- `shell-after-rest.png`: the resting rows; byte-identical to
  `shell-before-rest.png` (`cmp` succeeds), so their tree line and branch
  look unchanged.

The same shortening applies to the "Show N more" pager row when hovered, as
it shares the bot tree's gutter padding and wash.

Before captures were made with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1142-bot-branch-pill" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|^#bot-chat-bot-umi-2|#bot-branch-umi|~before-selected,shell@1240x900|!fixture.bot_chats|*#bot-chat-bot-umi-2|#bot-branch-umi|~before-hover,shell@1240x900|!fixture.bot_chats|#bot-branch-umi|~before-rest' \
TRANSCRIBE_CMAKE_ARGS='-DGGML_CCACHE=OFF -DGGML_NATIVE=OFF' \
cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

After captures were made with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1142-bot-branch-pill" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|^#bot-chat-bot-umi-2|#bot-branch-umi|~after-selected,shell@1240x900|!fixture.bot_chats|*#bot-chat-bot-umi-2|#bot-branch-umi|~after-hover,shell@1240x900|!fixture.bot_chats|#bot-branch-umi|~after-rest' \
TRANSCRIBE_CMAKE_ARGS='-DGGML_CCACHE=OFF -DGGML_NATIVE=OFF' \
cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

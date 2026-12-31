# Command palette session rows: each bot's own avatar

Offscreen `audit_shots` captures of the command palette's Sessions tab on
`ui/shell_fixture.luau` (`fixture.bot_chats`), dark scheme, at 1240×900. The
palette is opened with `shell.palette` and narrowed to Sessions with ⌘2.

- `shell-before.png`: bot chats (`Sora's conversation`, `Umi's conversation`,
  `Wiki articles`, `Morning report`, `Ingest the wiki`, `Audit the parser`)
  wear the generic robot icon both in the leading slot and beside the bot
  name on the second line, while the sidebar shows each bot's own colorful
  seeded avatar.
- `shell-after.png`: those rows wear the same seeded gradient avatars as
  the sidebar (from `bot.id`), in both the leading slot and beside the bot
  name; the sidebar is unchanged.

Both captures were made with:

```sh
AUDIT_OUT="$PWD/docs/screenshots/issue-1089-palette-bot-avatar" \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|!shell.palette|>cmd+2|~after' \
TRANSCRIBE_CMAKE_ARGS='-DGGML_CCACHE=OFF -DGGML_NATIVE=OFF' \
cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

(Before was captured from the same spec on the pre-change tree, with `~before`.)

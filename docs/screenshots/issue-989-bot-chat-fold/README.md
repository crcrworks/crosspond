# Keep unread and running-thread bot chats past the folded five (issue #989)

Offscreen `audit_shots` captures of the Bots sidebar on
`ui/shell_fixture.luau`, cropped to `#shell-sidebar` at 1200×900 (dark),
showing Umi's 41-chat branch collapsed.

```sh
AUDIT_OUT=docs/screenshots/issue-989-bot-chat-fold \
AUDIT_SHOTS='shell@1200x900|!fixture.bot_many_chats|#shell-sidebar|~before,shell@1200x900|!fixture.bot_many_chats|!fixture.bot_many_chats_flagged|#shell-sidebar|~after' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

- `shell-before.png`: the old folded view — the first five chats, then
  "Show 36 more". (`fixture.bot_many_chats_flagged` only marks chats past the
  fold, so under the old rule those rows are hidden and the picture is the
  same with or without the flags.)
- `shell-after.png`: with `fixture.bot_many_chats_flagged` setting `Umi chat 7`
  unread (badge 2) and `Umi chat 9` running a thread (background mark 1), both
  stay shown in their own order after the first five; the pager now counts
  the remaining 34.

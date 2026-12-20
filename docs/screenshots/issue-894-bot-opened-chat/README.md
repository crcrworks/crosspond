# Bot-opened empty chat screenshots

Offscreen `audit_shots` captures for issue #894 (dark scheme, 1240x900 at 2x).
Each shot seeds Umi's two existing chats (`fixture.bot_chats`), then a
bot-opened empty chat (`fixture.bot_opened_empty_chat`, `created_by_chat`
stamped) and a person-made empty chat (`fixture.bot_empty_chat`, no opener).

- `before-sidebar.png` / `after-sidebar.png`: sidebar tree under Umi. Before,
  both empty chats are hidden; after, the bot-opened "Umi opened" takes a row
  and the person's empty "Umi 4" stays hidden (#672).
- `before-dashboard.png` / `after-dashboard.png`: Bot Dashboard overview
  (`/bot/umi`) after clicking Umi. Before, the chats count is 2; after, the
  bot-opened empty chat is included (3) while the person's empty one is not
  (`visible_chats_of`, which also feeds `page_data.chats` and the
  `BotSections.Conversations` component).

After was captured from this branch. Before was captured with the same
fixture command copied into a scratch worktree at this branch's base commit
(`4fb8bd4b2`), so both runs mount the same fixture data and differ only by
the change.

```sh
AUDIT_OUT=/tmp/issue894-after AUDIT_SCALE=2 \
AUDIT_SHOTS='shell@1240x900|!fixture.bot_chats|!fixture.bot_opened_empty_chat|!fixture.bot_empty_chat|~sidebar,shell@1240x900|!fixture.bot_chats|!fixture.bot_opened_empty_chat|!fixture.bot_empty_chat|^#shell-sidebar >> role:button "Umi"|~dashboard' \
  cargo test --manifest-path apps/zgx/Cargo.toml --bin zeron-zgx audit_shots -- --ignored --nocapture
```

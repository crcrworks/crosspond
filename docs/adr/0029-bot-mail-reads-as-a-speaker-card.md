# ADR 0029: A bot's mail reads as a speaker card, and the machinery under it stays off the page

- Status: Accepted
- Date: 2026-11-30
- Issue: #112
- Supersedes: [ADR 0026](0026-routine-machinery-folds-backstage.md) decision 4
  ("Mail is backstage too")

## Context

ADR 0021 made mail from another bot that bot's own speech, drawn as its speaker
card. ADR 0026 then folded it backstage with the rest of the routine machinery:
a compact row saying `Pond wrote here`, opened to the sender's card.

Read in the shipping app, that was the wrong side of the line for mail. The
words another bot sent are conversation content — the bot answers them, and the
person is reading the conversation — so hiding them behind a disclosure made the
reply hard to follow and pushed the receiving bot to paraphrase what it had been
sent. The user asked for the mail itself to read as a normal message (2026-11-30:
"この返信はhideするのではなく、普通にそのままメッセージとして表示するようにして欲しいです").

The fold also put the whole turn text on the page whenever it *was* opened: a
question's turn carries a machinery note the queue appends after the body
(`[reply requested: <id>]`, the expectation id, `message_bot` with `reply: true`
and `decline_reply` — `crates/proto/src/reply_expectation.rs` `request_block`),
and that note is the bot's to read, not prose for the reader.

## Decision

1. **Mail is speech, not backstage.** A `[message from X]` / `[reply from X]`
   row in a bot's own conversation keeps its `speaker` (`kind = "bot"`, the
   name; ADR 0021) and `mail` (`"message"` | `"reply"`), and `chat.rs` no longer
   marks it `backstage`, gives it no `detail` to open and no `group` for
   `coalesce_backstage` to fold a run into. `ds/transcript` draws it with
   `ds/bot_message` — the sender's speaker card, on the page, with no click —
   and the working line stays under it until the reply it woke begins.
2. **The machinery note under the body is cut from what is shown.** `chat.rs`
   runs the body through `reply_expectation::strip_request_block`: the block the
   queue appends last goes, and the sender's words stay. The cut is from the
   *last* marker, so text another model wrote that merely looks like a block,
   earlier, is left as the sender's words. The doc entry is untouched, so the
   bot still reads the whole turn with its id and its closing tools.
3. **Everything else backstage stays backstage.** A thread's result,
   Crosspond's wake, a mention, an owed promise, a message that did not land, a
   decline, an automation: the same folded rows, the same `attention` rules,
   the same run coalescing. Mail leaves the `mail:<from>` group; nothing else
   changes shape.
4. **No new mail-only wording.** The `ds.backstage.wrote` / `replied` /
   `wrote_someone` / `replied_someone` messages existed only for the folded row
   and are gone; the card's header already names the sender (`ds.bot_message`).

## Consequences

- A bot's conversation reads in order: the mail, then the answer to it. Nothing
  is paraphrased to reach the person, and no disclosure stands between them and
  what another bot said.
- A run of one bot's mails is no longer one row: each is its own card, in its
  own turn, as speech is.
- The reader never sees `[reply requested: …]`, an expectation id or a
  `decline_reply` instruction, though the bot still gets them.
- The rhythm is unchanged (ADR 0024): mail is speech, so a mail card opens its
  turn at 16 and a reply that goes on in that turn keeps 8 — the gaps the folded
  row already produced.
- Fixtures and tests follow: `ui/bot_conversation_fixture.luau` carries two
  mails as cards and three backstage rows, `ui/tests/bot_speaker_card.test.luau`
  covers them on the page, and `chat.rs` covers the row's fields, the cut note
  and the coalescing that no longer sees mail.

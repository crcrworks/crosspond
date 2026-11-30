# ADR 0021: A bot's conversation is speakers, drawn as cards

- Status: Accepted
- Date: 2026-11-30
- Issue: #55
- Amended by: [0024](0024-cards-keep-a-rhythm-and-mail-cards-no-note.md) — the
  mail note it describes (`wrote here` / `replied here`) is gone, and cards keep
  a rhythm of their own (issue #81); [0026](0026-routine-machinery-folds-backstage.md)
  — a notice, a wake and mail draw as one compact backstage row, opened for
  their words or the sender's card, and what needs the person stays open
  (issue #57); [0029](0029-bot-mail-reads-as-a-speaker-card.md) — mail is that
  bot's card on the page again, with nothing to open first (issue #112).

## Context

In a bot's own conversation only the person's words were a bubble: the bot's
replies came out as ordinary `assistant` rows — free-floating markdown in the
transcript's column, with its work (a thought, a run of commands) hanging under
it and, while it ran, a separate generic working line ("Sketching… 12s")
floating under that again. Nothing on the row said *who* was speaking; a
reader knows the words are the bot's only because they are the only ones left.

That reads as one agent answering one person, and it stops working the moment
the conversation has more than one voice. A bot's conversation already does:
mail from another bot (`[message from Pond]`) arrived as a person's bubble with
a sender line, the machinery that woke the bot (`[result for …]`, `[mention]`,
`[owed]`, `[undelivered to …]`, `[automation: …]`) arrived as the bot's bubble
with the label as its first line, and a bot's mention answers posted into
someone else's chat (`ds/bot_message`) were drawn as an attribution line and
markdown — a caption, not a speaker. Two bots answering in one conversation
therefore had nothing to tell them apart but the words.

The person's review (2026-11-30) settled the shape:

> a bot's turn reads as a **left-aligned speaker card** … long-form markdown,
> code, images, status, work activity can all live inside it … tool calls
> belong inside the same card … system/machine notices are not bot speech …
> the working state should appear once, inside the speaker card.

## Decision

1. **A bot's reply is a speaker card.** `ds/speaker_card.luau`: left-aligned,
   the conversation's whole measure (not the person's 80% bubble), a bordered
   card on the conversation's wash whose header names the speaker — its avatar
   placeholder (`ds/avatar`, seeded by the bot's id), its name, and a quiet
   note (how it was named, which way mail came). Its body is the reply as it
   always was: long-form markdown, code, pictures, links — and, in the same
   card, the turn's work (`ds/activity`: thoughts, tool runs) and its one
   working state, in the reply's own foot lane, now inside the card's boundary.
   There is no second, floating working line in a bot's conversation: the
   prompt's waiting line before the reply begins is the only state then, and it
   is replaced, not joined, when the reply starts.

2. **The row says who spoke and which turn it is in — never the text.** In a
   conversation whose chat row carries a `botId` (`RowContext::bot`),
   `chat.rs`'s `message_in` gives every row a `speaker`
   (`{kind = "bot" | "person" | "system", id?, name?, handle?}`), and
   `publish_messages` gives it a `turn` (the id of the row that opened it: a
   prompt, a wake, or another bot's mail). The UI draws from those fields; it
   never parses a name or a role out of the words. That is what makes grouping
   possible for a group conversation later (and what a test can assert now),
   without a second source of truth beside the engine's.

3. **Mail from another bot is that bot's card.** `[message from Pond]` →
   a card named Pond whose note says "wrote here"; `[reply from Pond]` →
   "replied here". It stays an ordinary `user` row — it is what opens the
   turn — but with `speaker.kind = "bot"` and `mail = "message" | "reply"`, so
   the transcript draws `ds/bot_message`'s card instead of the person's bubble,
   and the local bot's reply follows it as its own card: two speakers, told
   apart by their headers. The same component draws a bot's mention answer in
   the person's own chat, where the note says the handle that named it.

4. **Machinery is a notice seam, not speech.** Every other turn label in a
   bot's conversation becomes `role = "notice"`: a quiet, left-aligned row with
   an icon, the event in words (`pond parser finished`, `Named in Short chat`,
   `Undelivered to Ada`, `Automation ran: the sweep`) and its time, from the
   label's own fields (`notice = {kind, about?, chat?, to?, name?}`). Its body
   is not shown: the label's body is what the bot was given to read, and the
   bot's card is where the person hears about it. A machine event therefore
   never looks like the bot speaking, and never takes the person's bubble.

5. **The person's own chat keeps its transcript.** Nothing changes where no row
   carries a `botId`: the person's bubble, the agent's reply, its signal
   seams. A bot's mention answer posted back into a person's chat is drawn as a
   speaker card too — there, as here, the words are a bot's — under a header
   naming it and the handle that named it.

## Consequences

- A bot's conversation finally reads as a conversation: its reply is a thing
  with an author, its work is that author's work, and a second bot's mail is a
  second author. Group chat can arrive by putting more speakers' rows in the
  same transcript; the rendering and the identity are already there.
- The card is wider than a bubble by design: long markdown, tables and code
  are what a bot writes, and a narrow bubble would wrap them into a column of
  fragments. It is a card, not the person's speech, because its header and its
  edge say so.
- The working state stays in the reply's foot lane (which keeps the transcript
  from moving when a turn ends), now inside the card: one state, in the card,
  and the same geometry as before.
- A machine event's **body is no longer shown**. Before, the label's words and
  the body it carried (a thread result's final words, a message that did not
  land) were the person's to read; now the seam names the event and the bot's
  card is where the person hears about it. That is the price of not letting
  machinery pass for speech, and it is deliberate: a long machine body under a
  reply reads as the bot saying it. (If the person wants the body back, the seam
  can open on a click; nothing in the shape forbids it.)
- The v2 template does not replace `ds/transcript`, `ds/bot_message` or
  `ds/speaker_card`, so no copy was re-recorded.
- Not in this change, deliberately: group conversations themselves (several
  bots in one chat), the transcript's own grouping UI beyond the turn identity
  it now carries, and any change to the person's chat's look.

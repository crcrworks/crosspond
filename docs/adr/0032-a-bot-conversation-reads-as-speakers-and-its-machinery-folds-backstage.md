# 0032 — A bot conversation reads as speakers, and its machinery folds backstage

- Status: accepted
- Date: 2026-12-01
- Issue: #136
- Builds on: 0024 (cards on a quiet rhythm), 0026 (routine machinery folds
  backstage), 0027 (a question between bots is a durable expectation), 0030
  (mobile reads bots from the registry and their ledgers from the host)

## Context

The phone rendered every bot-era shape through the shapes a person's chat has.
Four things did not fit:

1. **A bot's conversation has more than one speaker.** Desktop draws a speaker
   line over a run of a bot's turns and reads Crosspond's turn labels
   (`[message from Ada]`, `[result for …]`, `[automation: …]`, wakes) as cards.
   The phone printed the label as the person's own bubble — machinery wearing a
   person's face — or dropped the entry entirely (wakes).
2. **A bot's answer in someone else's chat is attributed.** `MessagePart::BotReply`
   carries which bot answered, under which handle; the phone rendered only its
   text, so a reader could not tell whose words they were.
3. **An automation said in a chat is actionable.** `MessagePart::Automation`
   carries the automation's id and how it stands; the phone drew the text and
   nothing could be done with it.
4. **An answer that answers something said so nowhere.** `SessionMessageEntry`
   carries `reply_to: ReplyTarget` (id, role, name, one-line excerpt, time); the
   phone ignored it, so a reply read as a non sequitur.

The constraint is the existing split: Rust decides what to paint and where
(`crates/mobile/src/layout`), Swift paints, scrolls and gestures
(`apps/ios/Zeron`). Nothing may be read from the host at paint time, and the
phone must not grow settings or host UI (it is a peer device).

## Decision

**Rows.** Four row kinds join `RowKind`: `Reply`, `BotReply`, `Automation`,
`Backstage`. They are built and measured in `layout::rows` like every other row,
so nothing new is needed to scroll, select, copy or virtualize them.

- **Reply reference** (`Content::Reply`): a soft card above the entry it
  belongs to — `Replying to <who>` over one clamped line of the excerpt, with
  the accent bar the other cards use. The excerpt comes from the target's
  immutable snapshot, so a target outside the loaded window still reads (muted).
  Both lines carry the link `zeron-entry://jump?id=<target id>`; the host
  resolves it through `LayoutFrame::index_of_entry` and scrolls there. A target
  that is not in the frame carries no link: the quote stays, the jump does not
  pretend.
- **Bot reply** (`Content::BotReply`): an attributed card — avatar tile with the
  bot's initials, name and `@handle`, a `BOT REPLY` label, its words, and a
  footer that opens the bot's own conversation
  (`zeron-chat://open?id=<conversation chat>`) when the workspace lists one.
- **Automation** (`Content::Automation`): glyph, name, state trailing
  (`Automation` / `Ran` / `Paused` / `Deleted`), the trigger on up to two lines,
  and the holding bot's name. While the automation can still be acted on, the
  card carries one link — `zeron-automation://pause?id=…` or `…/resume?id=…` —
  that the host performs with the typed `SetAutomationPaused` ledger RPC from
  0030. A deleted or ran card offers nothing to press. The card never invents
  state of its own: it shows the part the transcript carries.
- **Backstage** (`Content::Backstage`): in a bot's conversation only (the chat
  row carries `bot_id` and the workspace names the bot), a labelled turn or a
  wake folds to one openable line — `Mail from Ada`, `A child finished: Audit
  the parser` — with the turns/wakes under it behind a rail, each with its own
  glyph. A person's own words carry no label and stay their bubble: mail between
  bots is coordination, not the person speaking.
- **Speaker grouping**: consecutive turns of the chat's bot group under one
  `Hermes @hermes` line; a different speaker, or any machinery between them,
  starts a new run.

**Attention never hides.** A backstage row that needs the person — a child's
question, a failure, a message that never reached its recipient, a provider
problem — starts expanded and is drawn in the danger/warning ink. Folding is
the reader's choice, never the default for those.

**Links are the action channel.** Reply jumps and automation actions are links
in the row text, resolved by the host's tap handler, so the layout layer grows
no new widget kinds and the Android bindings are untouched. Pause and resume
are the typed ledger RPC from 0030, not a local toggle.

## Consequences

- The phone and desktop now agree about what a bot conversation is made of,
  from the same fields; no host read happens to paint a row.
- `LayoutFrame::index_of_entry` is the only new query, and it is O(rows) on a
  frame that is already immutable.
- A reply quote is a snapshot by design: edited or deleted targets still read
  as they were answered, which is the point.
- `WorkspaceSnapshot::for_tests_with_bots` exists so the layout tests can be a
  bot's conversation without a registry; it is `#[doc(hidden)]`.
- The automation card's action needs the chat's host to be reachable; offline,
  the RPC fails and the card keeps the state the transcript has.

## Alternatives

- *A speaker column or avatars beside every turn.* The transcript's rhythm is
  one column (0024); a run's first turn names the speaker.
- *Rendering the label as a chip on the bubble.* It keeps machinery inside a
  person's sentence, which is what the phone did wrong.
- *A new widget kind for the automation button.* It would fork every binding
  for one control the existing `Action` widget styles as a danger button; a
  link says what it does in the row's own text.
- *Fetching automation state on paint.* It would make a row's height depend on
  the network, and 0030 keeps ledgers on the host, not in layout.

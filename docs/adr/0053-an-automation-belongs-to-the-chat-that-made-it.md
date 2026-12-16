# 0053 — An automation belongs to the chat that made it, and keeps one row

- Status: accepted
- Date: 2026-12-08
- Issue: #268
- Builds on: [ADR 0017](0017-automations-one-entity-and-firing-is-an-enqueue.md) (an automation
  is one entity, and firing is only an enqueue),
  [ADR 0016](0016-a-bot-conversation-owns-the-right-sidebar.md) (the bot's pane
  is where its automations are listed)

## Context

A bot can hold more than one chat with the person (ADR 0049: an additional chat
of a bot is named by its content). An automation made in one of those chats was
written without saying which chat made it: the creation card went to the
conversation that called, but everything after that resolved
`bot.conversation_chat_id`, so

- a pause or a delete answered by rewriting a card in the bot's **own**
  conversation, a chat the person was not looking at — the buttons read as dead
  (they did change the row; nothing they could see said so),
- a run that works a child thread started it from the bot's own conversation
  instead of the chat the automation was made in, and
- the read-row in the sidebar was remembered as "already read" at a stamp that
  could be the empty string, so one failed read (a host that was not ready yet)
  left the section empty for good.

The card carried its state in its entry id
(`automation-card-<row>-<card>-<updated_at>`), so a pause followed by a resume
was three cards in the transcript saying the same thing, and a card that failed
to act said nothing at all.

## Decision

1. **The row carries its conversation.** `Automation.chat_id` is the chat the
   automation was made in (the calling chat for an agent, `chatId` from a
   person, else the bot's own conversation, opened if needed). It is validated
   on creation: a conversation of that bot, on this device.
2. **Runs work there.** The engine resolves a firing row's conversation as its
   anchor when that chat is still a user-facing chat the bot runs as itself in,
   on this device and not archived; otherwise an existing user-facing chat of
   the bot (its legacy conversation when live, else the newest). If the bot has
   none the row fires nothing. A run never opens a chat (ADR 0088 retired the
   background chat this used to fall back to), and the bot's old main
   conversation is no longer a special fallback.
3. **Changes are said there.** A pause, a resume, a delete and a one-shot's
   "ran" card are written to the anchor chat. A row with no anchor, or whose
   chat is gone, posts nowhere: its state is the ledger's and the Dashboard's
   (ADR 0074, Phase 3), not a card in a chat the row has nothing to do with.
4. **One automation, one card.** The card's entry id is the automation's alone
   (`automation-card-<row>`), and a state change rewrites that entry's
   `automationCard` part in place (`SessionDoc::set_automation_card`). A card
   is a row that keeps saying what the automation is, not an append-only log.
   The sidebar de-duplicates by id for the same reason: one automation is one
   row wherever it is listed.
5. **A refused action is said where it was pressed.** A pause or delete that
   the engine refuses writes the reason under that row (card and sidebar),
   instead of being swallowed, and an accepted one reads the rows again at once
   (`AutomationsStore.refresh`) rather than waiting for the conversation's
   stamp to move.
6. **The row's headline is the row's state.** A run's outcome is a second line
   ("Last run failed 30m ago"), never folded into the state word, so a failure
   can no longer stand as a bare triangle beside "Active". Blocked and held say
   what is holding them.

## Consequences

- A row made before this change has no anchor and behaves as it did (the bot's
  own conversation); its card stays where it was posted.
- One state transition no longer leaves a second card behind, so a transcript
  that had accumulated several keeps them: nothing rewrites history.
- The sidebar's read is keyed by the conversation's stamp plus a local
  "ask again" counter, so an action or a retried read is visible at once without
  a polling loop.

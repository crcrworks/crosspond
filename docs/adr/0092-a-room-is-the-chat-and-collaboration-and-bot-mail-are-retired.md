# 0092 — A room is the chat; collaboration threads, BotMail mirrors, the bot tree and the bot-only pane are retired

- Status: accepted (implemented: `crates/doc/src/registry.rs` room migration,
  `crates/engine/src/collaborations.rs` read-only legacy reader,
  `crates/engine/src/rpc/rooms.rs` and `rpc/collaborations.rs` compatibility
  aliases, `crates/mcp/src/tools.rs` room tool surface,
  `apps/zgx/ui/screens/panel/room_info.luau` and removed bot pane)
- Date: 2026-12-20
- Issue: [#917](https://github.com/crcrworks/crosspond/issues/917)
- Supersedes: ADR 0036 (collaboration thread as a special shared transcript),
  ADR 0052 (collaboration in the bot pane), ADR 0058 (collaboration outcome
  transfer), ADR 0033 and ADR 0043/0047 (bot tree in the sidebar), ADR 0008's
  BotMail mirror convention; amends ADR 0078, ADR 0088 and ADR 0089.
- Design: `docs/design/chat-centric-rooms.md` (§2–§5, Units 1–9)

## Context

The bot-centric model made each bot's conversation the place a message lived,
then copied bot-to-bot exchanges into the other bot's chat (`BotMail` mirrors,
`[message from …]` / `[reply from …]` turns). Collaboration was a second,
special kind of chat with its own device-local ledger (`collaborations.json`),
its own addressing RPCs and its own outcome-transfer machinery. The result was
duplicated speech, a bot re-explaining what another bot already said, and a UI
where chats hung under a bot tree and a bot-only pane.

Units 1–8 moved the running model to chat-centric rooms: a top-level chat is a
room with one transcript and explicit bot participants; `(chat, bot)` keys runs;
decision wake routes unaddressed conversation; `room_say` / invites / leave /
kick / the room panel and mobile room UI exist; and boot migration already
converts legacy chats, collaborations, threads, tasks, workflows, automations
and bot homes into room rows. Unit 9 removes the retired paths and tunes the
speech-volume defaults from measurement.

## Decision

1. **The collaboration ledger is retired.** `collaborations.json` is read once
   at boot as read-only legacy input by `crates/engine/src/collaborations.rs`;
   its rows become ordinary rooms (participants, archive state, provenance,
   summary) through the idempotent migrator. The engine never writes the file
   again. No new collaboration row is created; the legacy RPC names
   (`StartCollaboration`, `CollaborationSay`, `DeclineCollaboration`,
   `CloseCollaboration`, `ListCollaborations`) remain thin compatibility
   aliases over rooms: start creates a room and invites, say posts/wakes in
   the same transcript, decline leaves the invitation, close archives the room,
   list reads rooms back in the old row shape. None copies an outcome into
   another chat or wakes a host conversation. The old collaboration MCP tools
   and prompt section are gone; a room turn exposes the light room tool
   surface (`room_say`, `stay_silent`, `read_room`, `invite_participant`,
   `leave_room`, `wake_participant`, `start_work`).
2. **BotMail mirrors are never written again.** The dead `push_bot_mail`
   writer and its call sites are removed. `MessagePart::BotMail` and the
   `[collaboration from …]` / `[invitation …]` / `BotMail` transcript schema
   stay readable so existing transcripts still render, and the UI keeps their
   old labels; new messages are written once in the room with
   `speakerBotId`. `message_bot` remains a compatibility map onto the direct
   room holding both bots: one utterance, one wake, no sender-chat mirror, no
   reply turn in a separate chat.
3. **The bot tree and the old bot-only panel are removed.** Desktop's sidebar
   is the room list with an explicit Bots directory entry; the old
   `bot_info` pane view (`BotInfo.Pane` / `BotInfo.context`), its panel
   integration, fixtures and legacy tests, the `sessions.collaborations`
   desktop bridge, and the collaboration rows in the bot-thread store are
   deleted. An explicit room always renders the room panel (participants and
   work); bot configuration lives on the bot dashboard (Settings view) and in
   Settings → Bots, which reuse the remaining `BotInfo.Detail` / `Settings`
   components. Mobile already lists rooms and bot profiles (Unit 8).
4. **Speech-volume defaults are tuned from measurement.** §3.6's initial
   values were measured with `crates/engine/tests/rooms_unit9.rs` over the
   real decision service and turn queue (3 bots, eager fixed decision model,
   3 human messages with bot replies). Measured before: 18 decision calls,
   18 bot messages, 6.0 bot messages per human message, consecutive max 6,
   3 pauses, 6457/216 input/output estimate tokens; a four-message 600 ms
   burst produced one decision after 4.37 s. After tuning: 3 decision calls,
   3 bot messages, 1.0 per human, consecutive max 1, 0 pauses, 927/36 tokens;
   the burst still coalesced into one decision after 3.84 s. The tuned
   defaults are: normal/quiet unaddressed bot-message wake cap `0` (lively
   `1`), no decision-model call when the cap is zero (a log row records the
   skipped decision), debounce `2.0 s` / max wait `5.0 s`. Human-message
   caps, quiet mode, the consecutive bot-message limit 6, duplicate window
   10 min, invitation wake once, and thread-result wake to the owner once are
   unchanged. The full table and rationale are in
   `docs/design/chat-centric-rooms.md` §3.6.
5. **Old transcripts, ids and history are preserved.** Migration is one-way,
   idempotent and runs at boot; chat ids, titles, transcripts, archive state,
   task/workflow links and bot homes are untouched. Old collaboration child
   chats become top-level rooms; old labels remain parseable and drawn for
   history even though no new turn uses them.

## Consequences

- One message lives in exactly one room transcript; the structural sources of
  duplication (sender mail mirror, reply-in-another-chat, outcome copy) are
  gone.
- Legacy clients using the old RPC names still work against rooms, but the
  old collaboration MCP tools and bot pane are no longer offered. Old
  `collaborations.json` is backup/history only.
- Rooms with normal verbosity are quieter by default: a bot's unaddressed
  message does not pull another bot in without a mention/reply/strong cue;
  lively rooms still allow one.
- Speech volume remains measurable (`RoomDecider::log` / `metrics`) and the
  defaults are not hard-coded into tests except the documented bounds in
  `rooms_unit9.rs`.

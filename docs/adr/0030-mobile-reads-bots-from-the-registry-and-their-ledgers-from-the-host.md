# 0030 — Mobile reads bots from the registry and their ledgers from the host

- Status: accepted
- Date: 2026-11-30
- Issue: #135
- Builds on: 0022 (a task holds the threads), 0024 (one bot mail shape), 0015
  (a bot's threads are child chats)

## Context

The registry already carries bots and `Chat::bot_id`, so a phone can sync *who* a
bot is. What it could not do is see any of it: `zeron-client` derived a
`WorkspaceSnapshot` and quietly dropped `WorkspaceState::bots`, and a
`SessionRow` said nothing about whether a chat was a bot's conversation, a thread
that bot started, or the person's own. An app had only the title and the prose in
the messages to tell them apart, and a title is not a fact.

The rest of a bot's world — the threads it started, its tasks, its automations,
the waits it holds, its workflow runs — is **device-local host state**. The engine
that runs the bot keeps it (`bot-threads.json`, `tasks.json`, `automations.json`,
`reply-expectations.json`, `workflow-runs.json`) and answers for it over the
relay. It is never synced as workspace rows, and it is authoritative on exactly one
device: the bot's own. A phone that folded those rows into `SessionRow` would be
telling a synced story about device-local state — the row would look the same on a
device that cannot answer for it, and go stale silently.

## Decision

**Bots and rows come from the registry; ledgers come from the host.**

- `WorkspaceSnapshot` carries `bots: Vec<BotView>` (id, name, derived handle,
  device, home, conversation chat, harness/model/reasoning, archived). The handle
  is derived by `bot_mention::handle_of` at read time, never stored: one function
  decides what `@handle` a mention resolves through.
- `SessionRow` carries `bot_id`, `is_bot_conversation` (the chat is the bot's
  conversation chat) and `is_bot_child_thread` (a chat with a `bot_id` that is not
  that conversation). Classification comes from synced metadata, never from a
  title. No ledger field is copied onto the row.
- `zeron-client::host_ledger` holds typed wrappers over the ten host RPCs
  (`OpenBotConversation`, `ListBotThreads`, `ListTasks`, `ListAutomations`,
  `ListAutomationRuns`, `SetAutomationPaused`, `DeleteAutomation`,
  `ListReplyExpectations`, `ListWorkflowRuns`, `MentionBots`). They serialize the
  documented camelCase parameters verbatim — the parameter names are the contract,
  since the host refuses by name what it cannot parse — and decode the MVP subset
  of each row leniently (wire ids and statuses stay strings, unknown fields are
  ignored), so a newer host's rows still cross.
- `crates/mobile` mirrors them as UniFFI records (`BotSummary`, `BotThreadSummary`,
  `TaskSummary`, `AutomationSummary`, `AutomationRunSummary`,
  `ReplyExpectationSummary`, `WorkflowRunSummary`, `MentionBotsResult`) with epoch
  milliseconds, and exposes one call per RPC. `bot_ledger_scope(bot_id)` answers
  *which device* to ask — the bot's own — so the app never guesses.

**Refresh model (encoded, not streamed).** There is no realtime ledger stream in
the MVP. The app pulls:

1. when a bot conversation opens (also `open_bot_conversation`, which makes the
   conversation if the bot has none yet);
2. when the app foregrounds (`on_foreground`);
3. after a mutation it made (`set_automation_paused`, `delete_automation`,
   `mention_bots` — the mutation returns or implies what moved);
4. when the observed chat revision changes (`workspace_revision`).

A pull is idempotent and cheap next to a turn, so a redundant fetch costs less
than a stale row; the rule exists so the app's refreshes are predictable, not to
minimise requests. Bots and chat rows themselves need no such rule: they move with
workspace sync.

**Failures stay distinguishable.** `zeron-client` maps `RpcError::BadParams` to
`ClientError::InvalidArgument` (not `HostError`), which the FFI mirrors: an
unreachable/sleeping host is `HostUnavailable`, an engine that predates the call
is `Unsupported`, a call the host read and refused is `InvalidArgument`, and a
response this build cannot decode is `HostError`. A phone showing "could not reach
your Mac" is a different message from "this engine is too old", and both differ
from a refusal it should not retry.

## Consequences

- The engine is the only writer of its ledgers; the app holds them in view state
  and drops them on refresh. Nothing device-local is written into the synced
  workspace, so two phones cannot disagree about a ledger — they both ask the
  device.
- A bot whose device is asleep shows its last pulled rows and a `HostUnavailable`;
  the next foreground retries. Rows pulled on another device are never trusted as
  current.
- Adding a ledger field is a two-sided change (host row + `host_ledger` decoder +
  FFI record). Decoders are lenient by design so the reverse is not: an old app
  keeps reading a new host's rows as long as the fields it knows keep their names.
- Demo mode has no engine: ledgers read empty, mutations say `Unsupported`. No bot
  exists in the demo dataset, so no screen reaches them.

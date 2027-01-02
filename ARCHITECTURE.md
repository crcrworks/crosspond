# Crosspond — Architecture

Crosspond is a fork of [Zeron](https://github.com/zeronsh/zeron) (MIT). This document is
upstream's specification of record, kept as the fork's too: what it says about the engine,
the shell, the data model and the edge is what Crosspond does. The rebrand (issue #2)
changed names a person sees — window titles, About, onboarding, template and theme display
names, the bundle identifier `sh.crosspond.app` and the `crosspond://` scheme — and left the
machine identity alone: `zeron-*` crates, `ZERON_*` variables, `~/.zeron`, wire and document
ids, and `.zeron-plugin` / `.zeron-template` packages. What the edge and the account
machinery mean for the MVP, and why they stay compiled and functional while local-only
remains the default, is decided in [`docs/EDGE-AND-ACCOUNTS.md`](docs/EDGE-AND-ACCOUNTS.md)
([ADR 0003](docs/adr/0003-keep-edge-and-accounts-optional.md)).

Zeron is a local-first, multi-device controller for coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, fx, Pi, Antigravity, Muse Code). Everything device-side is written in **Rust**, with a **[zgx](https://zgx.zeron.sh)** desktop UI (native Rust host + hot-reloading Luau interface), native **iOS** and **Android** mobile clients sharing a Rust core, and a **TypeScript** Cloudflare Workers + Durable Objects edge for optional multi-device sync and Cloud sandboxes.

**Core pillars:**
- **Local-first with optional CRDT sync:** sessions and workspace metadata are Loro CRDT documents persisted locally in SQLite. When signed in, the same documents sync through Cloudflare Durable Objects; offline local profiles never open online transports.
- **Rust on devices, TypeScript at the edge:** Durable Objects stay TypeScript (decision + evidence: `docs/research/durable-objects-language.md`). Engines, harnesses, sync, layout/math/visual runtimes, and desktop/mobile cores are Rust.
- **ZGX desktop app (`apps/zgx`):** the desktop app for macOS (Apple silicon, macOS 13+), Linux, and Windows is built on `zgx` — a GPU-rendered Rust host running a hot-reloading Luau UI (`apps/zgx/ui/`) with first-class templates, signed plugins, and separated themes. (The earlier GPUI frontend in `crates/ui` has been retired.)
- **Headed or headless:** the desktop app talks to a detached background `zeron-engine` process over localhost IPC; Linux servers and Cloud sandboxes run the same engine headless (`zeron headless`).

## 1. Topology

```
zgx UI (Rust + Luau) ─ localhost IPC ─ engine A ══ DeviceRoom DO relay ══ engine B ─ IPC ─ zgx UI
                                           │       optional edge Worker: auth, rooms, R2        │
                                           ├── optional chat2 sync ── ChatRoom DO (per chat) ───┤
                                           └── workspace registry ─── RegistryRoom DO ──────────┤
                                                                                                │
                                           iOS (UIKit) / Android (Compose) ── crates/mobile ────┘
```

- **Engine (`crates/engine`, binary `zeron-engine`):** pure Rust daemon that runs coding agents, owns auth, terminals, repos/worktrees, checkout-diff sync, local previews, plugin verification/services, MCP tools, and Loro doc hosting. Fully functional headless.
- **Desktop UI (`apps/zgx`, packaged as `zeron`):** zgx viewport rendering engine state over local WebSocket IPC (`127.0.0.1`). Does not link the engine. Organized around **spaces** (device + folder pairs, grouped by git repository identity in the sidebar) with multi-pane split chats (up to 6 side-by-side in the default **Zeron v3** template, or single-page in **Zeron v2**), a session companion panel (files, git changes, terminals, browser, previews), customizable templates, signed plugins, and data-only themes.
- **Mobile clients (`apps/ios`, `apps/android`):** peer devices over the edge DOs built on one shared Rust mobile core (`crates/mobile`, UniFFI). No agent runs on the phone; Rust handles sync, markdown/text layout, virtualization, and terminal emulation while Swift (UIKit) and Kotlin (Jetpack Compose) paint and handle gestures.
- **Edge (`edge/`):** TypeScript Cloudflare Worker + `ChatRoom` DO (per chat, `chat2` row protocol; legacy `SessionRoom` DO remains deployed only for pre-cutover clients) + `DeviceRoom` DO (per device) + per-user `RegistryRoom` DO + `PreviewRoom` DO + R2 attachments. No Postgres, Hono server, or WebRTC signaling stack. Crosspond has no accounts (ADR 0083): only a Cloud machine's enrolled key reaches these rooms from a shipped client, and a paired host serves the same rooms itself (ADR 0038).
- **Cloud (`docs/design/cloud-device.md`):** a checkout option — a session in any project whose GitHub repository the Zeron GitHub App reaches can run on its own hosted sandbox, with Cloud's own providers — an ordinary headless engine provisioned per session by the edge's `CloudAccount` DO + Workflows behind a provider-neutral sandbox interface, sleeping when idle, authenticated with its own device key (runner tokens scoped to that one session's device), and fed provider credentials by the separate service-binding-only `zeron-vault` Worker (`edge/vault/`, one Durable Object per account serializes refreshes, so parallel sessions never race a refresh token).

### Headed / headless
Packaged releases ship the ZGX app binary (`zeron`) alongside the engine helper (`zeron-engine`, built from `apps/zeron`):

- **CLI dispatch (`crates/cli`):** `zeron` handles `--version`, `update`, `daemon`, and help directly, and delegates engine subcommands (`headless`, `login`, `logout`, `status`, `plugin`, `template`, etc.) to the bundled engine helper beside it (`zeron_cli::Engines::Helper`): `Crosspond Engine` inside `Crosspond.app/Contents/MacOS/` on macOS (an install upgraded across the rebrand's `Zeron Engine` is started too), `zeron-engine` beside `zeron` on Linux, and `beta/<version>/engine/zeron.exe` on Windows. The standalone `apps/zeron` `zeron` binary links the engine in-process (`Engines::InProcess`) for headless CLI usage and opens no window.
- **Windowed launch (`apps/zgx/src/engine/manager.rs`, `crates/launch`):** if an engine is already listening on the IPC port (`27654` / `~/.zeron` in release builds; `27871` / `~/.zeron-staging` in dev builds by default), `zeron` connects to it. Otherwise it spawns the background engine detached (own session/process group, no inherited pipes) so on macOS privacy permissions stay attributed to the app and no background-item approval is needed. Closing or quitting the app leaves the engine and all running sessions alive. The app reconnects if the connection drops, stops the engine only to switch runtime mode (sign-out, local↔synced switch), and after an app update the engine restarts into the new bundle once no run or terminal is live (`SupersededRestart`). The engine exits once idle if its app is moved to the Trash or uninstalled, and rotates its log to `.old` past 64 MB.
- **Updates from another device are transactions** (`crates/update/src/transaction.rs`, `crates/engine/src/update_trial.rs`). The installed version changes in one step, only once a new version has proved it's ready: `app/current` on Linux, an atomic bundle swap on macOS, a rename on Windows. Until then every start runs the old version, which is how a new binary that exits, hangs, or loses power gets undone. The old version copies the SQLite stores, leaves a watchdog, and hands over; the new one holds back what it can't take back (resuming chats, queued messages) until it has committed. A failed trial restores the stores, and `UpdateStatus.update` says which happened under the id `ApplyUpdate` answered with. Only the SQLite stores roll back. Provider CLIs update under running chats where their installer keeps old files (`UpdatePlan::while_chats_run`), and wait otherwise.
- **Desktop notifications** are the engine's (`desktop_notify.rs`, advertised as `desktop-notifications-v1`): finished runs, questions, failures, connection loss, and agent updates keep arriving with the app closed. Preferences come from the app's settings; "only in the background" uses window focus the app reports (`SetViewportFocus`), and clicking a banner opens the chat via `zeron://notification/…` (`apps/zgx/src/links.rs`). The app plays chimes using the same baselines.
- **`zeron headless`** — engine only. A clean installation immediately serves its local profile over localhost IPC; when a saved account selects the synced profile at startup and a bearer is available, it also hosts its `DeviceRoom` for remote control. A VPS can run this while a laptop's UI or phone drives it.

### Local-first workspace profiles

Authentication and workspace selection are deliberately separate state machines:

- `AuthState` is live credential state. There is no account (ADR 0083): a local engine is `SignedOut`, and a Cloud machine is `SignedIn` with its enrolled identity.
- `WorkspaceScope` is the immutable storage and transport boundary captured once at engine startup: `Local`, `Synced`, or explicit `Development`.

The engine never re-resolves an open store because `AuthState` changed. This prevents a sign-in, token refresh, or revocation from silently swapping databases or attaching online transports to a runtime that started local-only.

| Startup condition | `WorkspaceScope` | Online transports |
| --- | --- | --- |
| No account, no dev bearer (every install) | `Local` | Disabled |
| Enrolled Cloud machine (`runner.json`) | `Synced` | Enabled with its own bearer |
| Explicit non-empty dev bearer (`ZERON_EDGE_TOKEN`) | `Development` | Enabled |

A `session.json` left by a build that had accounts is ignored, never migrated
(ADR 0083). `zeron login` says there is nothing to sign in to; `zeron logout`
removes that leftover file; `zeron status` reports the scope a new engine would
select.

Every captured scope resolves a profile, and nothing about an account gates assembly (ADR 0042): a local engine opens a runtime — and, when configured, the direct-sync listener beside it — and says so (`engine profile resolved workspace_scope=…`, then `engine core assembled`). An open store is never swapped. `Engine::assemble_runtime` is where the direct-sync listener and every store begin. Running an engine as a direct-sync host — environment variables, the profile it needs, and how to check one — is [docs/direct-sync-host.md](docs/direct-sync-host.md).

The resolved profile selects the session snapshots, registry snapshot, run journals, and attachment cache that may contain workspace data:

| Scope | Store and journals | Uploads |
| --- | --- | --- |
| `Local` | `{data_dir}/profiles/local/` | `{data_dir}/profiles/local/uploads/` |
| `Synced` | `{data_dir}/orgs/{org_id}/{user_id}/` | `{data_dir}/orgs/{org_id}/{user_id}/uploads/` |
| `Development` | `{data_dir}/orgs/{org_id}/{user_id}/` | `{data_dir}/orgs/{org_id}/{user_id}/uploads/` |

The synced and development store roots preserve the historical cloud layout while their attachment caches are account-scoped. Local identity lives in `{data_dir}/local-profile.json`; its UUID is stable across restarts and is not an account or development identity.

Older releases wrote every synced and development attachment to `{data_dir}/uploads/`, and persisted those absolute paths in transcripts. On upgrade, the first synced or development account that opens this legacy cache claims it in `{data_dir}/legacy-uploads-owner.json`. That account may read the cache as a compatibility fallback, but all new staging and commits use its account-scoped uploads root; other accounts cannot read or write the legacy cache.

Device identity and machine resources remain device-scoped under the common data directory: `device-id`, repository registration, managed worktrees, agent credentials/accounts, plugins/templates/themes, and UI settings. They are available across profiles, but they do not contain or expose another profile's transcripts or attachments.

#### Privacy boundary and follow-ups

Local sessions are never silently uploaded, imported, linked, or deleted when a user signs in. Local attachments remain jailed under the local upload root and are not readable through the synced attachment cache. Returning to local-only mode reopens the same local identity and data.

##### Remote workspace file trust boundary

Devices authenticated to the same synced account are trusted peers for remote workspace control. A peer may send relay-forwarded workspace file requests to the device that owns a checkout; the owning engine resolves the target and enforces workspace-relative path, containment, symlink, and write-conflict checks before touching its filesystem.

Ignored-file visibility is not an authorization boundary. A remote peer may request ignored entries and then read or write them, including potentially sensitive files such as `.env`, when `includeIgnored` is enabled. `.git` remains unavailable regardless of that option. Zeron intentionally does not maintain a filename denylist because it would be incomplete and could imply a security guarantee it cannot provide.

If authenticated devices must no longer trust one another with the full workspace, that policy must be enforced by the owning engine for remote requests. Hiding entries only in the UI is not a security control.

Deferred product work in this area:

1. Explicit session selection and copy between local and synced profiles, including attachment copying, provenance, and conflict behavior.
2. Browsing both scopes simultaneously or switching the visible scope without restarting the engine.
3. A supported self-hosted backend contract covering authentication modes, room APIs, authorization, persistence, and blob storage. Current endpoint and bearer overrides remain development/deployment seams, not a promised compatibility surface.

## 2. Data model — all Loro

Two persistent doc kinds. When sync is enabled, session docs ride the `chat2` row protocol (Loro updates as append-only rows + Range-resumable checkpoints, `ChatRoom` DO) and the registry rides its own row-frame protocol; local-only profiles persist the same docs without joining rooms:

1. **Session doc** (per chat) — the transcript + durable command queue (`crates/doc`): `meta` map, `messages` list (parts as list-of-maps with **LoroText bodies** — the measured 1.03× oplog shape; never LWW value rewrites), `commands` list with ledger rules 1–3 (append-only per-device entries; host-only outcomes; dedupe/TTL/supersede evaluation). Continuation splitting at 256 KB, render-only tool parts (full inputs stay in the host's local run journal), tail/diff sidecars. Constants: `STREAM_COMMIT_MS=120`, `DO_FLUSH_MS=5s`, compaction at 8 MB, retain 30 d, tail 64.

2. **Workspace registry doc** (per profile) — the `registry1` snapshot stores spaces (`id`, `deviceId`, `path`, `name?`, `gitDetected`, `checkoutId`, `repositoryId`, `createdByChatId?` — the chat whose agent registered it, ADR 0057), the chats index (`id`, `deviceId`, `title`, `summary`, `archived`, `cwd`, `branch`, `checkoutId`, `spaceId`, `lastSeenAt`, `unreadCount`, `lastMessagePreview/At`, `titleAuto`, `config`), devices, session-status rows, and checkout-diff summary pointers. A space is a device+folder pair in the active profile; the owning device's `SpacesSync` stamps git presence so branch pickers and the diff sidebar can gate without another RPC, plus a repository identity (the trunk's root commit, so renames, transfers, and remote spellings don't split a repository; a shallow or empty history falls back to the normalized origin remote, then a device-scoped common-git-dir hash) that groups clones and worktrees of one repository in the sidebar's project mode. Local scope keeps the registry entirely in its profile store. Synced and development scopes join `/registry/{orgId}/ws`, backed by the private per-user room `reg1/{orgId}/{userId}`; rows are never visible to every member of an organization.

   Writer discipline: each device writes its own device and session-status rows, rows for chats it hosts, and git stamps for spaces it owns. Creates, renames, archives, and seen marks are LWW sets accepted from any device. `deleteSpace` tombstones the space and every chat/session row in it in one commit. Presence uses ephemeral room frames rather than durable heartbeat writes.

   *Why one registry and not N tiny docs:* the sidebar needs one subscription for the whole list (grouping, resort animations, unseen markers). Its rows contain indexes rather than transcripts, so one local snapshot and, when enabled, one room connection remain bounded and cheap.

3. **Mirror layer (`crates/doc`)** — typed Rust structs over Loro with incremental application of `doc.subscribe` diffs into cached state (avoiding O(transcript) re-hydration per change) and per-entry change deltas streamed over `WatchDocMessages`.

### Command plane
Send/steer/interrupt/respondInput are durable command entries in the session doc (`QueueCommand`), executed by the chat's **host** device (executor gated on chat ownership; mark-processed BEFORE execute; steer with no live run dispatches as the next turn). Offline sends queue in the doc.

### Bot turn queue (machinery turns)
A bot is woken by machinery, not by the person (ADR 0004, ADR 0005). Such a turn is a row in a profile-scoped `bot-turns.json` (`crates/engine/src/bot_turns.rs`), written durably **before** anything acts on it, and drained by one engine task: the oldest turn of each chat, retried with a bounded backoff while that chat is busy (deferred, never dropped), and settled only after `DocHost::deliver_wake` accepted it. Exactly-once comes from the row's id being the doc message id: the row is marked claimed before the hand-over, and at boot a claimed row whose message is in the transcript is settled (its run, if it died, is boot recovery's) while one whose message is not waits again. Turns carry a label — `[message from …]`, `[reply from …]`, `[declined by …]`, `[result for …]`, `[mention]`, `[owed]`, `[undelivered to …]` (`crates/proto/src/bot_turn.rs`) — on the first line of the message, in the transcript and the prompt alike; bodies are quoted against forged labels, and the bot's prompt (assembled by `BotStore`) tells it the label is machinery to be neither quoted nor answered. `WakeBot` writes a turn; `ListBotTurns` shows what is still owed.

### Bot-to-bot mail
**Collaboration threads (ADR 0036):** work two bots do together has one shared transcript rather than mail interleaved into each side's conversation. A host bot calls `StartCollaboration {title, brief?, members}` from its own conversation: the engine makes a chat of that conversation (same device and project, `parentChatId` = the host's conversation, `ChildKind::Collaboration`) and a collaboration row beside the turn queue — host, members (`invited` / `member` / `declined`), whose turn it is (`speakerBotId`), bot turns spent, and a `turnBudget` of 12. Each invited bot is woken there by one `[invitation from <host>]` turn; it joins when it first speaks, or answers with `collaboration_decline` and the host reads `[invite declined by <bot>]`. What a member says is its run's final assistant text — an ordinary chat's utterance, drawn as that member's speaker card — and `collaboration_say {to, text?}` is the addressing and hand-off: a turn is addressed to exactly one member — `[collaboration from <sender>]` — and wakes only that bot, which is why two bots cannot talk past each other. `text` is optional and normally absent (a short note the member must read as addressed words); a turn whose label carries no words is a hand-off, and the addressee reads the sender's own message above it (issue #254). Identity follows the bot, not the chat: a run in a collaboration takes `ZERON_BOT_ID` from the ledger's speaker (never the chat's host), gets that bot's prompt plus the collaboration section, runs on that bot's own binding (harness, model, effort, sandbox, access), in that bot's own home folder, with the skills attached to it and its MCP servers — not the host's — is marked `ZERON_COLLABORATION`, and is not offered the tools that need a bot's own conversation (mail, threads, tasks, automations); the thread grants a voice, not that authority. A question between members uses ADR 0027's wait in the thread itself: `collaboration_say {expectsReply}` asks, the recipient's turn says to answer in its final text and hand the turn back with `collaboration_say {reply, expectationId}` (or decline with `decline_reply`), and `reply_expectations` lists the thread's waits — no `message_bot` into either conversation. Each assistant entry the run writes carries `speakerBotId` (the member whose turn it was), so the app attributes two bots' speech in one chat by name on desktop and mobile; the chat's own `botId` stays the host. A person's message in the thread gives the turn to the member they named (`@Bo`), else the host, and restarts the breaker. At the budget the next turn is refused, the thread pauses once, and one `[collaboration over budget: <title>]` turn tells the host in its own conversation. `CloseCollaboration` (host only) closes the row and archives the chat; membership stays on record. The row's `outcomeMode` — declared by the host at open time (`StartCollaboration {outcomeMode}`, `input` by default, and only the opener can know) — says what the outcome is *for*: `input` wakes the host in its own conversation with `[collaboration closed: <title>]`, the reason and the thread's last words, and the host integrates and reports; `passthrough` is the pure delegation (the other bot owns the question, its answer is the person's answer), so the close itself is the answer — the engine writes the closer's last words into the host's own transcript as the host's close, quoting them and naming the thread and its chat, and no model turn runs after it (issue #303, ADR 0058). The surface is a mechanical, attributed quote in the host's voice, never collab content leaking into a DM (issue #159). An ending without an outcome — a declined invitation, a stopped or failed last turn, a chat the person archived, a thread nobody spoke in — wakes the host either way: silence is not an acceptable end, and the person's next message wakes the host as usual. The app draws a collaboration turn as that member's speaker card and a decline or pause as a backstage notice row (ADR 0032). A person naming a bot in a chat is not a collaboration: their `@Bo` keeps issue #7's `[mention]` turn, answered in that same chat, and never opens a thread. One-to-one delegation is not a collaboration either (issue #470): a bot hands work to one bot with `message_bot` into one of *that* bot's own chats (`chat`/`chatId`, `createChat` on the first message), and continues it in the same chat — a chat of the target's, not a shared thread and not a guessed main conversation. A collaboration thread is the shared surface for what genuinely involves several bots or the person following along, and its tooling, prompt section and identity rules are unchanged. The app shows a collaboration thread where the threads of a conversation stand: the bot pane's Running card while it is open and its All threads archive with the closed ones, marked with its members' glyph and count, and its row opens the shared chat (ADR 0052) — never a row of the sidebar's tree (ADR 0043).

**A turn nothing is running is settled, never left loading (ADR 0054, issue #269).** A chat reads as loading only from its session row, and nothing else in the app asks whether a turn is really running: the liveness heartbeat answers "is the engine alive" and the quiesce watchdog is retired for the drivers that end a turn themselves, so a harness that hangs with its process alive — or a status row that outlived its run — left the row `working` with nothing behind it, and Stop then tore down a runtime that was not there and returned without touching the row. One slow task reconciles what the engine thinks is in flight against what is actually running it (`crates/engine/src/turn_reconcile.rs`, once as soon as the engine is up — boot recovery has run by then — and once a minute after that): a turn whose known agent process is gone from the process table, or that has shown no sign of life for 45 minutes (3 hours while it holds work of its own — an open tool call, a pending question, background subagents), or a row still reading as in flight with no run behind it, is settled with a `Done{Errored, error}` injected into the run plus its cancellation token: the entry is stamped, the journal closes, the row settles `errored`, and the reason stands in the transcript — never an auto-resume, since reviving what hung would repeat it. A Stop whose chat has no live run but a row still reading as in flight settles that row `Interrupted` then and there instead of returning `false`. The collaboration ledger carries the ending too (`lastTurnFailure {kind: stopped|failed, botId, reason, at}`, written when the person's Stop is issued over a turn actually in flight and cleared when the thread moves again — a turn addressed, a bot speaking, the person writing; the teardowns no person asked for — a config restart, a deleted space, a shutdown — settle the row without naming it a stop), and the app draws that thread `cancelled` or `failed` rather than open and running; boot recovery writes it for a journal it cannot resume, except where the turn had already finished and only a parked session's subagents journaled on past its `Done`. A stop of a host conversation's own turn still delivers the reports its closed threads owed it (queued for its next turn, deferred by the paused queue, never dropped).

Loose, natural-language, asynchronous conversation between bots is first-class (ADR 0008). A bot writes with `MessageBot {bot|botId|name, text, reply?, fromChatId?}`, which resolves the recipient (id, unique id prefix, else exact name), refuses by name what cannot land (unknown, archived, an ambiguous name, a conversation archived or hosted elsewhere, a sender that is not a bot's own conversation), and **enqueues a turn** in the recipient's queue rather than delivering it: the sender's call returns at once and never waits. The recipient is woken with `[message from <name>]`; its own answer, sent with `reply: true`, arrives in the sender's conversation as `[reply from <name>]`. A message whose recipient goes away between the send and the delivery comes back as `[undelivered to <name>]` in the sender's conversation, never a silent drop. `ListBots` is the address book an agent reads; both methods are on the agent-scoped allow-list, and the engine signs the message with the calling chat's bot (`ZERON_BOT_ID`: the bot whose words these are — its own conversation, or the member whose turn it is in a collaboration thread — never the host of a chat it merely started or was invited into). The app shows a bot's mail as **that bot's speaker card**, on the page by default — the label itself hidden, and the machinery note a question carries (`[reply requested: …]`, its id and the tools that close it) cut from what the reader sees — only in a chat whose row carries a `botId` (a bot's own conversation; transcript entries never name a bot), never in the person's own text that happens to start alike (ADR 0021, ADR 0026, ADR 0029).

### A bot's question: the expectation ledger and the waiting rows (ADR 0027)

Delivery is durable (above); an **answer** is now durable too. `MessageBot
{…, expectsReply: true}` writes a `zeron_proto::ReplyExpectation`
(`crates/proto/src/reply_expectation.rs`) into a device-local
`reply-expectations.json` beside `bot-turns.json`
(`crates/engine/src/reply_expectations.rs`, atomic writes, closed rows pruned to
the recent 2000): both bots and their conversations, the `messageTurnId` it
belongs to, a one-line subject and the question's words (bounded, for the row
that opens to them), a status (`pending`, `answered`, `declined`, `cancelled`,
`undeliverable`), a `checkAt`, how it closed, and its wake count.
The queued turn carries the expectation's id, and the hand-over appends a
`[reply requested: <id>]` block **after** the quoted body, so another model's
text can never forge it. The block names the id, the closing tools
(`message_bot` with `reply: true` + `expectation_id`, `decline_reply`) and the
rule that silence is not a decline.

Closing is exactly once and only by the pair: by `expectationId` (a question
from that sender's conversation to this one), or the *one* open wait between the
two conversations — two is ambiguous, and nothing is closed. `DeclineReply`
closes as `declined` and queues one `[declined by …]` turn in the asking bot's
conversation; `CancelReply` lets a sender close its own wait (the recipient is
not told); a message the turn queue gives up on closes its own wait as
`undeliverable`. One watchdog raises an `[owed]` turn onto the asking bot's
queue when a wait passes `checkAt`, then moves `checkAt` out by 30 minutes and
counts the wake, so a quiet question is raised once per window — and never while
either conversation is live or the previous wake is undelivered. Wording the
question is the bot's business; the engine only keeps the row.

`ListReplyExpectations` is the read: an agent sees the waits of the bot whose
conversation is calling, the app sees all rows. The app draws each open wait as
a **backstage row** above a bot conversation's transcript (`ds/backstage`, ADR
0026 — the same row, fold and ink as the machinery) in the transcript's own
column and measure: the awaited bot's name, the question in one line, the age
where a backstage row keeps its time, and, opened, the question as it was sent.
It is coordination state, not a working state — no spinner, and it sits outside
the scrolling rows, so it never yanks a reader who is scrolled up and never
counts as a second working line (ADR 0024). Its endings are read where the
conversation is: the answer arrives as `[reply from …]` and draws as the
answering bot's speaker card (ADR 0029), while a decline (`[declined by …]`), an
undelivered message (`[undelivered to …]`) and an overdue wait (the bot's
`[owed]` turn) are the transcript's own backstage rows. A cancelled wait simply
leaves; an overdue one only gets older (the bot is raised with `[owed]`).

### A bot's chats: identity, conversations, work (ADR 0037)
A bot is an identity; the chats it owns are conversational contexts; the chats it starts are workrooms. `Chat.botChatKind` says which a bot-owned chat is — `"chat"` for one the person talks to it in (any it has, including the chat its legacy `Bot.conversationChatId` still names), `"thread"` for a worker `SpawnBotThread` started, and `"background"` for its one hidden background chat (`bot-inbox-<botId>`), where automations, mail, mentions, commitments and thread results run without adding a transcript a person reads (ADR 0074, Phase 3). Absent, every row written before the field reads as the rule it replaces: the main conversation is a chat, any other chat of the bot is a thread, so an upgrade rewrites nothing and moves no transcript. `Chat::is_bot_user_chat(main_conversation)` / `is_bot_user_chat_of(bot)` is that rule's one reading, and the sessions, the bot's prompt, the model default gate, the warm start's home folder and the RPCs all ask it instead of comparing ids. `NewBotChat {botId, title?, chatId?}` makes one more (the sidebar's `+` — which first opens an additional chat of the bot that has nothing said in it yet, ADR 0045), on the bot's device, with the bot's configuration and home folder, marked a chat from its first row; its name is the engine's placeholder (the bot's name and the chat's number, `titleAuto`) until the chat's first turn names it from that turn's words, through the same titler as any chat — an empty chat keeps the placeholder, and a person's rename clears the mark and always wins (ADR 0049). A chat renamed to empty is no name, not a name of nothing: a bot's additional chat takes its placeholder back — the number it was made with, recorded on the chat's row when it was made (`Chat.botChatNumber`), so clearing an older chat cannot take the newest chat's number — while any other chat is left untitled for its next turn to name (ADR 0053); `SetBotBinding` writes every user-facing chat of the bot, because the binding is the bot's. Each chat runs the bot's whole identity — prompt, memory, skills, MCP servers, instructions and binding — in its own transcript, session and turn ordering, with memory shared because memory is the bot's. Routing follows the chat the work was asked in: a question is recorded against the bot with the `sender_chat_id` it was asked in, an answer lands in that chat while it is still a live chat of the bot, and a thread's `[result for …]` turn goes to the chat that started it. Work nobody asked for from a chat — an automation's slot, mail from another bot, a mention, an owed commitment, a thread with no chat named — goes to a chat the person already reads the bot in, or to the bot's background chat when there is none, and never opens one (ADR 0074, Phase 3). The sidebar draws a bot's additional chats under the bot's row — its main
conversation is that row itself, so it is no row under it (ADR 0045) — and
keeps them all out of the person's own list (`SessionRow.is_bot_user_chat`);
threads are execution internals and are no row of the sidebar at all (ADR 0043)
— a thread's work is read in the chat that started it, through the chat's
Subagents tray and the pane's archive. A bot's chat row keeps the corner every
row keeps: its state at rest and, under the pointer, its archive, the shell's
own path that moves off a chat archived while it is open — one archive for the
tree's rows, the person's chat rows beside them and the bot tree's alike (ADR
0046, ADR 0047). Every row of the tree also opens a menu on a secondary click:
a chat's is the Chat section's own session menu, by the chat's id, so a chat is
renamed, pinned, copied, moved, archived and deleted the same wherever its row
stands; the bot's own row takes that menu's bot-meaningful subset — its own
rename, its main conversation's Copy, stopping a wait — and none of the list's
pin, sections, archive or delete (ADR 0048).

### A bot's child threads
A bot hands work to threads of its own (ADR 0006). A thread is an ordinary chat on the bot's device carrying the bot's `botId` (identity and `MEMORY.md`, never `BOTS.md`), parented by the chat that started it (any of the bot's chats, ADR 0037), configured from the bot's binding (or from the subbot it names, below) — so run journal, recovery, worktrees and diffs apply unchanged, and a project thread gets a fresh `WorktreeSpec` at drain time. `SpawnBotThread {botId, brief, title?, project?, device?, subbot?}` writes the row
(this is the spawn the `model` refusal below is about: the parameter is gone —
ADR 0054) (`bot-threads.json`, `crates/engine/src/bot_threads.rs`) before anything runs; one supervisor sends each brief (`sentAt` marked first, the `Run`'s `message_id` the thread's own, so a restart sends it once) and, when the child's turn ends, queues a `[result for …]` turn in the chat that started it through `BotTurns` — the same durable queue, so it defers while the bot is busy and arrives exactly once. A thread runs where it was placed at birth (ADR 0030, issue #90): `device` names another of the account's computers, and the child chat's row then carries that host, so *that* engine drains the brief and makes the worktree, while the row, the supervision and the result turn stay in the bot's engine. Omitted, the thread is hosted by the bot's own device, as before. A placement is checked when the row is written — the device must be known, not Cloud (deferred), not a phone (no engine runs there) and online within the 70 s window `list_devices` reports — and refused by name otherwise, so a bot learns an unreachable machine now instead of queueing a thread that may start someday. The send is the same durable local write either way (`queue_command`), carried to the host by chat2's rows or the peer escort and deduped there by the client-minted command id, and the supervisor reads the reply only once the child's transcript has caught up: a remote child's turn-ended signal (the registry) and its words (chat2) are different channels, and reading on the first alone reports an empty result. `create_thread` is the bot's tool, offered only where the engine stamps `ZERON_BOT_ID`, and it can start a thread only **as that bot**: both methods are on the agent token's allow-list (a bot's run has to reach them), and the engine replaces the caller's `botId` — and the conversation the result goes to — with the bot whose chat is calling, refusing any chat that is not a user-facing chat of that bot (a child thread carries the bot's `botId` but is not one, so a child starts no grandchild). The brief discipline (one paragraph, link state, leave the approach) rides the bot's prompt, not a parser. Fan-out is bounded and refuses by name: 6 threads open per bot, configurable per device and per bot (issue #406), and a settling thread gives its slot back. There is no per-turn cap (issue #453): it refused ordinary work — a thread restarted as another subbot, a `start_task` after a `create_thread` — and the open cap already bounds a runaway loop. `ListBotThreads` is what the archive (ADR 0016) and the composer's tray rows (ADR 0015) read.

### A bot's subbots: named identities, and the bot itself (ADR 0046)
A bot can act in a thread under a narrower identity than its own: a **subbot**
(`crates/proto/src/subbot.rs`) — a bot-shaped entity that owns a home, a model
configuration, a skills and MCP attachment set, instructions and memory, and that
never speaks to the person (no row in the person's bot list, no chat anyone types
in; it acts in threads, and those threads report back to the bot). Its
capability is an intersection, not a grant: `Subbot::skills_for` /
`mcp_servers_for` clamp its list to the acting bot's, so a shared subbot can
never reach past the bot it runs for, and `readOnly` builds its runs read-only —
a reviewer is least capability by construction. A subbot's home is bot-shaped and
lives in the same root (`{data}/bots/<id>`: `BOTS.md`, `MEMORY.md`, `memory/`),
so the memory index, the home-relative chat cwd and the skill sync work for it
unchanged; a subbot's id may not collide with a bot's, refused when the row is
made — in both directions (`CreateSubbot` refuses a bot's id, `CreateBot` a
subbot's) and for the `<botId>:worker` shape, which is a bot's reserved worker.

The row is a registry row (`subbots`, `crates/doc/src/registry.rs`), so it syncs
and survives a restart with the chats: `{id, name, description?, scope,
ownerBotId?, deviceId, home?, model, memory, skills, mcpServers, readOnly,
doneAt?, createdAt, updatedAt}`.

`description` (issue #452) says **when to use it**, in the person's words — one
sentence on one line, at most `MAX_DESCRIPTION_BYTES` (500), trimmed and `None`
when empty. Whitespace is collapsed to single spaces (`Subbot::one_line`), both
when the row is written and again where the prompt renders it: a description is
interpolated beside the subbot's name in the bot's own prompt, so an interior
newline must never be able to fabricate a section there, whichever surface (or
older peer) wrote the row. **The name gets the same rule** (`subbots::clean_name`,
and `subbots_listing` again at render): it sits on that same prompt line, so a
name is one line too — collapsed rather than refused, since "Umi's reviewer" with
a stray newline is still the name.
It is the line a parent bot reads beside the name: `BotStore::assemble` lists the
subbots a bot may run (its own and the shared ones, retired ones left out;
there is no synthetic worker) in its own conversation's prompt, with each one's
`name`, `description` and `readOnly`, the same way skills introduce themselves —
so a bot can name a specialist on `create_thread` instead of guessing from a
name. `ConfigureSubbot {description}` writes one and `clearDescription` takes it
away.

`SubbotScope` is ownership: `own` means the bot `ownerBotId` names may use it,
`shared` means any bot may. Its model configuration is the explicit choice ADR
0046 asks for — `SubbotModel {inheritParent, binding?}`, the parent's binding by
default and a concrete catalog binding when it does not inherit — and the
registry stays the device catalog the choice is picked from.
`CreateSubbot / ListSubbots / ConfigureSubbot / SetSubbotDone` are the IPC
(`crates/engine/src/rpc/subbots.rs`); each resolves its target by id, a unique id
prefix or a name, and **refuses by name** — an unknown subbot, another bot's own,
a name that is ambiguous, a model configuration that names no model, a skills or
MCP list past the parent's ceiling, a retired subbot — never a silent fallback.

A thread runs **either as its bot itself or as a named subbot** (issue #639):
there is no synthetic `worker` identity, no `Subbot::worker`, and no worker row
in any subbot listing. A thread that names no subbot, or a workflow role that
binds none, runs as the bot itself. What its threads run then is the bot's own
`threads` setting (`Bot.threads`: an optional model binding that follows
`bot.backend` when absent; bot-level read-only was removed, so its own threads
are write-capable), migrated once from any stored legacy `<botId>:worker` row's
model and tombstoned. The
`worker` name stays reserved as a **legacy alias for the bot itself**:
`subbot: "worker"` (any case) and `<botId>:worker` resolve to no subbot in a
spawn, clear a role binding's identity, and a worker id on an old chat reads as
the bot's own words. A stored legacy worker row is skipped as a name and
migrated away. `Chat.subbotId` is written only for a named subbot; absent means
the bot itself.
`SpawnBotThread {…, subbot?}` resolves the identity when the row is written:
a named subbot runs in its own home with its own instructions (its
`BOTS.md` is its identity, and it has no conversation to read them in), its own
memory (memory writes route by actor — `DocHost::run_bot` is what the prompt,
the sessions' capability check and `memory_search` read), and its own model
configuration, so a spawn names no model beside it: a `model` parameter is
refused by name, pointing at the subbot's own configuration (ADR 0054). A thread
of a workflow run is the exception: it stands where the run works (ADR 0057), so
a reviewer reads the checkout the work was done in, while its identity, skills
and memory are still read from its home by path. A subbot's home
is made on its own device, and a thread placed elsewhere is refused by name.
A subbot's `readOnly` is enforced, not merely stored: the child chat is born with
`SandboxLevel::ReadOnly` as its config *and* every dispatch clamps the run
(`DocHost::harness_for_turn` → `apply_subbot_capability`, `crates/engine/src/
doc_host.rs`), so a chat row loosened later — or a run rebuilt from the row after
another device takes it over — is still narrowed. The clamp only ever moves
toward less capability, and nothing that reaches a chat can widen a read-only
subbot's run. A legacy `worker` row has no fields of its own to edit: issue #639
moved its model into `Bot.threads`, dropped its removed read-only flag, and
tombstoned it, and the reserved `worker` name is a legacy alias for the bot
itself rather than a configurable row.
**Memory is part of the definition, not a property of its folder** (ADR 0046,
amendment 2026-12-03): `SubbotMemory` is `off` (nothing at all, the default: a
subbot's home is made without a memory index and its prompt says so rather than
leaving it to read as an empty memory), `inherit` (the parent bot's `MEMORY.md`
and `memory/`), or `own` (its own home, kept across tasks; when it is shared,
what it learns about one bot's sites is filed under `memory/<botId>/` so it never
follows the subbot to another bot). The run's `cwd` still
follows the identity's home while its memory comes from `DocHost::run_memory`, so
`memory_search` answers for the policy — the bot's memory for an inheriting run,
the subbot's own for an `own` one, and a refusal **by name** for `off`, since an
empty listing would claim it knows nothing. `CreateSubbot` accepts `memory` like
`model`; the legacy `worker` alias is refused by `ConfigureSubbot` because it is
the bot itself (its threads setting is on the bot).
**Done is a lifecycle, not a delete**: `SetSubbotDone` stamps `doneAt`, the row,
its home and its memory stay as reference, and nothing new starts under it.
`SetChatSubbot` carries the identity on the chat row, which is what a thread
placed on another device resolves its actor from (ADR 0030).

Who makes them: the person in the app, or the settings bot in its own
conversation, from `create_subbot`, `configure_subbot` and `set_role_binding`
(issue #306, below). An agent caller reaches that surface only there, exactly
as for `CreateBot`; every refusal — a taken id, another bot's own, the
reserved `worker`, a skill outside the parent's ceiling — is the RPC's, so the
two surfaces cannot disagree about what a subbot may be.

### A bot's memory: `MEMORY.md` is the index, `memory/` is the store
A bot's durable knowledge is two layers (ADR 0011, issue 28). `MEMORY.md` in its
home is the *index*: decisions and their reasons, the person's preferences,
where things live, lessons and gotchas — it is injected whole into every turn's
prompt, so it stays short. The knowledge bodies are plain markdown files under
`memory/`, one topic per file — at any depth (a `memory/projects/gateway.md` is a
walked topic), written **only** by the bot with its ordinary
file tools (`BotStore` makes the folder with the home; nothing in the engine
writes memory). One topic per file also keeps concurrent writes rare, so the
worst case is one file's write. The prompt's `## Memory` listing comes from the
same walk as the index (`bot_memory::topics_under`), so the bot is told about
exactly the files `memory_search` can find.

The engine's only stake in the folder is a derivative: `crates/engine/src/bot_memory.rs`
keeps a SQLite FTS5 index (one row per file, replaced whole when the file
changes) in `{data_dir}/memory-index.sqlite3`, watched through the shared
`FsWatchHub` on the bots root, debounced, swept on a 60 s tick as well (the
watch's dirty flag is taken with each sweep, so an idle folder waits the tick
rather than re-walking), and
rebuilt from a walk at any time — the files are the truth, so deleting the index
costs a rebuild and nothing else. Bots reach it through `MemorySearch
{botId?, query, limit?}` (the `memory_search` MCP tool, offered only where the
engine stamps `ZERON_BOT_ID`), which sweeps first and answers with `{hits,
topics}`: ranked passages with their topic path and their file, and the same
topic listing the prompt carries. The engine scopes an agent caller to
the bot whose own conversation is calling. Reading and grepping the files stays
legitimate and remains the fallback truth.

When memory gets written is its own decision (ADR 0019, issue 34). The main line
is the bot's judgement **at the moment knowledge is created**: `BotStore::assemble`
adds the write-timing block to the `## Memory` section of every bot turn — a
decision with its reason when it is made, a lesson when it is learned, one small
write into the topic file that owns it, written before the bot says it is
written — and names what never goes to memory (progress, plans and next steps,
task/thread/turn ids, commit hashes, status; those live in threads, tasks and
git). The one deterministic hook is **thread completion**, on the
`[result for …]` path that already exists: the bot's own conversation is told
the duty (`RESULT_EXTRACTION_DUTY`), and
`zeron_proto::bot_thread::result_body` appends the nudge to the turn itself, so a
bot banked what a thread taught before it answers its person. No scheduler, no
queue, no new event. Compaction stays memory-free: nothing in the engine ties
memory to a context boundary, to how full a context is, or to idle time (a bulk
dump at the end is low quality, and a compaction hook cannot promise a turn
before it); recovery after compaction is the commitments layer's job, and
`dream` consolidation is the safety net for what was never written.

### The bots' place in the sidebar
The bots are rows at the top of the one left sidebar (ADR 0009), not a surface
of their own: `ds.Sidebar` takes `bots` (`ui/ds/bot_row.luau`), each row a
session row's frame with the bot's avatar placeholder, its `@handle`, its
**conversation's** state at its corner (the chat row's own `status`, so nothing
is polled; the corner's glyph alone says it, its name and tooltip for a reader
that cannot see the glyph, issue #249,
ADR 0051) and the mark of its running threads (the background's layered glyph
and count, ADR 0053); a click opens
that conversation (`OpenBotConversation`, through the app's `sessions.open_bot`),
and the rail shows none. The rows sit on the sidebar tree's one indent step and
one baseline (ADR 0044): a chat hangs a step in from its bot, its glyph and
words where a session row's under a project stand, and every row's words, its
unread count and its state icon cross the row's own middle. What a row has to
say at its end ends at one inset too: the words carry the line's trailing pad
and the mark that closes a row finishes on it — a chat's state slot (the 16
points a session row's corner is) and the `+` that ends a bot's row, which is
the row's last box whatever the state it is in (ADR 0051). The bot's
own corner is the ring's 14, held in a slot of its own at the inside of the
marks that trail its words — the last of those marks, not the slot, ends
against the `+`, so no empty slot stands between a count and the row's end
(ADR 0055) — and a chat's slot is held too, so a spinner coming and going
moves nothing beside it (ADR 0046). A row whose unread count is showing draws
no done check in that corner — the count already says the chat went unread —
and the slot is held empty, so the count, the words and the archive under the
pointer stay put (ADR 0050). A chat waiting on the threads under it wears the background's
mark — the layered glyph in the background's hue, its running threads counted
beside it — where its own turn keeps the working ring (ADR 0053).
The bot's main
conversation is the row itself — a click opens it — so only the additional
chats made with `+` hang under it (ADR 0045). A bot with no additional chat is
its row alone — no branch, no line and no empty state under it. A bot's chats
are drawn newest first — by when one last moved, the id as the tiebreak, the
order the phone's bot rows settled for the same branch (ADR 0033's #227
revision, ADR 0043) — so the chat the person worked on last stands at the top
and an existing chat that moves takes its place there, rather than the tree
keeping the order the engine listed them in. A conversation's open child threads are **not** a
surface of Crosspond's own: the engine makes each as an ordinary child chat of
the conversation with `child_kind = subagent` (`crates/engine/src/rpc/bot_threads.rs`),
so zeron's native **Subagents** pill and tray count and list them by
construction — the pill's count, the rows behind it, a row opening the child's
chat, what a child asks answered on its row, and Stop where it applies
(`ui/ds/composer_dock.luau`; the tray's own words are *Threads* in a bot's
conversation, ADR 0015). A settled thread leaves the tray at once, its result
already a turn in the conversation. A runtime's own subagent tools are not
threads and appear here not at all (ADR 0056): the bot prompt and the server's
`initialize` instructions name the tools a harness keeps whatever Crosspond
asks (`invoke_subagent`, `run_subagent`) and send work product through the
delegation tool that run has instead: `create_thread` or `start_task` in a
bot's own conversation, `create_chat` in a thread.
The right sidebar keeps the archive, nested in the bot's pane
(`ui/screens/panel/bot_threads.luau`, ADR 0036): every thread the bot
started, newest first, with its state and when it moved, under a back row
that returns to the bot at work. Both read
`ui/account/bot_threads.luau`, which reads `ListBotThreads` through the app's
`sessions.bot_threads` action once per change of the conversation's row or its
children (a stamp), never on a timer: the engine has no thread stream yet. The
engine's answer carries the rows parented to the conversation and to any of
its descendant chats (ADR 0062) — a workflow's reviewer sits parented to the
task's working chat, one level down — so a thread of a thread is listed beside
its parent rather than invisible to it.
The bot message whose turn spawned a thread keeps its chip in the transcript
(`ui/ds/thread_chip.luau`, issue #234, #256): the thread's title — its brief's
first line where it has none — and its state in `ds/status`'s language, a
click opening the child's chat as the tray's and the archive's rows do.
Settled threads keep theirs: the transcript is the record of what was handed
out, where the tray and the archive are the running lists. The chip belongs
to the bot, not to the person it answered: a turn's handing out is drawn on
the reply's own foot (`answers` names the entry the reply answers), never on
the prompt, the wake or the mail that opened the turn — and a bot that wrote
twice in one turn keeps them under its first reply. A thread whose turn has
no reply in the transcript has none. A run's reviewer is the one thread whose
row names a turn that is not its parent's (ADR 0065): it is parented to the
chat that did the work — the implement → review edge — and its
`chipChatId`/`chipTurnId` put the chip on the conversation turn that started
the task and handed the stage out, so a review opened by the engine shows in
the bot's own transcript as any thread the bot started does.

### A bot's conversation owns the right sidebar (ADR 0016)
In a bot's context — its own conversation, or a thread it started, both rows
carrying the bot's `bot` id — the right sidebar is the bot's information
surface (`ui/screens/panel/bot_info.luau`) rather than the panel's home, and it
has no tab bar while no tab is open on it (ADR 0016, issue #38). Its
operational view is who the bot is (avatar, name, `bot` badge, `@handle`,
device, its conversation's state dot), its tools as icons alone (browser,
terminal, files) at its action row's end, and then the bot at work in cards of
their own (issue #84) — the settings pages' card worn at the pane's width:
**Running** and **Automations** each with a title and its count over a
hairline, the archive in a card of its own holding its one row: **Running**
(its open threads, newest first — newest *created*, the archive's own order —
each with a state glyph, when it moved and a badge, a click opening the child's
chat),
**Automations** (a quiet line until the engine has them, issue #31) and the
**All threads** row with every thread it ever started counted, in a card of its
own, which turns the same pane to the archive (a nested view with its back row,
ADR 0036). What its turns run is the model group's to
say rather than a status label under its name: the pane's trailing corner is
spent on the bot's own tools. The gear at the pane's top right swaps the same
pane to the bot's settings — collapsible groups, each one card whose open
content stands in from its edge under the group's hairline: profile, projects
(the app's own projects linked to this bot — `LinkBotProject` /
`UnlinkBotProject`, each row the project's name and folder with a way to let it
go, a pick of the rest, and **New project…**, which opens the new-project
palette for this bot so a folder is added and linked in one pass, issue #305),
model
(the bot's binding, then the worker's model its threads run when no role says
otherwise — **Bot** and **Worker**, issue #365), MCP servers, skills (the agent's own
list for this conversation, through `chat.invocations`), memory and
automations — and the gear or the back control returns. The profile's name is
a field (`RenameBot`); the model group's binding picker and effort write
`SetBotBinding`, and its worker's picker writes `ConfigureSubbot` on that
`worker` row. A thread's model is the subbot it was started as, so the group has
no thread rows to read beside its two models — the thread default, the purpose
labels (issue #243, ADR 0054) and the named catalog (issue #475, ADR 0079) are
gone, and a role's model is picked on the Bots page below. Narrow first: every
value wraps
under its name, so nothing scrolls sideways at the panel's 300 px least. An ordinary
chat's panel is unchanged, and a tab in front still covers the pane: the bot's
tools open real tabs there, and that is the only strip a bot's panel shows.

### One bot's settings in its pane, and Settings' four concept sections: Bot, Subbot, Workflow, Preset (issues #642, ADR 0022, ADR 0046)
Settings presents a bot's configuration as four sections, each owning one concept
(issue #642). **Bot** (`ui/screens/settings/bots.luau`) lists every bot with the
model its own turns run; each row expands to the same detail component the bot
pane and Dashboard use (`BotInfo.Detail`), where that bot's conversation model,
Threads setting, per-bot workflow role bindings, limits and send mode are edited.
A checkbox selection plus the trail picker remains an explicit bulk action
(“Apply to N selected”), not a live shared setting. **Subbot**
(`screens/settings/subbots.luau`) owns the tool identities themselves.
**Workflow** (`screens/settings/workflows.luau`) lists only templates and the role
names their stages ask for — no subbot or model. **Preset**
(`screens/settings/presets.luau`) lists the synced recipes, previews the
structured difference before applying one to a chosen bot, and duplicates the
bundled Development recipe. The old account-wide Workflow roles section is gone.

### One bot's settings in its pane, every bot's in Settings → Bots, subbots in Settings → Subbots (ADR 0022, ADR 0046)
The pane above is the per-bot surface; the cross-bot one is a settings page
(`ui/screens/settings/bots.luau`, registered in `screens/settings/init.luau`
as **Bots**). It lists every bot this profile knows — its face, `@handle`, the
device it runs on and the model its own turns run (a picker per row) — with a
box per row. A box selection plus the section's trail picker sets one model on
every selected bot at once, the bulk edit a settings bot makes by calling
`configure_bot_model` per bot. There is no **Model catalog** (issue #475): a
workflow role picks a model directly, account-wide and per bot (issue #387), and
a subbot carries its own model configuration, so a named set of catalog entries
was a second name for what those rows already hold. Above every bot the page
opens with a **Defaults** card (issue #85, ADR 0026) holding the device-wide
fallback. **Bot default model** is
what a bot whose own binding pins no
model runs in its own conversation: a bot's own turns run, in order, its pinned
binding → the shared bot default → the harness's own default. It is resolved
from the bot row and that one setting on each turn, so a change lands on every
unpinned bot's next turn with no restart and nothing rewritten, and a bot that
pinned a model keeps it whatever the default says (`GetBotModelDefault` /
`SetBotModelDefault` in `bot-model-default.json`, checked against the catalog
like a bot's own binding). Both
surfaces are views of the same
rows (`WatchBots`, `chat.catalog`) and write through the
same engine calls (`SetBotBinding`, `SetBotModelDefault`, `RenameBot`), so
nothing they do is UI-only: the settings bot's `rename_bot` and
`configure_bot_model` cover the same ground over IPC/MCP (ADR 0022).

**Settings → Subbots** (`ui/screens/settings/subbots.luau`, registered beside
**Bots** under Devices) lists the account's subbots as entities of their own
(issue #241): each row its name, scope (every bot's, or one bot's own), the model
it runs, its memory policy and whether it is read-only, with **Done** to retire
it, and a form that makes another — the same `CreateSubbot` / `ConfigureSubbot` /
`SetSubbotDone` the engine offers. It is a page rather than a fourth group in a
bot's pane because a subbot belongs to the account, not to one bot: it is never
in the person's bot list and has no conversation to type in, which is what the
page says where **Bots** says a bot's own. Which subbot runs a workflow role is
the **account's**, not one bot's (issue #365), so this page lists the identities
and Settings → Bots binds them: the page reads the rows (`ListSubbots`) and the
bindings (`ListRoleBindings`), and both write through the engine's own calls
(`SetRoleBinding` below).

**A bot's thread model is the bot's own `threads` setting, not a subbot**
(issues #307, #316 and #639). `ListSubbots {botId}` lists only the named
subbots that bot may run, never a synthetic worker. The bot's pane shows the
threads model in its Model card (issue #365), reading and writing
`SetBotThreads` on the bot row; bot-level read-only was removed (read-only is a
capability of a named subbot only), and no retire, name, memory, skill or
MCP-server fields exist for it because it is a setting on the bot, not an
entity. `Bot.threads` is migrated once from a stored legacy `<botId>:worker`
row's model, and the row is tombstoned.

Settings pages are built once, so the rows that come and go are live rather
than a snapshot: `Settings.Each` over `sessions.bots` and over the account's
role rows, descriptions as functions — a bot made while the app runs shows
without reopening the page.

**A workflow role is bound on the bot, with an account-level seed** (issues
#241, #365, #387, #641, ADR 0046 §5). A role row carries two facts — the subbot
that acts (`subbotId`) and the model the role runs (`model`, a whole
`BotBinding`) — and each bot's own row (`roles/<botId>/<role>`) is what
resolution reads. The account-level row (`roles/<role>`) is only a **seed**:
copied onto a new bot at birth (and by a one-shot snapshot onto every existing
bot at upgrade, issue #641), never a live layer for an existing bot. A bot's own
row keeps the two facts independent:

- **who acts**: the bot's own `subbotId` → the bot itself;
- **what it runs**: the bot's own `model` → the bot's **thread model** (what a
  thread that names no role runs — `Bot.threads.model` or `bot.backend`, then
  the harness's own) → the acting subbot's own configuration.

`subbots::resolve_role` is that chain in one place and reads only
`binding.overrides(&bot.id)` — the device's shared bot default is likewise
copied at bot creation, never re-resolved per turn. `RoleResolution.layer` names
the step that answered (`bot override`, `thread model`, `its subbot`),
`RoleResolution.subbot` is `None` when the bot itself acts, and `explanation` is
the one line a person or a ledger can quote (`implementer: bot override →
mock/ada-model`). A role bound to a subbot this bot cannot run is still refused
**by name** — which role, which subbot, what it lacks — never quietly swapped
for the bot itself.

`SetRoleBinding {role, bot?, subbot?, model?, clearSubbot?, clearModel?}` writes
one scope: with `bot` it is that bot's own binding; without `bot` it is the
account-level seed (recorded as snapshotted, copied only onto new bots). Each
fact is cleared by its own flag so clearing a model leaves the identity alone.
`ListRoleBindings {bot?}` answers, per role, the account seed fields, that bot's
`overrideSubbotId` / `overrideModel`, and `resolved` (`{layer, subbotId,
harness, model, reasoning, explanation}`, from that bot's own row only) — or
`resolvedError` when the role is bound to something the bot cannot run, said in
the row rather than failing the listing a person is looking at to fix it. With
`bot` the role names come only from that bot's own workflow files
(`<home>/workflows/*.yaml`, not the engine's bundled `development` fallback and
not other bots' templates): a bot with no workflow of its own has no role rows
(issue #987). Without `bot`, the account listing folds every bot's templates. A
workflow template still names roles and never identities or models (decision 5),
and there is no per-template level (issue #365). A task's entry-stage role and
the `reviewer` role resolve through this chain, and the thread's row takes the
resolved model, so its ledger says what it runs.

**The upgrade snapshot is equivalent and one-shot** (issue #641). At workspace
open, `RegistryDoc::migrate_account_role_bindings_to_bots` copies each account
seed onto every existing bot, filling only facts the bot did not already
override, and records a synced marker; clearing a bot's binding later is never
re-seeded. The tests assert every bot and role resolves to the same actor and
model before and after.

**A subbot is a nominated specialist; the `worker` is only a legacy alias.**
The alias stays for compatibility — `subbot: "worker"`, `<botId>:worker` rows,
bindings naming `worker`, and `workflow_review` all resolve to the bot itself —
but no synthetic identity is constructed or listed. A bot's pane calls its
setting **Threads** (the model a thread that names no role runs, on the bot's
row), and the account's Subbots page lists only the identities people made. A
subbot runs when a role names it, a thread names it, or a review names it —
never implicitly as a default actor.

**The pane edits its model and its roles** (issues #106, #387; ADR 0028's rows say
values, ADR 0034). Its Model group is one section in three parts, each a label and
a value:

- **Conversation** — `SetBotBinding`, what the bot's own chat runs;
- **Threads** — the model a thread that names no role runs
  (`Bot.threads.model`), which is the layer a role falls back to;
- **Workflow roles** — the same items Settings → Bots shows for the account, per
  role, with the value a run of *this bot* resolves to and the layer that
  answered when the bot did not override. A row the bot overrode writes only this
  bot; clearing it hands the role back to the layer below.

The picker names the agent, so there is no Agent line and no harness row beside
it, and the rows say values and the layer, never a resolution essay (issue #158).
A thread's model is still the subbot it was started as when a role names one, so
the pane writes no catalog entry (issue #243, ADR 0054, ADR 0079); a role's own
model is the Bots page's. The pane's writes are `SetBotBinding`, `SetRoleBinding` (with a `bot`) and
`RenameBot` — the bot's own facts — and every one of them is the same call the
account's page or the settings bot makes, so a surfaced value cannot disagree
with what a run resolves.

**Saved bindings are lifted once** (issue #365, ADR 0046's amendment): the rows a
workspace saved on each bot (`Bot.roles`, with its optional `template`) are read
by `RegistryDoc::migrate_legacy_role_bindings` as the workspace opens. It no-ops
once the account has written any role row — **a tombstone counts**, so clearing
every binding does not re-lift the legacy ones on the next launch; otherwise it
lifts the template-less rows (the layer that actually answered a role) in bot-id
order, first writer wins, and drops the per-template ones with a log line, since
there is no level for them to land on. The old field stays on peers' rows and is read by nothing,
so an upgraded device neither rewrites another's rows nor resurrects what it
dropped.

`bots` is a `control.Live` (a list, a state or a function): `ds.Sidebar` reads
it with `control.value` into one computed and the rows loop that, never the prop
itself — the shell hands in a `ui.computed`, a state userdata that a `for … in`
over errors (issue #17, [ADR 0010](docs/adr/0010-read-a-sidebar-prop-with-control-value.md)).

### A bot's conversation is speakers, drawn as cards (ADR 0021)
A bot's own conversation (`RowContext::bot`, the chat row's `botId`) is not one
person talking to one agent, so its transcript is not one column of text: the
bot's reply is a **speaker card** (`ui/ds/speaker_card.luau`) — left-aligned,
the conversation's whole measure, a bordered card whose header names the bot
(its avatar placeholder, its name, and — only where it adds what the header
can't say — a quiet note: the handle a mention answer was named by) and whose
body holds long-form markdown, code, pictures, the turn's work
(`ui/ds/activity`) and, inside the same boundary, its one working state (in the
reply's own foot lane; there is no second floating working line in a bot's
conversation). Rows say who spoke and which turn they belong to, never from
their text: `chat.rs`'s `message_in` adds `speaker`
(`{kind = "bot" | "person" | "system", id?, name?}`) and `publish_messages` adds
`turn` (the id of the row that opened it — a prompt, a wake, another bot's
mail) to every row of a bot's conversation, and `ds/transcript` groups and draws
from those. Mail from another bot (`[message from Pond]`, `[reply from Pond]`) is an
ordinary `user` row carrying `speaker.kind = "bot"` and `mail`, so it opens the
turn without pretending to be the person's bubble; it draws as that bot's
speaker card, on the page, with nothing to open first (ADR 0029). Cards keep
one rhythm: a card opens a turn
16 under the row before, and a card that goes on in a turn already opened keeps
a card's smaller gap (8), so two cards in one turn never touch
([ADR 0024](docs/adr/0024-cards-keep-a-rhythm-and-mail-cards-no-note.md)). The
person's own chat keeps its transcript unchanged; a bot's mention answer posted
back into it (`role = "bot"`) is a speaker card there too, since the words are a
bot's.

### Routine machinery folds backstage, and what needs a person stays open (ADR 0026)
A bot that works all day fills its conversation with machinery, so the
machinery is a quiet ledger, not speech: a notice (`[result for …]`,
`[mention]`, `[owed]`, `[undelivered to …]`, `[automation: …]`) and Crosspond's
wake of settled children (`role = "wake"`) draw as one compact
`ui/ds/backstage.luau` row (class `message message-backstage`):
a glyph for what it is, a summary from the label's own fields (the thread's
title, the automation's name, the task that came back and how
it ended), a count when it stands for a run, the time, and a chevron that opens
it. Opened, a notice or wake shows the body the engine kept (`detail` — the
result block, what the agent was given to read); the words are never parsed out
of the label and never
mistaken for speech ([ADR 0021](docs/adr/0021-a-bots-conversation-is-speakers-drawn-as-cards.md),
[ADR 0026](docs/adr/0026-routine-machinery-folds-backstage.md)). Mail from
another bot is not among them: it is that bot speaking, so it is a speaker card
([ADR 0029](docs/adr/0029-bot-mail-reads-as-a-speaker-card.md)).

Two things keep it from hiding what a person must act on. The engine marks the
rows: `chat.rs`'s `notice_row` and `wake_row` set `attention` for a message that
did not land, a thread whose result block says `status="failed"`
(`bot_thread::result_status`), and a wake carrying a failed task or a child's
question — those draw in the warning ink with `Needs you` and start open. And a
run of one producer's events is one row: `coalesce_backstage` (in
`publish_messages`, after `one_row_per_id`) folds consecutive rows of the same
`group` (`result:<about>`, `automation:<name>`, `delegation`)
into the first row's id — nothing remounts, the scroll doesn't jump — keeping
the newest event's words and time, a count, and every event in `events` for the
reader who opens it. Rows keep ADR 0024's rhythm: 16 for the row that opens a
turn, 8 for a reply that goes on in it; a wake is a row of its own height now,
not zero.

### A bot's conversation appends on send (ADR 0024)
A bot's own conversation has no synchronous turn to frame the view around, so
sending there does not run the transcript's send glide: the prompt joins the
conversation where it is (`ds/transcript`'s `bot_conversation` prop, set by the
session page from the chat's `botId`), no runway is held under it, and at the
end the list keeps following the new row. Scrolled up in the history, the
reader's place and reading anchor stay put and `Jump to latest` is the way
down. An ordinary chat — the person's own, or a thread a bot started (issue
#33) — is a command and its reply, and keeps the glide.

### A chat without a bot is a plain workspace session (ADR 0089)

`Chat.bot_id = None` is a **plain workspace session**, positively: it uses only
its workspace (a project `Space`, its own projectless scratch folder, or a
legacy `~`) and its `ChatConfig` (harness / model / effort / access) and
inherits no bot home, `BOTS.md`, `MEMORY.md` / `memory/`, identity, subbot/role,
thread/task/automation/workflow ledger, or bot mail/mention authority. It is
never implicitly attached to a bot and reads no bot's memory. Rows written
before bots existed read as plain sessions without a rewrite.

The workspace layer is shared by plain sessions and bot chats: `Space` (device +
folder), `spaceId` / `checkoutId`, repository-identity project grouping, folder
selection and cwd classification/resolution (`projectless::ChatCwd` and
`repos::resolve_chat_cwd`), checkout resolution, and the basic chat-row
projection (title, preview, unread/seen, status, sleep, archive, places,
device/workspace metadata). The bot overlay adds only bot ownership and kind
(`bot_id` / `bot_chat_kind` / `subbot_id`), the bot home and its cwd, prompt
and memory/instructions loading and recovery, subbot/role resolution, the bot
ledgers, and `BotProject` links.

"Project" in the sidebar and workspace view is a `Space` or a group of `Space`
rows sharing a repository identity. `BotProject {spaceId, role?, linkedAt}` is
only a `Bot` row's link to one of those `Space` rows — never a second checkout
model, and a bot's home is not a project. Features a plain session does not have
are stated rather than silently missing: `workflow_state` is offered in every
chat and tells a plain chat where a workflow lives (issue #299), and
`describe_tool` names the context where omitted tools appear. Views expose the
classification through `SessionRow::is_plain_session`; UI splits such as #748
build on it.

### A bot's working folder is its home (ADR 0012)

A bot's home (`{data}/bots/<botId>`, ADR 0004) is the bot's only permanent place, so it is also where the bot works (ADR 0012, design 3.6). A bot conversation's chat row stores the cwd home-relative (`~/.zeron/bots/<botId>`), exactly as a projectless chat stores a scratch folder, and the host resolves it under its own data dir and creates it when the run spawns (`repos::resolve_chat_cwd`) — so a staging or isolated profile gets its own `bots/` tree rather than `~/.zeron`. Both creation paths carry it: `create_chat_hosted` (a client's `createChat`, and `OpenBotConversation`'s chat) and `claim_chat` (a run that outran its `createChat`), keyed on the bot row naming that chat as its `conversationChatId` — a child thread carries the same `botId` but is not the conversation, so it inherits its parent's cwd like any other child (a workflow fan-out child may name its own checkout instead: ADR 0031), and with no project that cwd is the home (threads share the home; there is no `home/threads`). A pair created the other way round — the chat first, the bot row after — is repaired when the row lands (`attach_conversation`): a conversation that still runs in a scratch folder or `~` is moved to the home, one that already has a folder of its own keeps it. Ordinary chats keep the scratch folder unchanged. Because the home is stored home-relative but lives under the host's data dir, `repos::resolve_chat_cwd` resolves `~/.zeron/bots/<name>[/…]` under `{data}/bots` (every run, warm start, terminal cwd, file search and workspace-files root goes through it), and `chat_image_folder` admits the home by its existing rule (it refuses a folder that holds the data dir or the home, not one below them), applied to the canonical folder and strictly below `{data}/bots` — a cwd-text test would let `~/.zeron/bots/ada/../..` canonicalize to the data dir itself. `BotStore::MEMORY_TEMPLATE` carries the other half of the convention: a fixed `## This home` topic where the bot records the layout and its intent, so a fresh context does not drift the structure.

A conversation run by a bot is an ordinary chat whose row carries the bot's id
(`botId`), and what its turns run is the **bot's binding**, not that chat's
config — the engine re-asserts the binding on the chat at creation and on every
`SetBotBinding`, and refreshes that copy only between turns
(`crates/engine/src/bots.rs::conversation_config`). The
composer's model picker therefore binds to the bot in such a conversation: it
reads the binding (never the chat's copy, which lags a turn in flight), shows
the binding's pinned model, says *Agent default (…)* in words when the
binding pins none (never a catalog default the turn would not run), writes a
pick through `SetBotBinding`, and keeps no composer pick of its own — a picked
model carries its own agent with it, as a pick in an ordinary chat does, so a
bot whose agent can't run it is repaired by picking another agent's model. The
binding keeps the id its agent declares, however many `/` segments it has
(Pi's `opencode-go/deepseek-v4.1-flash`), which is what the picker reads back
and names from the binding's own agent. A **thread** a bot starts carries the
bot's id too, but it is not the conversation: its picker is an ordinary chat's,
reading and writing that thread's own config, and the bot's binding is never
written from it (the host's session frame says which it is, `bot_thread`, so a
thread's pick cannot re-point the bot). Ordinary chats are unchanged (issue #18,
[ADR 0011](docs/adr/0011-a-bot-conversations-model-picker-reads-its-binding.md),
issue #33).

### The registry is the device's model catalog (ADR 0021, ADR 0054)

A thread runs the **named subbot it was started as** (or the bot itself with its
`threads` setting), so the model it runs is that subbot's configuration —
`inherit_parent`, or a harness, model and effort of its own (ADR 0046, issue
#639). Nothing resolves a thread through the registry, and a spawn,
task or fan-out child that names a `model` is refused by name: the call is told
that a thread runs its subbot and that `ConfigureSubbot` is where the model is
set ([ADR 0054](docs/adr/0054-the-registry-is-a-catalog-not-a-router.md)).

The **Model catalog** that ADR 0021 introduced and ADR 0054 kept as a choice set
is gone (issue #475, [ADR 0079](docs/adr/0079-a-model-is-named-where-it-is-used.md)).
Nothing needs it: a subbot's model configuration, a workflow role's binding and
a bot's own binding each name a harness, an optional model and an optional
effort directly, checked against what this device offers at the moment they are
written and again when a run is made. Persisted catalog rows are simply dropped
when the store opens, with a log line; no persisted subbot, role or bot row ever
referred to an entry by id (each holds its own binding), so an upgrade changes
no thread's model. A thread row still carries `harness`, `model` and
`reasoning` and no `label`, `model_entry_id` or `model_requested`
([ADR 0025](docs/adr/0025-a-default-thread-model-is-the-fallback-for-unnamed-spawns.md)).

### The shared bot default is a creation-time initial value (ADR 0026, issue #641)

The device's **shared bot default** is one binding in a store of its own
(`botDefault` in `bot-model-default.json`,
`crates/engine/src/bot_model_default.rs`, carried over once from the file the
removed catalog shared with it), written by `SetBotModelDefault` (read by
`GetBotModelDefault`, checked against the catalog exactly as `SetBotBinding` is,
and gated like the rest of Settings → Bots). Since issue #641 it is **not** a
live per-turn layer: a new bot whose binding pins no model receives it at
creation, copied into its own binding and chat rows; changing the setting later
touches no existing bot, and a bot whose binding still pins no model lets its
harness choose its own default. At the upgrade, existing unpinned bots on the
device are snapshotted once with the default they were resolving through (the
store records the one-shot migration), so what they ran before the change is
what they run after it. Threads are not this — a thread runs its subbot's model
configuration or the bot's threads setting (above) — and a bot's composer keeps
showing the bot's own binding
([ADR 0026](docs/adr/0026-a-shared-bot-default-above-the-harnesss-own.md)).

The creation flow follows the same order (issue #108). `create_bot` stores no
model and no effort unless the person named them or the work clearly requires
them, so a bot made by Settings is unpinned and its first greeting — and every
turn after it — runs the default it copied at birth, or its harness's own
default when none was set. `read_bot_model_default` is the settings
bot's read-only view of that setting (`GetBotModelDefault`), and it says
whether no default is set at all or a default is set with no model pinned, so
Settings can describe what an unpinned bot will actually run instead of
pinning a catalog model to be concrete.
### A bot's threads work in a home, or in a linked project (ADR 0013)

Design 3.6's chain has one override: a thread with a repository runs in that
checkout, one without inherits the bot's home (ADR 0012). The projects a bot may
work in are a small list on its row — `Bot::projects`, each `BotProject
{spaceId, role?, linkedAt}` — pointing at the app's existing projects (`Space`:
a folder on a device) and never a second checkout model, so a thread started in
one is an ordinary chat of that project and the worktree, branch, diff and
change-request machinery apply unchanged. The list is written whole
(`set_bot_projects`, LWW), so two devices editing it end on one of their lists;
`LinkBotProject {botId, project | projectId | name, role?}` and
`UnlinkBotProject {botId, project | projectId | name}` are the IPC — an app call,
not an agent one, because a link widens where a bot's threads run. It has one
exception (ADR 0057): a bot's own conversation that registers a project
(`createSpace`, `add_project`) is linked to that project in the same call, and
only that one; `add_project` waits for its own row to read back before it
answers, so the id it just made is usable at once (issue #317). A project is
named by id, a unique id prefix or its exact name, and what cannot work is
refused by name: an unknown or archived bot, no such project, one that fits
several; linking again updates the role in place.

`SpawnBotThread {botId, brief, title?, project?, subbot?, device?}` takes one of those links (`subbot` is the identity it runs as, ADR 0046; `device` its placement, ADR 0030; a `model` is refused, ADR 0054): the
child chat is created with that project's `spaceId` and folder, so it runs in
the checkout rather than in the home; with no project it inherits everything its
parent works in (the parent's `spaceId` and cwd — the home, for a bot's
conversation), as it always did. That is the engine half of intake; the half a
bot does is a procedure, not a mechanism (ADR 0060): a repository URL is cloned
once into `<bot home>/repos/<name>`, registered with `add_project` (which links
it to the registering conversation, ADR 0057) and then named on the spawn, so
the thread's drain cuts its worktree and the primary checkout stays a source.
The bundled `development` skill's §0 is where a bot reads it. A project the bot is not linked to — or
one whose row is gone — is refused by name with a pointer to `LinkBotProject`,
never silently replaced by the home, and a project whose folder is on another
device than the thread's placement is refused: a thread's checkout is on the
machine it runs on. The row records where it ran: `BotThread::workspace`
(`BotThreadWorkspace {spaceId, name, path?}`) is a snapshot — the project may be
renamed, moved or unlinked, and what the thread did still happened there; its
`path` is the folder the child chat's row carries (the checkout, from which the
host makes the thread's worktree) — and `None` means it inherited a
parent with no project, which is what every row written before the field reads
as. So `ListBotThreads` says which workspace each thread
ran in. The bot's own conversation's prompt lists the linked projects (name,
role, folder, one per line) so it can choose where a piece of work belongs; a
thread lists none, and is told where it stands when it was started in one.

A person links and unlinks them from the bot's own settings in the right
sidebar (`sessions.link_bot_project` / `sessions.unlink_bot_project`, the app's
calls — issue #305), where the app's projects are the projects' one list
(`sessions.projects`, `WatchBots`' rows): the pane never keeps a second list,
and **New project…** there opens the new-project palette for that bot, so the
folder is added to the app and linked to the bot in one pass. Settings →
Devices → Projects reads the same rows, and a project's row names the bots
linked to it, so a link made in one surface shows in the other.


### A bot's voice is built in (ADR 0014)

How a bot talks to its person is the platform's, not a home file's. `crates/engine/src/bots.rs::VOICE`
is a compiled-in constant, inserted by `assemble()` into the prompt of the bot's
**own conversation only** — a thread it started is a worker, whose reader is
another bot or a diff, and keeps the terse style. The voice is the base layer:
`BOTS.md` (`## Your instructions`) refines the persona on top of it and is never
the mechanism for the shared style, so a bot with an empty or deleted
instructions file still speaks like a Crosspond bot, and a bot created later
(the settings bot, #39) inherits it unchanged. Retuning the style is an engine
change, not advice to edit a file. The speaking/thinking split the voice leans on
is prompt guidance only (`## Answering`: the person reads the message, the rest
is the bot's working page) — Jaz's tool-level separation is a follow-up, and the
voice does not wait on it.

### Coordination: the conversation talks, heavy work goes to threads (ADR 0020, #985)

A bot walks the same line every turn: speak to the person, or hand heavy work to
a thread. `crates/engine/src/bots.rs::WORK_BOUNDARY` names both sides of it in
the prompt of the bot's **own conversation only**, right after `VOICE`. The
conversation keeps quick factual answers, light questions and consultation,
clarifying questions, decisions and preference questions, thinking a choice
through with the person, coordination with the person and the other bots, and
auditing and synthesising what threads return before passing it on. A thread
(`create_thread`) is for work heavy enough to warrant one: code or file changes;
repository, source or multi-file investigation and diagnosis; command execution
and verification (tests, logs, builds); creating or changing an artifact;
long-running investigation or research beyond a quick factual lookup; and
anything long-running or potentially long-running. One thread per independent
task: not one per step, and not the conversation itself. When the work needs a
thread, the bot starts it first and acknowledges it in one line afterwards — a
turn that only says it is looking into it has started nothing (issue #437) —
then ends its turn; the result comes back as a `[result for …]` turn to audit
against the brief. An ambiguous development request whose acceptance criteria
cannot be restated without guessing stays in the conversation for confirmation
before a workflow starts. `CREATE_THREAD_DESCRIPTION` and
`START_TASK_DESCRIPTION` (`crates/mcp/src/tools.rs`) state the same boundary and
keep the brief discipline (one paragraph, usually under 100 words, links over
copied state, the approach belongs to the thread). Worker threads are unchanged:
`VOICE` and `WORK_BOUNDARY` are not in the thread prompt, because a thread is the
worker and has no threads of its own. The split is prompt and tool-contract text
only — no scheduling, ledger or telemetry rides on it.

### A bot's automations: one entity, and firing is only an enqueue (ADR 0017)

A bot's standing wiring — "every morning at 7, report yesterday's commits",
"remind me tomorrow at 8", "when CI fails, look at it" — is **one** row,
`zeron_proto::Automation` (`crates/proto/src/automation.rs`), differing only in
its `Trigger`: `Recurring { cron, timezone }`, `Once { at, timezone? }` (it
deletes itself once it ran) or `Event { source?, filters }`. What the three share
is the hard part, and the engine owns it (`crates/engine/src/automations/`):
durability, missed-slot recovery, dedupe and delivery.

The ledger is one device-local file (`automations.json`, beside
`bot-turns.json`) holding rows **and** runs, and a slot's run is written in the
same write that moves its slot — so a crash in between finds the run, never a
slot that looks unfired. One tick fires what is due; **firing is only an
enqueue**: `thread = main` writes a `[automation: …]` turn onto the durable bot
turn queue, `thread = child` (the default) starts a thread through the same path
`SpawnBotThread` uses, whose result comes back as `[result for …]` (ADR 0006).
The engine's stake ends there: what the run found, and whether the person hears
it, stays the bot's.

- **The boot settle blocks firing until it resolves.** A run whose message is in
  its chat's transcript was handed over and stands as running; one begun and lost
  (a claim older than `claim_grace`, no message) is closed, and its slot decided
  afresh; one only pending waits for the tick. `AutomationStatus::Blocked` is
  what the list says until the settle returns, and nothing scheduled fires before
  it — a restart never proceeds in an ambiguous state.
- **`when_missed` is data.** Within `MISSED_GRACE_MINUTES` (15) a slot is on
  time. Past it, `Skip` records the slot as skipped (with the reason) and moves
  on; `CatchUp` fires once, and its reason states when the last successful run
  finished and how far back to cover — facts passed in the prompt, not recovery
  guessed by machinery. A one-shot defaults to `catch_up`, a report to `skip`.
- **An event never fires twice**, and one arriving mid-run is folded into that
  run's reason (and into an undelivered main-thread turn's body) instead of
  starting a second execution. Identity is the sender's event id or a hash of
  its fields.
- **The away guard holds, it does not skip.** 72 h without the person's words
  (`automation-away.json`, the marker being authoritative; the evidence read from
  their chats' own `lastMessageAt`) holds automations where they are; the next
  message lets them go. `keepRunning` opts out, and an engine that never saw the
  person is not away.
- **Creation is conversational, and the card is the row.** The `automation` tool
  is offered in any chat of a bot, and the IPC calls behind it pin an agent to
  that bot. Creating posts a `system` row carrying one `MessagePart::Automation`
  into the conversation it was made from — the card in the chat and the row in
  the right sidebar's section are one row, and pause and delete act on its id
  from either. The row carries that conversation (`Automation.chat_id`, ADR
  0053): a pause, a resume, a delete and a one-shot's "ran" card are written
  there, and a run whose `thread = child` starts its thread there; only a row
  whose chat is gone falls back to the bot's own conversation. One automation
  keeps one card — its entry id is the automation's alone, and each change
  rewrites that entry's card part in place (ADR 0053) — so a pause and a resume
  do not leave three rows behind, and two automations of one conversation each
  keep theirs. A pause or delete the engine refuses says why, under the row it
  was pressed on.
- **The section is the bot's pane.** Automations are listed where the bot's own
  surface is (ADR 0016, `screens/panel/bot_info`): under a heading with a count,
  the same rows, with pause/resume and delete, and the empty line while there are
  none. The pane reads them as it shows, once per chat stamp, as it reads the
  threads — the read belongs where the section is, so no tab and no panel row can
  gate it out of reach. An action the person took asks for that read again at
  once, a read that failed is tried again rather than remembered as answered, and
  the rows are de-duplicated by id (ADR 0053: one automation, one row). A row's
  state word is the row's state alone; a failed run is its own line under the
  trigger, with when it failed, and a blocked or held row says what holds it.

### What a bot still owes: a ledger row and an `[owed]` watchdog (ADR 0018)

A bot does not make bare promises: future work becomes an automation (ADR 0017),
a thread (ADR 0006), a task or a decision whenever one fits. Underneath those
objects sits the thin safety net for the obligation that has no other shape — one
row, `zeron_proto::Commitment` (`crates/proto/src/commitment.rs`): the owning
bot, where it was raised, title and description, a status, a `check_at` for the
next look, typed `refs` to what it depends on, and how its last wake went.

- **Five statuses, closed rows keep their disposition.** `pending`,
  `inProgress`, `waitingUser`, `done`, `cancelled` — `waitingUser` is the one
  that matters: the bot cannot move without the person, which is not a bot-owned
  row in progress. Closing is not a status: `close` needs a resolution
  (`done`, `cancelled` or `superseded` when an automation, thread or task now
  carries it), kept with a note as the audit trail, and a closed row never
  reopens.
- **The ledger is one device-local file** (`commitments.json`, beside
  `automations.json`, `crates/engine/src/commitments.rs`), written atomically;
  closed rows are pruned to the recent 2000, open rows never.
- **Firing is only an enqueue, once per window, and only when nobody is on it.**
  One tick enqueues a `[owed]` turn onto the owner's durable bot turn queue whose
  body is facts (status, how overdue, refs, wake count, how to close). The wake
  moves `check_at` out by `recheck` (30 min) and counts itself, so the same row
  raises one turn per window rather than one per tick; nothing is raised while
  the owner's conversation or a referenced chat has live activity, or while the
  previous wake's turn has not been delivered. The engine performs no work of
  its own: what a due obligation means stays with the bot.
- **Refs are data.** `CommitmentRef` is a tagged set — thread, automation, task,
  chat, turn, message, or an external reference the bot recorded — read by the
  wake, never scraped from the transcript.
- **Tools and boundary.** `commitment` (create/update/close) and `commitments`
  (list) are offered only in a bot's own conversation, and the IPC calls behind
  them pin an agent to that bot: it cannot read, move or close another's rows.
  The app's own connection reads all of them — the surface a later sidepane will
  show as "who is waiting on what".

### A task's stage: the skill does the work, the engine takes the declared step (ADR 0021, ADR 0030, ADR 0060)

A bot building something already follows a procedure in prose. Issue #43 sketched
the heavy form for it — a YAML workflow compiler and a transition graph — which
puts judgement in the engine; v1 inverts that. The procedure states the
*method's norms* as well as its stages — ground before you build, the smallest
diff that meets the criteria, proof-based adversarial review, a judgement that
names its principle (ADR 0071, issue #414) — so the markdown, not a person's
memory, carries the standard. The **procedure is a file in the bot's home**
(`workflows/development.md`, shipped as
`crates/engine/workflows/development.md` and seeded there with
`development.yaml` beside it: implement → review → fix, three rounds at most,
then a merge proposal, then done — issue #420, ADR 0072), and the engine keeps
only the **machine layer**: which stage a task is in, how many times each loop
edge ran, and the acceptance criteria it started with. Nothing in the engine decides a
judgment: a move is the template's declared transition (ADR 0060 below), and a
verdict, a cap and the person's merge word stay with the reviewer and the
person.

- **One run, one row, one file.** `zeron_proto::WorkflowRun`
  (`crates/proto/src/workflow.rs`) is `id, taskId, chatId, cwd?, workflow,
  template?, stage, criteria, criteriaFrozenAt?, loops, history, artifacts,
  verdicts, threads, publications, createdAt, updatedAt`; history is `WorkflowStep` rows
  (`from, to,
  edge?, note?, verdict?, at`), the entry into the first stage included.
  `cwd` is where the run works (ADR 0057, issue #297): the working directory the
  turn that started it carried, recorded rather than read back from the chat
  row — a bot's conversation row is its home, and the work is rarely there.
  A task started from that conversation is the other write order: `StartTask`
  records the project's primary folder because the thread's worktree does not
  exist yet, and the host stamps the run with the worktree when it cuts and
  stamps the chat row at the thread's first drain — or `start_task` takes the
  row's path once, if the drain got there first (ADR 0060, issue #317).
  The run's threads run in it (the reviewer's, and every fan-out child that
  names no checkout of its own) and a turn revived after a restart lands in it.
  That checkout is the artifact under review (ADR 0062, issue #343): the
  procedure never detaches it or writes another commit over it, and a baseline
  comparison runs in a second, throwaway worktree — never by moving this one.
  `template` is the copy the run froze at birth (ADR 0030): every later write
  validates against it, so editing the YAML does not move a run in flight, and a
  row without one reads as the bundled `development`. `crates/engine/src/workflows.rs` keeps them in
  `workflows.json` under the profile's store root, beside `commitments.json`,
  written atomically (ADR 0011); a successful write is on disk before the call
  returns, and a failed one is an error, not a silent success. The run's
  `taskId` is the real task when one started it (`StartTask`, ADR 0022) and
  `chat:<id>` for the chat walking it when nobody named one — a bot's thread,
  because threads own the work (ADR 0020). One task, and one chat, have one
  unfinished run — a second start is refused by name — and a restart reopens the
  ledger as it was.
- **The template is data, and a bot can write its own.** The types are
  `zeron_proto::workflow::{WorkflowTemplate, WorkflowLoop, WorkflowPath,
  StageContract}`:
  `id, title, entry, terminal, stages, mergeMode, loops, paths, contracts`, where a
  loop is `edge, limit?`, a path is `name, entry, stages` (a named route a run
  freezes at start — ADR 0073, issue #419) and a contract is `stage, role?,
  produces, judged, fanout, outcomes, publishes` (`role` is ADR 0046 §5's role —
  never a subbot — and absent when a workflow names none; `outcomes` are the
  named words a judged stage's verdict may use, each routed by an `on: outcome`
  transition; `publishes` is the forge steps the engine takes at that stage's
  gate — ADR 0061, issue #292). `mergeMode` is who says done (ADR 0058, issue #298):
  `auto` (the default) takes the reviewer's verdict on the last judged stage,
  `confirm` refuses the move into the terminal stage until the person's own
  verdict is on the run. The default `development` is a
  shipped file (`crates/engine/workflows/development.yaml`, seeded into a bot's
  home once by `workflows::seed_development` and, for a home that already
  existed, by `seed_development_for_bots` over the profile at boot and by
  `Sessions::seed_development` on a run's own home before its turn — ADR 0072)
  and carries the five methods as named paths — `feature`
  (the default route: `implement, review, fix, merge-proposal, merge, done`), `bug-fix`,
  `perf`, `why`, `refactoring`, `swarm-race` — over one stage set and one edge
  set (ADR 0073). A bot's own templates are
  `<home>/workflows/<id>.yaml`, parsed into the same type, with the procedure as
  a sibling markdown (`<id>.md`, or the file's `skill:`); `TemplateLibrary`
  offers the bundled one plus every file that loads, keeps the rest with their
  reasons, and a bot's file shadows the bundled template of the same id. Whether
  a bot offers `development` is its own setting on the bot row
  (`developmentWorkflow`, default true including on rows written before it
  existed; `SetBotDevelopmentWorkflow` toggles it, and the bot detail card in
  Settings → Bot carries the switch): `TemplateLibrary::for_bot` hides the
  `development` entry (and any rejected file under that id) when it is off,
  leaving the bot's `workflows/` files untouched and other workflows offered, so
  `workflow_templates`, `workflow_skill`, `start_task`, `workflow_state` start
  and the prompt's workflow index all agree, and a disabled bot with only the
  seeded pair shows no workflow roles (issue #987). Loading
  validates shape only — parseable, spelled as declared, entry and terminal
  declared, edge halves naming stages, contracts on declared stages — never a
  graph (ADR 0030). The skill is served at runtime by `GetWorkflowSkill`; the
  engine never parses the markdown. A unit test reads the bundled markdown and
  fails if a template stage is never named, so the two cannot drift apart
  silently.
- **Each stage declares what it hands over, which role runs it, and whether it
  is judged.** A `StageContract` (`stage, role?, produces, judged, fanout,
  publishes`) is data on the template: `implement` produces
  `implementation-report`, `fix`
  produces `fix-report`, `merge-proposal` produces `merge-proposal`, and
  `merge` produces `merge-receipt` (the agent-merged, engine-verified receipt,
  issue #844); `implement`/`fix`/`merge` name the `implementer` role,
  `review`/`merge-proposal` the `reviewer`, and the latter two are judged
  (ADR 0025, ADR 0052). A judged
  stage is reviewed by the `reviewer` role whatever its contract names: a
  bot-written template that says `judged: true` with no role, or a role of its
  own, stays reviewable without editing.
  `advance` refuses a move while a declared deliverable is missing — naming the
  one it is owed — and a judged stage refuses without an unconsumed verdict for
  that stage. The deliverable is a `WorkflowArtifact` row (`name, stage, visit,
  summary, file, bytes, author, at`) whose content is written to
  `<store root>/workflow-artifacts/<run id>/<stage>-v<visit>-<name>.md` before the
  row is recorded, so the next stage and the review thread read the artifact
  itself. One deliverable per stage **and visit**: a loop's second round hands
  over its own report rather than rewriting the first, and `visit` is derived
  from the history, not counted separately.
- **A review is the reviewer subbot's thread, not a second opinion in the same
  chat.** `WorkflowVerdict` (`id, stage, verdict, reason, inputs, scores, judge,
  thread, subbot, at`) records the
  outcome (`advance` or `loopBack` allow a move; `escalate` stops the walk), and
  the step that consumed it names it — so a verdict is spent by the move it
  allowed. `scores` is the rubric (issue #144): one `WorkflowScore`
  (`criterion, pass?, score?, note`) per acceptance criterion the judge could
  judge, so "the judge scored it" is a row the ledger shows rather than a claim
  in the prose. Scores are optional and never a condition of the move — a
  verdict given as one line stays valid — and a malformed row (no criterion,
  neither `pass` nor `score`, a score above 100) is refused by name.
  `StartWorkflowReview` opens the thread itself: a child of the chat that did
  the work, in the run's checkout (`cwd`, ADR 0057 — it outranks the subbot's
  home at dispatch, so the reviewer's session starts where the work is), running
  as the reviewer subbot (a chat row
  with the bot's id and the subbot's, read-only sandbox, supervised access, no
  plan), stamped with `ZERON_WORKFLOW_REVIEW=<run id>`. That marker offers the
  session `workflow_state`, `workflow_skill` and `workflow_verdict` and nothing
  that writes or moves — the bot's id on the chat does not make it a bot
  workspace. The work chat is offered no verdict and is refused one by the
  ledger. Separation is construction, not instruction text. The chat is
  registered in `bot-threads.json` as a first-class thread (ADR 0062, issue
  #340) — parented to the work chat, born sent with the brief's message id,
  carrying the subbot it runs as and a `TaskThread` on the run's task — so
  `ListBotThreads`, the task's rows and the supervisor's `[result for …]` turn
  back into the work chat all hold it, and a new round reopens the same row
  rather than writing a second. `WorkflowRun.threads`
  records the thread it is (`role, chatId, subbotId?, startedAt, sentAt?,
  briefedStage?, briefedVisit?`): the entry stage's chat as `implementer`, and
  the `reviewer` thread once a review opens. A verdict counts only from that
  recorded thread with its recorded subbot; the ledger refuses the work chat by
  name, a run with no reviewer thread, another chat, and a subbot that does not
  match. One reviewer thread per run, persistent across its rounds — a reviewer
  has to remember its own findings to verify a fix — and fresh across tasks
  (ADR 0046 §7, ADR 0052). A spent verdict does not retire it: the next round
  (`fix → review`) or the next judged stage (`merge-proposal`) is a new brief in
  the same thread, sent when the thread has not been briefed for the current
  stage *visit* — the loop revisits `review`, so the stage name alone cannot
  tell a new round from a repeat request. `reviewRunning` is true only while a
  review of the current visit is still out: the thread was briefed for it and no
  verdict has been recorded.
  The role resolves to a subbot the caller may name (id, prefix or name); omitted,
  it is the subbot the **account** binds to `reviewer` (ADR 0046 §5, issues #241,
  #310 and #365) — one binding per role, whichever template names it — else this
  bot's `worker`. The binding decides, not a name, and a binding this bot cannot
  run is refused by name rather than quietly replaced by the worker. A
  review runs on that subbot's own model configuration, not on a registry
  purpose label. `escalate` leaves the run
  where it is and waits for the person, who records their own verdict through
  the app's connection with `judge: "person"`.
- **A stage declares its forge steps, and the engine runs them at the gate.**
  `publishes` (ADR 0061, issue #292; issue #362; issue #377) lists
  `publish-issue` (file the run's task as an issue, or adopt the one its
  criteria/`note` already name), `publish-pr` (push the branch, open or adopt
  its pull request, with `Closes #<issue>` when the run has an issue), and
  `post-review` (post the stage's unspent verdict to that pull request as a
  `COMMENT` review). Merge execution is no longer an engine forge step (issue
  #844, ADR 0090): a template declaring `merge-pr` is refused at load with the
  migration named, and the bundled `development` routes the approved gate into
  a dedicated `merge` stage whose `merge-receipt` deliverable the agent records
  through `workflow_merge` after merging with the checkout remote's own forge
  CLI (`gh`, `glab`, `tea`, `git`, …). The engine verifies the approval verdict
  that entered `merge` (reviewer on `auto`, person on `confirm`), this visit's
  absence of a receipt, the https change-request URL against the checkout
  remote's repository (forge-agnostic), the pinned head and any covering
  `publish-pr` row, then writes the `merge` publication and `merge-receipt` and
  lets the run reach `done`; every refusal writes nothing and names its check.
  A run whose `publish-pr` was skipped on a non-GitHub remote can still merge
  and record the receipt. `workflow_wait` (issue #845) is how the merge stage
  waits for green CI before merging, across turns and restarts.
  `AdvanceWorkflow` is `async` for this reason: it checks the move
  (`preview_advance`, the same `check_move`
  `advance` runs), publishes the leaving stage's steps, then moves — so a move
  that will be refused writes nothing to a forge, and a step the forge refuses
  refuses the move. `StartWorkflow` is `async` for the same reason on the other
  end: the **entry** stage's start-time steps (`publish-issue`) run before the
  run is written, so a start the forge refuses leaves no run behind, and the
  rows are recorded on the run the moment it exists. A run with nowhere to publish to — no checkout, a checkout
  that is not a Git repository, a remote that names no GitHub repository (a local
  path, no remote, another host: `gh` here is pinned to github.com, and the
  classification is made before the pull request is looked up), no pull request
  to review or merge — is the one refusal the template can forgive: each declaration
  carries `on_unavailable: skip|fail`, `skip` when it is omitted, and `skip`
  records the omission and lets the stage move (a repo-less run is a legitimate
  run, ADR 0061). Each result is a `WorkflowPublication` row (`step,
  stage, visit, published, skipped, url?, number?, detail, by?, verdict?, at`) in
  `run.publications`, and a successful `(stage, visit, step)` is read back rather
  than run again, so a retried move adopts the pull request already there instead
  of opening a second one — and the push happens before the adoption, so the
  URL the ledger keeps is a pull request that holds the run's `HEAD` (a skipped row is provenance, not a cache: nothing was
  written, so the next attempt tries again). The forge itself is a seam: `ForgePublisher` in
  `crates/engine/src/workflow_publish.rs`, `GitHubForge` in
  `crates/engine/src/source_control_forge.rs` through the same `gh`/`ProcessRunner`
  path the rest of source control uses, and `EngineRpc::with_forge` /
  `EngineCore::set_forge` substitute a scripted one in tests. The reviewer's
  route is structural: the text is composed from the run's ledger (the frozen
  criteria and deliverables for the pull request, the reviewer's verdict for the
  review), so what lands on the forge is what the ledger holds, and the reviewer
  thread still cannot write to the checkout.
- **Who says done is the template's, and `auto` is the default.** A
  `mergeMode: auto` workflow — the default, and the bundled `development` (issue
  #379) — finishes on the reviewer's verdict on its last judged stage, which is
  what every run did before the field existed. A template that declares
  `mergeMode: confirm` refuses the move into its terminal stage until a verdict
  the person recorded — one with no thread, so no agent chat wrote it — is
  unspent for the stage being left; there the reviewer's verdict certifies the
  proposal and is not the finish, and only the person's `advance` allows the
  move (their `loopBack` asks for another round and their `escalate` keeps the
  run where it is). `template.mergeMode` is read back with the rest of the
  template, so a caller sees which word it still owes.
- **Merging the pull request is that word already given** (ADR 0065, issue
  #354). `WorkflowStore::person_merge_pending` answers with the pull request a
  `confirm` run's last gate is waiting on — a `confirm` template at the stage
  whose declared `advance` ends it, every other condition of that move met, no
  person verdict unspent (their `loopBack` is an answer of its own and is never
  overwritten), and the URL the run published at its `publish-pr` gate — and
  `EngineRpc::settle_merged_pull_request` asks the forge whether it was merged
  (`ForgePublisher::pull_request_merged`, `GitHubForge` reading the pull
  request's `state` with one `gh pr view`, cached like every other read).
  Merged: the engine records the person's `advance` itself (`judge: "person"`,
  no thread) and drives the template's declared last step once. Not merged, or
  unreadable (the trait's default is `Unavailable`): nothing is written, and the
  run keeps waiting for the person.
  The check runs where the wait is noticed — `GetWorkflowState`, and an
  `AdvanceWorkflow` whose preview refuses the last move — so a merge that
  landed while nothing was running settles on the next read rather than needing
  a poller. The task follows the run (ADR 0064, #339): the settlement's move is
  the ordinary one, and the settlement reconciles the task on the run it ends
  as well, so a merged run leaves its task `done` rather than `inProgress`.
- **The person takes that word in the app** (ADR 0066, issue #341). A `confirm`
  run whose declared transition leads into its terminal stage and whose stage
  holds the reviewer's own judgment — a certification, or the question it
  escalated — is one the pane's task detail asks about: it shows the proposal
  (the pull request the last publication landed, linked), what the reviewer
  said, what the person themselves already answered, the engine's own words for
  the wait, and one button per move the template declares (`advance` into the
  terminal stage, a `loopBack`, and `escalate` for leaving it undecided). Each
  calls `sessions.workflow_verdict`, which is `RecordWorkflowVerdict` over the
  app's connection: no calling chat, so the row carries no thread and is the
  person's by construction, and the engine's declared transitions take it from
  there. `sessions.tasks` carries each task's run (its stage, `mergeMode`,
  `terminal`, `nextStages`, the moves it allows, the reviewer's unspent judgment
  and the person's, any attention, and the published proposal) so the detail
  draws all of it from the ledger rather than deciding from prose; a verdict the
  person wrote is drawn as theirs, never as the reviewer's certification.
- **The engine takes the declared transition** (ADR 0060, issue #301). The
  template declares `transitions: [{from, on, outcome?, to, edge?}]` with four
  triggers — `deliverables` (the stage handed over everything its contract
  produces), `advance` (its judgment passed), `loopBack`, and `outcome` (the
  verdict named one of the stage's declared outcomes — issue #419) — and the
  engine executes the
  one a write fires: `workflow_artifact`, `workflow_verdict` and a fan-out join
  each record their row and then step the run, so the bot's context holds the
  work and not the walk. A judged stage whose evidence is complete gets its
  reviewer thread opened and briefed by the engine, and a transition that lands
  the run in a stage wakes that run's own chat with it — the stage, the visit,
  the verdict that sent it there and what it hands over — once, not once per
  boot. The reply carries `transition: {stage, from, edge, reviewOpened,
  wokeChat, wokePerson, waiting}`, so a caller reads the position instead of
  asking again. A step the ledger refuses (a capped loop, the `confirm` merge
  that waits for the person, an escalated verdict) is recorded as the run's
  `attention` in `workflows.json` rather than failing the write that made it
  possible, and which chat that row wakes is the ledger's answer too (ADR 0063,
  issue #353): `awaits_the_person` says whether the step is one only the person
  can take, and a person-facing one wakes the conversation that started the
  work — the run's task's `parentChatId`, or the calling chat for a bare
  `chat:<id>` run — with the stage, the verdict that brought it there and where
  the work was published, rather than waking the worker thread about a decision
  it cannot make. A stage brief, a loop-back, a deliverable still owed and a
  refused forge step keep waking `run.chat_id`. `advance` clears the attention
  when the run finally moves; an `advance` for a step the
  engine already took is answered with the run and `alreadyMoved`, as long as it
  names the edge that was crossed. The `deliverables` trigger is the stage's
  whole handover: a stage owes two deliverables until the second is recorded, and
  nothing is waiting or woken in between. Transitions are validated at load —
  declared stages, a counted edge, one next stage per trigger, no `deliverables`
  step out of a judged stage (its verdict moves it) — and a template that
  declares none is walked by its bot, as every template was before the field.
- **Criteria freeze with the run.** `criteria` is written once — at start, or by
  `workflow_criteria` if the run began without them — and a later write is
  refused ("read-only"). The engine cannot check a criterion; it only keeps the
  agreed words from becoming easier halfway through.
- **Only shape is validated.** `advance` refuses an undeclared stage, the stage
  the run is already in, any move out of a terminal stage, an edge the template
  does not count (an edge is resolved to the workflow's spelling first, so a
  typo is refused and `Review-Fix` cannot invent a second key no limit watches),
  a move whose stage is owed a deliverable, a judged stage with no unspent
  verdict, the move into a `confirm` terminal stage with no unspent person
  verdict, and a crossing of a capped edge past its limit (`review-fix` stops at
  three, so
  the cap the skill states is one the ledger keeps rather than advice a restart
  can forget — ADR 0023); it
  increments the named edge monotonically (counts never go down, an unnamed move
  counts nothing), appends the step, and prunes history to the last 100 steps,
  verdicts to 100, artifacts to 50 (each capped at 64 KiB), publications to 100
  and finished runs to the last 500. Validation and the move hold the ledger's one lock, so two
  callers cannot both move the run out of `review`. Whether `implement` is really
  done is still the skill's business: the machine can check that a report was
  handed over and that something other than the worker said "pass", not that the
  report is honest.
- **Tools and boundary.** `workflow_state` (read or `action: start`),
  `advance`, `workflow_criteria` (read or `action: set`), `workflow_skill`,
  `workflow_templates` (what this bot can choose from, and which of its files
  did not load — ADR 0030), `workflow_artifact`, `workflow_review` and
  `workflow_fanout`
  are offered where a bot works — its own conversation and the threads it
  started, marked on the session by `ZERON_BOT_WORKSPACE`, with the one
  exception below. That marker is not
  the bot's identity: `ZERON_BOT_ID` still belongs to the conversation alone, so
  a thread gets the task's workflow and none of the bot's authority
  (`create_thread`, `message_bot`, ADR 0006/0008). A review thread is the
  mirror image: `ZERON_WORKFLOW_REVIEW` offers `workflow_state`,
  `workflow_skill` and `workflow_verdict`, and the engine refuses it every other
  workflow write — including on the bot's own id, which the chat carries.
  The IPC calls resolve the run from the *calling* chat, so a thread cannot read
  or move its conversation's
  position, or another task's; the app's own connection can name a run and reads
  `ListWorkflowRuns`: the current stage per task, with loop counts and whether it
  finished — a sidepane's read, not a stream.
- **The exception is the question, not the walk** (ADR 0059, issue #299).
  `workflow_state` is offered in *every* chat Crosspond launched: a chat that
  holds no task (a plain chat, a collaboration thread) reads it and is answered
  with the way to a run — a bot's task, `start_task` in its conversation, the
  thread that task starts — instead of a silence that made the #296 dogfood's
  plain chat do the work before noticing no run existed. `action: start` there is
  refused in the same words rather than opening a position no offered tool can
  move, and the refusal is the MCP layer's, from the marker it already holds: the
  engine does not re-derive "a bot works here" (issue #282). Everything else in
  the group above — the procedure, the templates, the writes — stays where a run
  can be walked, and `describe_tool` still says where each appears (ADR 0054).

#### One stage, several contexts: fan-out and its join (ADR 0028)

A stage usually runs in one chat, and issue #87 already made *review* a
different context. Issue #89 makes that general: a stage may fan out into
several **independent child executions**, and the machine joins them so that
"several independent attempts" is a fact of the ledger rather than a claim in
prose.

- **A fan-out is a row of the run.** `WorkflowFanOut` (`id, stage, visit, join,
  quorum, children, startedAt, joinedAt?, abandoned?`) sits on
  `WorkflowRun.fanouts`, and each `WorkflowChild` (`id, slot, label, chatId,
  readOnly, cwd?, brief, startedAt, sentAt?, outcome?`) is one chat. One open
  fan-out
  per stage visit (`live_fanout()`), at most 8 children, unique labels,
  `JoinRule::{All, Any, Quorum}`. Every child is built by the engine, not by the
  parent's prose: a child of the work chat, no bot, read-only by construction
  unless the caller says `readOnly: false` (and even then it inherits the
  parent's sandbox, never a wider one), stamped with
  `ZERON_WORKFLOW_CHILD=<child id>`.
- **A child runs in the checkout the caller names (ADR 0031).** `cwd` is
  optional on a child; the engine honors that path when it builds the chat and
  records it on the child row, so parallel children that write are independent
  because they are in different trees — not because they were told to be.
  Making the worktree stays the caller's shell work (`git worktree add` and the
  cleanup that follows); the engine never creates or removes one. Omitting
  `cwd` keeps the run's own (ADR 0057), or the work chat's row when the run
  recorded none — what every child got before.
- **A child runs the work chat's configuration.** `workflow_fanout`
  `action: start` builds every child from the work chat, with no model to name:
  a `model` on a child is refused by name (issue #243, ADR 0054), since a thread
  runs the subbot it was started as and a stage child is not one. Each child
  inherits the work chat's harness, model and effort — the child row keeps what
  the child ran as a chat, not as a label — so "three candidates" is auditable
  rather than asserted and `workflow_state` reports each child.
- **The child's surface is a report, not a lever.** `ZERON_WORKFLOW_CHILD`
  offers `workflow_state`, `workflow_skill` and `workflow_child_report` —
  nothing that advances, hands over deliverables, judges or fans out — and the
  ledger resolves a child's call to its own row, so it cannot report for a
  sibling. `ChildOutcome::{Succeeded, Failed, Cancelled}` with the reason and
  the work itself; a report may also carry a `status`
  (`ChildStatus::{Pass, Issues, Blocked}`) and `findings`, one item each (issue
  #144) — the structured half a join reads without re-reading the prose, and
  what several children's findings are compared on. Both are optional, so a
  child that only says what it did stays valid. The content is written to
  `<store root>/workflow-artifacts/<run id>/<fanout id>-s<slot>-<label>.md`
  before the row, like an artifact, and one outcome per child is final.
- **The parent may record a child's failure, never its success.** A session that
  died is an outcome, not a silence: the chat walking the run records it with
  `workflow_fanout` `action: record` (the app over the same
  `RecordWorkflowChildOutcome`), naming the child, `failed`/`cancelled` and what
  stopped it, and is refused `succeeded` on its behalf.
- **The join is the machine's.** `JoinWorkflowFanOut` refuses while a child it
  has not heard from is running (naming it) and while the declared rule is
  unsatisfied (naming the failures); under `any`/`quorum` it cancels the children
  still running with the join's reason, so every child ends with an outcome. A
  stage with a live fan-out refuses `advance`, and the refusal names the labels
  the join is waiting on. `AbandonWorkflowFanOut` gives up on the record — the
  reason is kept, the running children are cancelled, and the stage may move
  with the abandonment visible.
- **Idempotent start.** Asking again for the same stage and visit returns the
  same children and sends only the briefs a crash left unsent, so a restart
  never duplicates a child that already ran; a child already built is not
  retuned by a `model` a later call names, and the fan-out count on a run is
  pruned to the last 20.
- **Tools and boundary.** `workflow_fanout` (`action: start | join | record |
  abandon`) is offered where the stage's writes are offered
  (`ZERON_BOT_WORKSPACE`), and
  `workflow_child_report` only where `ZERON_WORKFLOW_CHILD` is stamped. The IPC
  resolves the run from the calling chat: a child reads the run its stage
  belongs to and moves nothing, a judge still judges, and the parent's `join`
  is pinned to its own run. `join` waits a bounded 120 s and returns the refusal
  with `joined: false` rather than hanging the parent's turn.

### What a bot is doing for you: a task, and it only holds the threads (ADR 0022)

A thread is where work happens (ADR 0020) and a workflow run is the stage it is
in (ADR 0021). Neither says *what the person asked for*: after a few turns the
answer lives in a transcript, a handful of thread rows and the bot's memory.
`zeron_proto::Task` (`crates/proto/src/task.rs`) is that missing row — the durable
container of one unit of work, which a sidepane lists per bot (#38).

- **Pure data, never a third executor.** A task is `taskId, botId,
  parentChatId, parentTurnId?, title, status, workflow?, workflowRunId?,
  criteria, criteriaFrozenAt?, threads, createdAt, updatedAt, closedAt?`.
  `TaskThread` is `threadId, chatId, addedAt` — the threads doing the work, at
  most twelve (more is several tasks). Nothing in a task runs, drives or
  supervises anything: Crosspond keeps two executors, a bot and a chat.
- **`StartTask` starts the thread and writes the task in one call.** It goes
  through the same `thread_owner`/`start_thread` helpers as `SpawnBotThread`
  (same brief discipline, the same open-thread limit, the same durable
  row written before the send, the same `[result for …]` return), then records
  the container. The order is thread, run, task: a crash in the window leaves a
  thread that works and is not grouped yet, rather than a task whose work never
  started. `tasks::prepare` validates before the first write, so a refused task
  starts no thread.
- **The ledger is one file** (`tasks.json`, `crates/engine/src/tasks.rs`, beside
  `bot-threads.json` and `workflows.json`): one `State` behind one mutex, atomic
  tmp-write/rename per change, reopened as it was on boot. Open tasks are never
  pruned; closed ones are kept 90 days, 50 per bot. There is no supervisor and
  no tick — a stale status stays stale until the bot or the person moves it.
- **Five statuses, and closing keeps the work.** `open`, `inProgress`,
  `waitingUser`, `done`, `cancelled` (the commitment ledger's vocabulary):
  `waitingUser` is the one that matters, the bot cannot move without the person.
  `done`/`cancelled` stamp `closedAt` and keep **every thread the task held** —
  the container ends, not the work — and a closed task does not move again.
- **A workflow attachment is 0..1, and criteria freeze with it.** Naming
  `workflow` opens the run at the template's entry stage **with the task's own
  id as its `taskId`**, so stage, loop counts and history belong to this unit of
  work; the `criteria` are then required and frozen in both rows, so the agreed
  goal cannot get easier halfway through. Without one the task is plain —
  research, an investigation, a one-off — with no stages and no frozen goal. An
  workflow this bot does not offer and a workflow task with no criteria are
  refused by name before any thread exists.
- **A run's position is its task's status (ADR 0064, #339).** A workflow task's
  `status` is never left to whoever happens to be awake: `TaskStore::reconcile_run`
  reads the run the task walks and writes the status that agrees with it — a run
  at its template's terminal stage closes the task `done`, a run waiting on a
  step only the person can take (`WorkflowAttention.forPerson`) stands it
  `waitingUser`, and the engine's own `waitingUser` is taken back when the run
  moves on (`Task.runWaiting`). The reconcile runs at every step the engine takes,
  after a hand-driven `advance`, and once at boot over every open workflow task
  (`reconcile_open_tasks`), so the restart is the same answer as the move. Two
  statuses are never touched: a closed task (a task closed while its run is
  mid-stage is #247's case, not a status to flip) and a `waitingUser` the bot
  itself stated.
- **Shown where the work is (ADR 0029, #117).** The app draws these rows twice:
  as chips over the composer's pill — the task first, with its workflow's stage
  or its status, its open threads beside it — and as a Tasks card at the top of
  the bot's pane, the active ones newest first with their member threads nested
  under them (a thread no task holds stays a row of the Running card). Only
  `open`/`inProgress`/`waitingUser` are chips; a click on either turns the pane to
  the task's detail — a view of that pane, behind the settings view's back arrow,
  never a popup, with whatever panel tab was in front stepped aside for it (any
  kind, not only a lane's) — and both read the engine's own rows (`sessions.tasks`
  over `ListTasks`, re-read when the conversation's stamp moves: its own row,
  its children, and the last turn its agent finished — a bot's `update_task`
  lands at a turn's end), never a store of the app's own.
- **Tools and boundary.** `start_task`, `tasks` and `update_task` are offered
  only in a bot's **own conversation**: the conversation holds the container and
  the thread it starts does the work, so a thread starts no task of its own (the
  engine's `bot_conversation` refuses it, as it does for `create_thread`). Every
  call is pinned to the bot whose conversation is calling — a bot starts, reads
  and moves only its own tasks — while the app's connection names `botId` and
  reads `ListTasks`: a bot's tasks, newest first, with their status, their
  threads and, for a workflow task, the stage it is in.

### Making a bot: there is one, and it makes the rest (ADR 0015)

A person does not create bots in a form. The engine ships exactly one —
**Settings** (`zeron_proto::SETTINGS_BOT_ID`, `crates/engine/src/settings_bot.rs`)
— and seeds it into any profile that has no bots at all: its row, its home
(`BOTS.md` with a seeded persona that teaches Crosspond's concepts, `MEMORY.md`,
`memory/`), its conversation (an ordinary chat carrying its `botId`, its
binding, and its home as the cwd) and its bundled skills. It *is* the first-run
experience, and it is a normal bot: same prompt assembly, same voice (ADR 0014),
same threads and memory. A profile that already has bots keeps them; a start
only refreshes Settings' own skills, so an upgraded engine adds no second row.

**It is seeded onto a harness this device has** (ADR 0018). The engine's own
default (`ZERON_HARNESS`, else `claude-code`) is a fallback for chats with no
config row, not a claim that the agent is installed: on a machine without
`claude`, seeding Settings on it made the first-run experience dead on arrival,
and Settings is the only way a person makes another bot (issue 51).
`settings_bot::seed_harness` therefore takes the engine default when the device
offers it (so `ZERON_HARNESS` and `mock` keep working, and Claude Code keeps its
precedence where it is actually here), else the first harness the device offers
in catalog order — installed, and not switched off in Settings → Providers —
and only with nothing at all installed does it keep the default, logging that
the first turn will name what to install. The same rule repairs the *seeded*
shape of an existing row (nothing written since, no model or effort pinned, its
conversation equally untouched): a profile that upgrades onto a device where
the seeded harness is missing is repointed once instead of staying broken. A
binding the person wrote is never touched — a pinned model is a choice, as is
any row a write has stamped.

The other bots are made by asking it. `NewBot {name, purpose, harness, model?,
reasoning?, projects?}` mints the id (an agent has none to hand out), makes the
home, writes `purpose` as the new bot's `BOTS.md`, links the named projects —
including a folder path that is no project yet, which is registered first
(ADR 0057) — and
makes and greets its conversation — the row is in the sidebar before the answer.
`BotSettings` is the read side (binding, linked projects, skills and MCP
servers, whether it is archived), `SetBotBinding` the write side (scoped to a
bot's binding; a per-purpose model catalog is ADR 0021, removed by ADR 0079),
`RenameBot` the name
(its id and home stay), and `DeleteBot` removes a row while refusing `settings`
itself — whoever asks, the app included. The engine accepts all of those from
an agent only in the settings bot's own conversation (the calling chat from its
agent token), so the tool surface is the bot's job and not a wider reach for
every bot; the app's own caller keeps `SetBotBinding` (the composer's model
picker) and `DeleteBot`, which it had before. Crosspond's MCP server offers
`create_bot`, `read_bot_model_default`, `configure_bot_model`, `rename_bot`,
`configure_bot_capabilities`
and `delete_bot` in that conversation alone, and `list_shared_skills` to anyone.
Since issue #306 the same surface carries the subbot lifecycle of ADR 0046 —
`create_subbot`, `configure_subbot`, `set_role_binding` and `list_subbots` — so
"make a bot that develops" is a conversation and not an app errand: the bot,
the folder it works in (registered by the same conversation, ADR 0057), its
subbots, and the bot's role bindings that put them in the template's stages are
made in one sitting, with no clicks in between (`set_role_binding` accepts the
bot whose role it binds; an account-level write is only the seed for future
bots — issues #365 and #641). Those tools mint the id and resolve a bot or subbot by the
name the person used; everything else is the RPC's own — the parent bot as the
ceiling, refusals by name, and the bot itself as the unbound role (`worker` is
accepted only as its legacy alias, issue #639; no listing holds a worker row).
They do **not** retire a subbot: `SetSubbotDone` stays the app's, because a
retired identity is the person's decision and old threads still resolve it.
The settings bot ships a skill per job (`create-bot`, `configure-model`,
`rename-bot`, `delete-bot`, `attach-capabilities`, `create-subbot`).

Making one is not an intake form (ADR 0017). Settings describes itself as the
settings surface for Crosspond first — the place to understand and change how
it is set up — and bot creation is one settings job it exposes, not its
identity. `INSTRUCTIONS` and the
`create-bot` skill tell Settings to make the smallest useful bot now with
conservative defaults — a short plain name taken from the purpose, the request
written as the new bot's instructions, a harness this installation already has
working, no model or effort pinned so the new bot copies the device's shared bot
default at birth (and its harness's own default applies if none is set), and no project
unless the work belongs in a repository — and to say those assumptions in one
or two lines afterwards. It asks only when a missing detail is blocking,
destructive or expensive, and never makes a second bot to fix the first.

Its skills are the existing skill format, not a second one: `create-bot`,
`configure-model`, `rename-bot`, `delete-bot` and `attach-capabilities` live at
`<home>/.agents/skills/<name>/SKILL.md`
— the shared convention every harness scans from its turn's cwd, which for a bot
is its home — compiled in and rewritten only when their text changes. Nothing
in the app offers a creation form; a "+" that opens Settings' conversation would
be the client's choice.

### A skill or a server is defined once and attached per bot (ADR 0023)

A bot owns its capability, and a capability has two halves that were previously
fused: the **definition** belongs to the device, the **activation** belongs to
the bot. `Bot::skills` and `Bot::mcp_servers` are the attachment sets — whole
lists on the bot row, last writer wins like `projects`, and never a secret.

**Skills.** `{data}/skills/<id>/SKILL.md` is this device's shared library
(`crates/engine/src/bot_skills.rs`): plain folders a person or a bot writes with
ordinary file tools, read as `SharedSkill {id, name, description, path}`. An
attached skill is made visible where the bot's turns already look by a symlink
`<home>/.agents/skills/<id>` → the library folder, synced before every bot turn
and immediately by `SetBotSkills`, so attaching one takes effect on the next turn
with no restart. A real folder in the home is the person's and is never touched
(a same-named private skill wins, and is reported as `shadowed`); only a link
that resolves inside the library is ever removed.

**MCP servers.** Registering and authorizing stays central (`McpServers`, the
Vault). What a run stamps is per bot: `extra_mcp_servers(endpoint, grant, only)`
narrows the managed external servers by id and the plugin native ones by
`plugin-<pluginId>`; an ordinary chat (`only: None`) keeps the whole enabled set
it always had, and `"zeron"` stays reserved and chat-scoped. Run assembly reads
the bot from the chat's own `botId` (`capability_bot`), so a bot's conversation
*and every thread it started* hold the bot's set — archived included, because
archiving steps a bot's identity aside rather than widening what its turns reach.

**Least capability is the default.** A new bot holds nothing, and an existing
bot that had the device-wide set holds nothing until it is attached: the
compatibility break is deliberate (a silent "default = everything" is the bug
this replaced). The surface that edits it is the machine-operable one:
`ListSharedSkills` reads the library, `SetBotSkills`/`SetBotMcpServers` write the
sets (settings-gated: the app always, an agent only from Settings' own
conversation), `BotSettings` reports `attached`/`private`/`missing`/`shadowed`/
`effective` so "attached" and "what a run actually gets" are different sentences,
and the `configure_bot_capabilities`/`list_shared_skills` tools plus the
`attach-capabilities` skill are how the settings bot does it. A thread running in
a linked project reads that checkout's skills, not the home's (ADR 0013) — the
checkout's business, unchanged.

### Naming a bot: `@handle`

A person pulls a bot into any conversation by typing `@handle` in its composer
(ADR 0007). The handle is derived from the bot's name — never stored — by
`zeron_proto::bot_mention::handle_of`, and the composer lists what that rule
matches, so what `@` offers is what a send resolves against. `MentionBots {chatId,
text}` resolves every handle in the message against this device's bots and queues
one `[mention in …]` turn per bot through the durable turn queue (a busy bot
defers, exactly once across a restart), with the message quoted under the label.
A handle that names no bot — or names two — is answered in `unresolved` and
creates nothing: no bot, no chat, no turn.

The reply comes back to the conversation that named it: `bot-mentions.json`
(`crates/engine/src/bot_mentions.rs`) records the mention as its turn is queued,
and one supervisor reads **that turn's** words (up to the next person's row, never
past it) when it ends and writes them into the naming chat as a `system` row whose
only part is a `MessagePart::BotReply` (which bot, which handle, the words).
Attribution is in the message, so no reader has to infer who spoke from a bubble's
shape; the row's id is the mention row's, and the supervisor skips an id the
transcript already has, so a retried post writes one entry.

## 3. Repository & Cargo workspaces

Zeron uses **two Cargo workspaces** so `apps/zgx` can carry zgx's `[patch.crates-io]` (`winit`, `wgpu-hal`, `accesskit_*`) without affecting the root workspace (the engine, shared crates, and mobile core):

```
zeron/
  Cargo.toml                       # root workspace (engine, CLI, shared crates, mobile core)
  assets/                          # shared fonts, icons, file icons, sounds
  apps/
    zgx/                           # DESKTOP APP (standalone Cargo workspace)
      Cargo.toml                   # zeron-zgx binary; links UI-free shared crates, no engine
      src/                         # Rust host: windows, IPC, engine manager, bridges, plugins/templates
      ui/                          # hot-reloading Luau UI: app.luau, gallery.luau, ds/, screens/, locales/
      plugins-builtin/             # built-in plugins: git, github, parallax-scenes
      plugins-dev/                 # example plugins and staging rig
      docs/                        # composer, plugins, templates, themes, i18n specs
    zeron/                         # `zeron-engine` binary + headless CLI `zeron` binary (no window)
    ios/                           # iOS app (Swift / UIKit, links crates/mobile via UniFFI)
    android/                       # Android app (Kotlin / Jetpack Compose, links crates/mobile via UniFFI)
    landing/                       # zeron.sh Astro marketing site
    card-web/                      # member card web viewer
  crates/
    proto/          zeron-proto    # wire types, RPC envelopes, capabilities, pure shared view derivations
    doc/            zeron-doc      # session-doc + workspace-registry schemas, mirror layer, continuations, ledger
    sync/           zeron-sync     # Loro room client, ephemeral presence, SQLite DocsStore
    harness/        zeron-harness  # Harness trait + native/ACP drivers for 11 agents + mock
    engine/         zeron-engine   # sessions engine, doc host, repos/diffs, terminals, plugin host, auth, relay
    rpc/            zeron-rpc      # typed req/resp/stream over WS + in-memory + device-room virtual sockets
    cli/            zeron-cli      # shared CLI parser & dispatch (`Engines::Helper` in zgx, `Engines::InProcess` in apps/zeron)
    launch/         zeron-launch   # detached engine spawning and bundle/helper resolution
    update/         zeron-update   # self-updater, release channels, transactional updates & rollback
    notify/         zeron-notify   # desktop notification formatting & `zeron://` link payloads
    mcp/            zeron-mcp      # Zeron's MCP server (chats, devices, plugins, templates, themes, visuals, commands)
    plugin-guard/   zeron-plugin-guard  # shared plugin path, program, and network guardrails
    theme/          zeron-theme    # source-neutral theme catalog, VS Code compiler, contrast hardening
    preview/        zeron-preview  # local dev-server discovery and preview proxying
    preview-label/  zeron-preview-label # preview process labeling & command redaction
    term/           zeron-term     # renderer-free alacritty_terminal state machine + echo predictor
    term-link/      zeron-term-link # direct P2P WebRTC terminal transport + relay fallback
    syntax/         zeron-syntax   # tree-sitter syntax highlighting
    markdown/       zeron-markdown # markdown parsing/layout shared with mobile
    text/           zeron-text     # analytic text measurement and line layout (rustybuzz)
    zatex/          zatex          # OpenType MATH-table LaTeX layout engine
    visual/         zeron-visual   # sandboxed Luau runtime for agent `show_visual` scripts
    visual-gpu/     zeron-visual-gpu # offscreen wgpu renderer for agent visual shaders & 3D scenes
    voice/          zeron-voice    # desktop-local optional Parakeet v3 speech-to-text dictation
    voice-session/  zeron-voice-session # voice call session state & protocol
    voice-media/    zeron-voice-media   # voice media transport
    audio/          zeron-audio    # WebRTC AEC3 audio stack
    orb/            zeron-orb      # renderer-free thinking-orb animation geometry
    veil/           zeron-veil     # renderer-free streaming fade-in veil
    client/         zeron-client   # high-level sync client shared by mobile
    mobile/         zeron-mobile   # UniFFI library for iOS and Android
    mobile-bindgen/ zeron-mobile-bindgen # UniFFI Swift/Kotlin binding generator
  edge/                            # Cloudflare Worker + Durable Objects + `edge/vault/` (`zeron-vault`)
  dist/                            # platform icons, Info.plist, entitlements, Windows installer (.iss/.rc), .desktop
  scripts/                         # packaging, CI planner/admission/reuse, smoke rigs, profiling
  docs/                            # design docs, references, performance notes, research records
```

## 4. Desktop UI (`apps/zgx`)

Detailed developer guide: [`apps/zgx/README.md`](apps/zgx/README.md).

- **Host + Luau split:** the Rust host (`apps/zgx/src/`) creates windows, registers fonts, manages the engine (`src/engine/manager.rs`), speaks local WebSocket IPC (`src/engine/rpc.rs`), handles auth/files/git/terminals/previews/visuals/dictation/appshots/updates, and runs the plugin/template runtime. The UI (`apps/zgx/ui/`) is written in strict-mode Luau and hot-reloads in place on save while preserving state. Packaged builds ship `ui/` and `plugins-builtin/` alongside the binary (`Contents/Resources/` on macOS, beside `zeron` on Linux, `beta/<version>/` on Windows).
- **Design system & reactivity (`apps/zgx/ui/ds/`):** token-driven components built with `ui.variants` (`themes/zeron-dark.json`, `themes/zeron-light.json`, `tokens.luau`) and enforced by `ui.theme.strict("warn")` (`ZGX_DESIGN_LINT=error`). Data updates in place through keyed `ui.each` and live functions/states rather than rebuilding subtrees, and the host publishes per-entry list updates so streaming touches only the active part. `cargo run --release -- gallery` runs the interactive component workbench in light and dark mode side by side.
- **Templates (`apps/zgx/docs/templates.md`):** whole-interface overrides stored in `<data>/templates/<id>/`. The main window runs from `<data>/templates/.live/` — Zeron's own `ui/` with the active template overlaid — reloading changed files in place. Ships with **Zeron v3** (`zeron`, default: rounded inset cards and split chats up to 6 side by side) and **Zeron v2** (`zeron-v2`, built-in classic single-page layout). Per-file errors fall back to Zeron's copy; templates created or modified via agents run as restricted **previews** until explicitly kept in Zeron's own consent window; safe mode (`--zeron-template`, holding Option at launch, or View → Use Zeron v3) always restores Zeron's own UI.
- **Plugins (`apps/zgx/docs/plugins.md`, `apps/zgx/plugins-dev/README.md`):** folders in `<data>/plugins/<id>/` with `zeron-plugin.json` and `init.luau` (plus optional headless `service.luau` run by the engine). The engine verifies Ed25519 signatures against account keys registered on the edge, tracks user consent, and publishes immutable snapshots (`WatchPlugins`). The app loads only those snapshots with explicit zgx capability grants (`src/plugins/grants.rs`), scoped read records (`src/plugins/records.rs`), an isolated consent window (`ui/consent.luau`), per-plugin SQLite (`zeron.db`), cross-device plugin messaging, and agent MCP tools. Ships with built-in plugins in `apps/zgx/plugins-builtin/` (`git`, `github`, `parallax-scenes`).
- **Themes (`apps/zgx/docs/themes.md`):** color palettes separated from templates, backed by `zeron-theme::catalog`. Supports built-in families, template-provided `theme.luau`, imported VS Code color themes, independent light/dark choices (`theme-choice.json`), automatic contrast legibility checks, frosted/opaque surface preferences, and live restyling via agent MCP tools (`WatchThemes`).
- **Transcript & rich content (`apps/zgx/src/chat.rs`, `ui/ds/transcript.luau`):** virtualized transcript with block-level incremental markdown streaming (`append` frames write only to `chat.draft`, while completed/structural changes reconcile `chat.messages` in place), syntax highlighting, LaTeX math (`zatex` with bundled OpenType math fonts), Mermaid diagrams (`mermaid-rs-renderer` + `usvg`/`resvg`), sandboxed Luau agent visuals and 3D scenes (`zeron-visual`, `zeron-visual-gpu`, `zgx-script`'s `scene3d`), and owner-targeted image attachments with lightbox.
- **Composer (`apps/zgx/docs/composer.md`):** send/queue/steer/stop flow, per-chat drafts and image attachments, `@` file/workspace mentions, interactive question/approval panel, harness/model/effort/access pickers, optional on-device dictation (`zeron-voice` Parakeet v3), and macOS Appshots capture (`src/appshots/`).
- **Terminals & embedded browser:**
  - **Terminals (`apps/zgx/src/terminal.rs`):** `ui.terminal` backed by `zeron-zgx terminal-bridge`, which bridges zgx's local PTY to the engine's session-scoped PTY (local or remote over direct P2P `zeron-term-link` / device-room relay). On macOS, `zgx-desktop`'s `ghostty` feature renders terminals with Ghostty (built via Zig 0.16); Linux and Windows use zgx's built-in terminal renderer.
  - **Browser (`ui.webview`):** native webviews in the companion panel — WKWebView on macOS, WebView2 on Windows (`zgx-desktop` `webview2` feature), and WebKitGTK 4.1 on Linux (`zgx-desktop` `webkitgtk` feature, loaded at runtime with `WEBKIT_DMABUF_RENDERER_FORCE_SHM=1`).
  - **A bot's browser tabs (ADR 0080, issue #472):** the same pages, worked by a bot's `browser` tool through `zeron_browser` — a registry of tabs by chat, one queue per tab, bounded snapshots whose short refs retire when the page moves, and a refusal for a person's password/payment/confirmation. The pages stay in the app (no CDP port): the engine asks the app over one loopback door (`browser-host.json` in its data dir) and the app runs each call on its own thread (`crates/browser`, `apps/zgx/src/browser{,_host}.rs`, `crates/engine/src/rpc/browser.rs`, `crates/mcp/src/tools/browser.rs`).
- **Localization (`apps/zgx/docs/i18n.md`):** ICU MessageFormat via `zgx-script`'s `i18n` feature (`ui/locales/en.json`, `zh-Hans.json`).

## 5. Mobile clients (`apps/ios`, `apps/android`, `crates/mobile`)

See [`apps/ios/README.md`](apps/ios/README.md), [`apps/android/README.md`](apps/android/README.md), and [`docs/mobile-rewrite.md`](docs/mobile-rewrite.md).

- Both iOS (Swift / UIKit) and Android (Kotlin / Jetpack Compose) link the same UniFFI library (`zeron-mobile` over `zeron-client`).
- Rust owns sync, incremental session-doc projection, markdown parsing (`zeron-markdown`), analytic text measurement (`zeron-text`), prefix-sum virtualization, display lists, and terminal emulation (`zeron-term` + `zeron-term-link`); native platform code paints, scrolls, and handles gestures.
- Phones act as peer devices on the mesh: they browse spaces/sessions, stream transcripts, queue runs/steers/answers into the session doc, inspect subagents and side chats, and attach to host terminals.
- **Bots (ADR 0030):** bots and bot-aware chat rows are registry state (`WorkspaceSnapshot::bots`, `SessionRow::bot_id` / `is_bot_conversation` / `is_bot_child_thread`); a bot's threads, tasks, automations, reply expectations, and workflow runs are device-local host state, read through typed host RPC wrappers (`zeron-client::host_ledger` → `CoreClient::list_tasks` etc.) from the bot's own device, with no realtime ledger stream in the MVP (`bot_ledger_scope` says which device to ask).
- **Bots on the home page (ADR 0033):** iOS lists one row per bot above the chats — its conversation's state and its threads' count, from the synced rows and a pulled thread ledger — and keeps a bot's conversation and child threads out of the Chats lists.
- **A host that stopped answering (ADR 0035):** presence is a heartbeat, so a host whose engine stopped or slept keeps its last registry rows. The home page says it once above the Bots section (`CRCR's Mac Studio is offline` · `Showing what they last reported · last seen 12m ago`) for the hosts this account's bots and listed chats are placed on, and a chat on such a host ends its header subtitle in `· offline` and swaps its model chip for a `Host offline — sends are saved` pill (sends are durable in the session doc; the chip's menu would need the host to answer). The reading is pure (`HostReach.read`) and recomputed on every workspace refresh and on the app's 30 s clock, so it is never fresher than presence. `-host-offline` (DEBUG) draws answering hosts as gone for demos and screenshots.


## 6. Engine (`crates/engine`, `crates/harness`, `crates/mcp`)

Engine async runtime is **tokio** throughout:

- **Sessions engine:** per-session broadcast hub, on-disk run journal (resumable `seq` replay, crash recovery with `aborted` stamps), persistent steerable sessions (steering mailbox at step/turn boundaries, background subagent/process tracking, stall/idle handling).
- **Doc host:** per-chat handle joining rooms when synced, `chat2` row sync + VV backfill, streamed assistant writes at 120 ms commits, host-only command draining with mark-before-execute idempotence in SQLite (`docs.sqlite`), diff sidecar publishing, nudge-driven cold opens.
- **Harnesses (`crates/harness`):** one `Harness` trait over native and ACP drivers plus `MockHarness`:
  - **Native drivers:** Claude Code (`claude` stream-json), Codex (`codex app-server` JSON-RPC), Cursor (pinned `@cursor/sdk` shim), OpenCode (`opencode serve` HTTP/SSE), Pi (JSONL RPC), Muse Code (`muse serve` MSP JSON-RPC).
  - **Shared ACP driver (`AcpHarness`):** Devin (`devin acp`), Grok (`grok agent stdio`), Hermes (`hermes acp`), fx (`fx acp`), Antigravity (`agy_acp_server`).
  - Explicit user-triggered CLI installation (`crates/harness/README.md`).
  - **What a run's own shell already does is the harness's to say:** a launch may append a sentence to the run's system prompt where the harness knows something the model would otherwise work around — Claude Code is told when to call `wait_on_background` (`--append-system-prompt`), every Pi run is told its `bash` tool already starts in the chat's working directory, so a command that reads or writes there takes the path alone instead of `cd <that directory> && …` (ADR 0064), and that `bash` blocks and has no background mode, so a command that may outlive the turn is started with `run_command {background: true}` and watched with `command_output {wait_secs}` rather than waited on with `sleep` (ADR 0071). The bot prompt (`BotStore::assemble`) stays harness-blind: what a harness's own shell does is the harness's note, while the shape of a long-running command (`LONG_RUNNING_COMMANDS`) is stated once for every harness. Nothing in the transcript changes.
- **Repos, worktrees & diffs:** `git` subprocess operations, managed worktrees under `~/.zeron/worktrees`, filesystem watchers (`notify`) + periodic repair, bounded checkout diffs (3 MiB cap, sha256) published to workspace registry summaries and diff sidecars, workspace search via `fff-search`.
- **Terminals (`crates/engine/src/terminals/`):** `portable-pty` sessions (1 MB replay buffer, detach ≠ close, Job Objects on Windows), plus direct WebRTC peer-to-peer links (`zeron-term-link`) for remote terminals with seamless relay fallback and numbered/acknowledged input.
- **Plugin host & MCP server:** Ed25519 signature verification, snapshot staging, headless plugin services (`service.luau`), guardrails (`zeron-plugin-guard`), and Zeron's MCP server (`crates/mcp`) exposing chat, device, plugin, template, theme, visual, and command tools to agents. The surface is filtered per identity (`zeron_mcp::offered`) and, for a harness that drops an oversized declaration instead of surfacing it, compacted to a per-declaration budget — same tools, same schemas, fewer words (ADR 0029).
- **Agent accounts:** multi-account credential-slot management, usage/rate-limit probes, and OAuth flows per harness. (There is no Crosspond account: ADR 0083. The engine's auth is a Cloud machine's enrolled key and a dev bearer.)
- **Local previews (`crates/preview`):** automatic discovery of local dev servers and tunnelled preview sharing via `PreviewRoom` DO.

## 7. Edge (`edge/`)

TypeScript Cloudflare Worker + Durable Objects + R2:

- **`ChatRoom` DO** (per chat): `chat2` append-only Loro update log + Range-resumable checkpoints, hibernatable WebSockets, two-level compaction, daily alarm backups to R2, tail/diff sidecar endpoints.
- **`DeviceRoom` DO** (per device): byte-pipe virtual sockets (`{s,k,to,from}` frames) for relay-forwarded RPCs and terminal fallback, single host socket with supersede, durable wake nudges, sidecar slots.
- **`RegistryRoom` DO** (per user): private `/registry/{orgId}/ws` → `reg1/{orgId}/{userId}` row sync and ephemeral device presence.
- **`PreviewRoom` DO** and **Cloud (`CloudAccount` DO + Workflows + `edge/vault/` `zeron-vault`):** preview tunnelling and hosted per-session Cloud sandboxes with serialized credential refresh.
- **Auth (`/auth/*`):** the Worker's routes remain upstream's and are no longer called by a Crosspond client (ADR 0083). A Cloud machine authenticates with its enrolled key (`/runner/*`).
- **Hibernation hygiene:** no idle timers (flush timer only while dirty) and WebSocket auto-response ping/pong.

## 8. Deliberate design decisions

- **No CRDT-synced token-usage display:** profile heatmaps, lifetime stats, and per-message token columns are excluded (poor fit for CRDTs). Rate-limit meters on agent accounts and live context-window usage are kept separately.
- **Direct P2P only where latency demands it:** general multi-device RPC and sync ride the edge Durable Objects (no Postgres, Hono server, or general WebRTC mesh), while remote interactive terminals opportunistically establish direct P2P links (`zeron-term-link`) with transparent fallback to `DeviceRoom`.
- **Two Cargo workspaces:** `apps/zgx` stays outside the root Cargo workspace so zgx's upstream crate patches (`winit`, `wgpu-hal`, `accesskit_*`) stay isolated from the engine and mobile core, while still depending on shared UI-free root crates by path.
- **Compatibility across versions:** devices update independently, so wire/document fields (`zeron-proto`, `zeron-doc`) stay additive (`#[serde(default)]`) and cross-device features gate on `zeron_proto::capabilities`.

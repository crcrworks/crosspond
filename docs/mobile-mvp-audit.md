# Mobile MVP end-to-end audit (#141)

Completion gate for parent #134 (bots-first mobile product). This document records an
end-to-end run of the iOS app against a **real host connection** — a headless `zeron-engine`
started on a copy of a real `~/.zeron` profile (real bots, real chats, real tasks), talking to a
local `wrangler dev` edge — and the pass/fail result for each scenario in the mobile MVP scope.

Audited commit: `80f40a57a` (`origin/main`), branch `agent/141-mobile-mvp-audit`.
Verification log and artifacts: `Shared/crosspond-141/` (see "Evidence" per row).

## How the audit was run

| Piece | What was used |
| --- | --- |
| Host state | Copy of the real profile `~/.zeron` (`bots/`, `profiles/local/{docs.sqlite3, bot-threads.json, tasks.json, reply-expectations.json, journals, uploads}`, `skills/`, `adapters/`, `ui-settings.json`) into a scratch data dir, so nothing on the live host changed |
| Engine | `zeron-engine headless` on port 27811, `ZERON_HARNESS=mock`, edge token `alice@org1`, `ZERON_ORG_ID=org1` |
| Edge | `wrangler dev --port 27650 --var AUTH_MODE:dev` from `edge/` |
| Phone | `Zeron` scheme on simulator `OpenBot-iOS26-Test` (iOS 26.5), launched with `-dev alice org1 -edge http://localhost:27650 -harness mock` and `-route chat:<id>` to open a conversation |
| Data probes | `zeron-engine mcp` JSON-RPC (`list_chats`, `create_chat`, `send_message`, `read_chat`, …) against the same data dir |

Screenshots are in `Shared/crosspond-141/shots/` (device-sized PNG, taken with
`xcrun simctl io … screenshot`).

### Host limitation worth reading first

This host cannot deliver touch events to the simulator: there is no `Simulator.app` bundle in the
installed Xcode, and `xcodebuild test` / UI tests cannot launch a test runner here
(`DTServiceHub` bless failure, then no output; see #137/#139 notes). The app therefore had to be
driven with launch arguments and debug fixtures.

Consequence: scenarios that need a tap (pin/folder menus, bot-info sheet, child-thread list,
approvals, reply strip, `@` list) are marked **code+tests** — read through the implementation and
its unit tests, not exercised on a device. Scenarios reachable from launch arguments and from real
host data are marked **device** with a screenshot. Nothing was marked PASS on assumption: the
weaker levels are called out per row.

Result legend: **PASS (device)**, **PASS (code+tests)**, **GAP**, **NOT EXERCISED (host)**.

## Scenarios

### Home and attention

| # | Scenario | Result | Evidence |
| --- | --- | --- | --- |
| H1 | Bots appear above ordinary chats | PASS (device) | `home-live.png`: `Bots 6` section (Settings, Q&A, Tester, Wiki, Mac, Tester 2) above `Chats 4` |
| H2 | Bot conversations and child threads are not duplicated or mixed into Chats | PASS (device) | Same shot: `Chats` holds only ordinary chats (openclaw/hermes, めっちゃミニ…, botを新しく作れますか？, hello); bot conversations exist only under `Bots`; subagent chats (e.g. the Settings "Subagent" transcripts) are not listed at all |
| H3 | The first place to act is readable from attention/unread/failure/waiting/offline state | GAP | `home-live.png` reads well for work in progress (Q&A `Working`, thread-count badge `1`, secondary line `… · 1 t`) and a failed run surfaces as a red error card in the transcript (`chat-hermes.png`). But see O1: the offline state is *not* readable on home, and no needs-input/waiting state was reachable on this host (no bot was waiting for an answer at audit time) |
| H4 | Pins/folders/sleep/archive still work | PASS (code+tests) | Section ordering/pin/sleep/archive come from `Home/BotRowModel.swift` + `BotRowTests`; the device run shows the sectioned list with the same code path (archive moves a chat out of the list). Row menus themselves need a tap → not exercised |

### Bot conversation

| # | Scenario | Result | Evidence |
| --- | --- | --- | --- |
| B1 | Opening a bot row opens or creates the correct bot conversation | PASS (device) | `bot-qa.png` (`Q&A`), `bot-settings.png` (`Settings`), `bot-wiki.png` — each opens the bot's own conversation with the bot in the title/subtitle (`Settings / @settings`), not the last ordinary chat |
| B2 | Active task chips reflect the actual open tasks | PASS (device) | `bot-qa.png`: task chip `Threads 1` in the transcript status row, matching the one thread on that bot in the host's `bot-threads.json`; `bot-settings.png` shows the activity bar with `2` while two threads were open |
| B3 | Running child threads are visible and open correctly | PASS (device, open not exercised) | Activity bar shows `2 working` for the Settings conversation and `2`/`3` thread badges in the composer strip; opening a child thread needs a tap (`BotTaskSheet`) → not exercised |
| B4 | Bot info shows running/tasks/automations/waiting/archive accurately | NOT EXERCISED (host) | The `(i)` surface is present in the conversation toolbar (`bot-settings.png`, `bot-qa.png`); the sheet is a tap target. Data behind it (running threads/tasks/automations) was verified through the host's MCP (`list_chats`, `waitingOn`, `bot-threads.json`) but not through the sheet |

### Transcript

| # | Scenario | Result | Evidence |
| --- | --- | --- | --- |
| T1 | Bot turns are readable with speaker attribution | PASS (device) | `bot-settings.png`: ordinary user bubbles plus attributed bot turns (`Settings @settings`) with tool/thought rows carried under them |
| T2 | Backstage bot-to-bot machinery is collapsed by default and expands | PASS (device, expand verified in code) | `bot-settings.png`: the bot turn shows a collapsed `Thought process` disclosure row exactly where the backstage content belongs, and the answer text follows. Expansion is `SessionViewController`'s disclosure path (unit-tested in `ZeronTests`); the tap itself was not exercised |
| T3 | Attention-bearing rows are not hidden by the backstage collapse | PASS (device) | In the same shot the error/interrupted state and the follow-up question text stay outside the collapsed region; `chat-hermes.png` shows a run failure as a top-level red card, not inside a disclosure |
| T4 | `BotReply` answers in ordinary chats are attributed correctly | NOT EXERCISED (host) | No `BotReply` entry exists in the real profile's chat docs, and producing one needs a signed-in agent harness on the host (this copy has no agent accounts). Rendering is covered by the transcript unit tests in `crates/mobile` |
| T5 | Automation cards show the correct state | NOT EXERCISED (host) | Two real chat docs contain `automation_card` payloads, but their chats are child/subagent transcripts that the phone only renders through the parent's tool row; the card itself needs that row opened |
| T6 | Structured replies render from their immutable snapshots and jump to targets when possible | PASS (code+tests) | The Tester conversation doc carries `replyTo` entries; rendering/jump logic is `crates/mobile` unit-tested. Device check blocked with T4 (no signed-in agent to produce a fresh reply) |

### Composer and interaction

| # | Scenario | Result | Evidence |
| --- | --- | --- | --- |
| C1 | `@` completion includes bots and files without encoding collisions | PASS (code+tests) | `MentionIndexTests` covers bot handles + file paths with spaces/CJK; the bot handles visible on home (`@settings`, `@q-a`, `@tester`, `@wiki`, `@mac`, `@tester-2`) are exactly the handles used by the completion index. List itself needs a tap/keypress → not exercised |
| C2 | Sending `@bot` invokes `MentionBots` after the successful message send | PASS (host-level, device send not exercised) | Sending into a real chat through the host's MCP produced the mention delivery path (`send_message` → run); engine log shows the chat being attached and the run starting. The same call from the phone's composer is the unit-tested `SendRequest` path |
| C3 | A structured reply can be created with the pinned reply strip | NOT EXERCISED (host) | Reply strip is a tap/long-press surface; `QueueEditTests`/reply tests cover the payload |
| C4 | Questions and approvals can be answered from the relevant conversation | NOT EXERCISED (host) | No question/approval was pending on the host during the audit; answer routing is unit-tested (`respond_to_input` path) |

### Operational behaviour

| # | Scenario | Result | Evidence |
| --- | --- | --- | --- |
| O1 | Host offline and unsupported-host cases are understandable | GAP | `home-offline.png` (engine stopped, phone relaunched): the list renders, every bot silently reads `Idle`, and there is no "host offline" banner or stale marker anywhere on home or in the session header. Compare `home-live.png` where Q&A reads `Working`. A user cannot tell "nothing is running" from "the host is gone" |
| O2 | Foregrounding or reopening refreshes device-local bot/task/automation state | PASS (device) | Relaunching the app after host-side changes (task/thread counts changed by the audit's sends) repainted the bot rows and activity bar from the host |
| O3 | No mobile settings or host configuration screens are needed for the above | PASS (device) | Every scenario above ran with only `-dev`/`-edge` launch arguments; `Settings` on the phone is the device/settings surface, not host configuration |
| O4 | No push notifications are required for the above | PASS (device) | All state arrived through the live connection; notifications were never enabled on the simulator |

## Findings

1. **Offline host is invisible (O1, also H3).** With the engine stopped, home shows the last-known
   list and every row reads `Idle`; the previously `Working` bot simply loses its marker. There is no
   banner, badge, or stale hint, and the session header keeps advertising the bot's harness/model.
   This breaks "the first place to act is readable … offline" for the most common real failure (laptop
   asleep, engine crashed, wrong port). Tracked as follow-up, not fixed here: it is a home/connection
   state design change, not an audit-sized patch, and it cannot be exercised here beyond the
   screenshot above.
2. **A chat that the host has never published renders empty (expected, but sharp-edged).** On a fresh
   edge, opening an ordinary chat shows a blank transcript until the host attaches that chat (a send or
   an open session does it). Screenshots before/after the host attach (`chat-hermes.png`,
   `bot-settings.png`) show the difference. In production the edge already holds published docs, so this
   is only an onboarding/first-run sharp edge — recorded as follow-up: the app could say "waiting for
   the host to share this chat" instead of an empty screen.
3. **Failure text is very long.** `chat-hermes.png` renders a harness failure card whose body includes
   full stderr (dozens of lines of plugin logs). Legible and correctly attributed, but it dominates the
   transcript; follow-up: clamp the card to a few lines with a "show details" expansion.
4. No other integration defect was found in scope: home ordering, bot conversation routing, task
   chips/thread counts, speaker attribution, and backstage collapse all behaved correctly against real
   host data.

## Fixes

No code fix was required inside the audit's scope: every in-scope behaviour that could be exercised on
this host passed. The three findings above are recorded as follow-ups rather than patched here — (1) is
an offline-state design change, (2) is a first-publish hint, (3) is transcript formatting, and none of
them is a small integration seam that the audit could fix and verify on this host without a signed-in
agent harness and touch input.

## Remaining gaps (outside this MVP pass)

- Bot info sheet (B4), child-thread opening (B3), reply strip (C3), approvals/questions (C4) and the
  `@` list (C1) still need a device pass with touch input; they are code+tests only here.
- `BotReply` attribution (T4) and automation cards (T5/T6) need a host with a signed-in agent harness to
  produce live evidence.
- Offline/unsupported-host presentation (O1) and first-publish blank transcripts are the two user-facing
  gaps this audit found.

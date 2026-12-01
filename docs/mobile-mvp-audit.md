# Mobile MVP end-to-end audit (#141)

Audit record for parent #134 (bots-first mobile product). **This document does not sign the completion
gate off.** It records an end-to-end run of the iOS app against a **real host connection** — a headless
`zeron-engine` started on a copy of a real `~/.zeron` profile (real bots, real chats, real tasks),
talking to a local `wrangler dev` edge — with a per-scenario result, and it says which results are
device evidence and which are not.

Eight of the 22 scenarios never ran on a device, and three more only ran in part (the host cannot
deliver touch input — see below), so #141 stays open until the device pass in #169. The PR that adds
this file does not use `Closes #141`.

Base commit (the audited tree): `80f40a57a`, the branch base and `origin/main` at audit time (`origin/main` has moved since); branch `agent/141-mobile-mvp-audit`.
Verification log and artifacts: `Shared/crosspond-141/` (screenshots + `verification.md`).

## How the audit was run

| Piece | What was used |
| --- | --- |
| Host state | Copy of the real profile `~/.zeron` (`bots/`, `profiles/local/{docs.sqlite3, bot-threads.json, tasks.json, reply-expectations.json, journals, uploads}`, `skills/`, `adapters/`, `ui-settings.json`) into a scratch data dir, so nothing on the live host changed |
| Engine | `zeron-engine headless` on port 27811, `ZERON_HARNESS=mock`, edge token `alice@org1`, `ZERON_ORG_ID=org1`. **No live agent run is part of this pass**: `mock` was the default harness and no agent accounts were copied into the scratch profile (credentials intentionally left on the real profile), so no scenario depends on a real model turn |
| Edge | `wrangler dev --port 27650 --var AUTH_MODE:dev` from `edge/` |
| Phone | `Zeron` scheme on simulator `OpenBot-iOS26-Test` (iOS 26.5), launched with `-dev alice org1 -edge http://localhost:27650 -harness mock` and `-route chat:<id>` to open a conversation |
| Data probes | `zeron-engine mcp` JSON-RPC (`list_chats`, `create_chat`, `send_message`, `read_chat`, …) against the same data dir |

Screenshots are in `Shared/crosspond-141/shots/` (device-sized PNG, taken with
`xcrun simctl io … screenshot`). `Shared/crosspond-141/scenario.sh` reproduces the environment; it
expects a crosspond worktree, a second full clone with a release `zeron-engine` (`MAIN`), and the
`OpenBot-iOS26-Test` simulator (`UDID`) — override those three variables for any other checkout.

### Host limitation worth reading first

This host cannot deliver touch events to the simulator: the installed Xcode 27.0 (27A5194q) has no
`Contents/Developer/Applications/Simulator.app`, and `xcodebuild test` cannot launch a UI-test runner
here (`DTServiceHub` bless failure, then no output; see #137/#139 notes). The app was therefore driven
with launch arguments and real host data only.

Consequence: scenarios that need a tap (pin/folder menus, bot-info sheet, child-thread list, approvals,
reply strip, `@` list) are marked **code+tests** or **NOT EXERCISED** — never PASS. They are tracked for
a device pass in #169 and are classified per row below.

Result legend:

- **PASS (device)** — exercised on the simulator against the live host, screenshot in Evidence.
- **PASS (device, partial)** — the visible half was exercised on the device; the named interaction was
  not (no touch input) and is classified separately.
- **PASS (code+tests)** — read through the implementation and its unit tests; not exercised on a device.
- **PASS (host)** — exercised through the host's MCP/RPC but not through the phone UI.
- **GAP** — exercised and failing.
- **NOT EXERCISED (host)** — could not be driven on this host; reason given per row.

Classification column: `—` for a result that is evidence for the gate, otherwise **blocking the MVP**
(the product behaves wrongly), **blocking the gate** (unverified, needs the device pass), or
**post-MVP** (works, but a rough edge), with the follow-up issue.

## Scenarios

### Home and attention

| # | Scenario | Result | Evidence | Classification |
| --- | --- | --- | --- | --- |
| H1 | Bots appear above ordinary chats | PASS (device) | `home-live.png`: `Bots 6` section (Settings, Q&A, Tester, Wiki, Mac, Tester 2) above `Chats 4` | — |
| H2 | Bot conversations and child threads are not duplicated or mixed into Chats | PASS (device) | Same shot: `Chats` holds only ordinary chats (openclaw/hermes, めっちゃミニ…, botを新しく作れますか？, hello); bot conversations exist only under `Bots`; the subagent chats (e.g. the Settings "Subagent" transcripts) are not listed at all | — |
| H3 | The first place to act is readable from attention/unread/failure/waiting/offline state | GAP | Work in progress reads well (`home-live.png`: Q&A `Working`, thread badge `1`, subline `… · 1 t`) and a failed run surfaces as a top-level red card (`chat-hermes.png`). But the offline state is invisible on home — same rows, all `Idle` (`home-offline.png`) — and no needs-input/waiting bot existed on this host, so that half is unverified | blocking the MVP (#166) |
| H4 | Pins/folders/sleep/archive still work | PASS (code+tests) | Shelf order and pinning live in `apps/ios/Zeron/App/AppModel.swift` (pinned shelf assembly), sleep in `sleepUntil` handling and archive in the archive sweep of the same file; covered by `apps/ios/ZeronTests/ActivityTests.swift` (`testListShelvesAndOrder`, `testAutoArchiveLeavesWhatNeedsYouAlone`, `testArchiveChoices`). The device run only shows the sectioned list this code produces; the row menus themselves were not exercised | blocking the gate (#169) |

### Bot conversation

| # | Scenario | Result | Evidence | Classification |
| --- | --- | --- | --- | --- |
| B1 | Opening a bot row opens or creates the correct bot conversation | PASS (device) | `bot-qa.png` (Q&A), `bot-settings.png` (Settings), `bot-wiki.png` — each opens the bot's own conversation with the bot in the title/subtitle (`Settings / @settings`), not the last ordinary chat | — |
| B2 | Active task chips reflect the actual open tasks | PASS (device) | `bot-qa.png`: task chip `Threads 1` in the transcript status row, matching the one thread on that bot in the host's `bot-threads.json`; `bot-settings.png` shows the activity bar with `2` while two threads were open | — |
| B3 | Running child threads are visible and open correctly | PASS (device, partial) | Activity bar shows `2 working` for the Settings conversation and `2`/`3` thread badges in the composer strip. Opening a child thread needs a tap into `BotTaskSheet` → not exercised | blocking the gate (#169) for the open half |
| B4 | Bot info shows running/tasks/automations/waiting/archive accurately | NOT EXERCISED (host) | The `(i)` surface is present in the conversation toolbar (`bot-settings.png`, `bot-qa.png`) and the sheet is a tap target. The data behind it was verified through the host's MCP (`list_chats` waiting state, `bot-threads.json`, `tasks.json`) but never through the sheet, so its rendering is unverified | blocking the gate (#169) |

### Transcript

| # | Scenario | Result | Evidence | Classification |
| --- | --- | --- | --- | --- |
| T1 | Bot turns are readable with speaker attribution | PASS (device) | `bot-settings.png`: ordinary user bubbles plus attributed bot turns (`Settings @settings`) with tool/thought rows carried under them | — |
| T2 | Backstage bot-to-bot machinery is collapsed by default and expands | PASS (device, partial) | `bot-settings.png`: the bot turn shows a collapsed `Thought process` disclosure row exactly where the backstage content belongs, and the answer text follows. Expanding is the same disclosure path, covered in the shared layout crate — `crates/mobile/src/layout/tests.rs` (`a_bot_conversation_folds_mail_backstage`: the row is `RowKind::Backstage` with a collapsed chevron, and the folded text appears once the row is expanded) and `crates/mobile/src/layout/tools.rs` (`summary_matches_desktop_wording`: the `Thought process · ran …` summary). There is no such test in `apps/ios/ZeronTests`, and the tap itself was not exercised | blocking the gate (#169) for the expand half |
| T3 | Attention-bearing rows are not hidden by the backstage collapse | PASS (device) | In the same shot the error/interrupted state and the follow-up question text stay outside the collapsed region; `chat-hermes.png` shows a run failure as a top-level red card, not inside a disclosure | — |
| T4 | `BotReply` answers in ordinary chats are attributed correctly | NOT EXERCISED (host) | No `BotReply` entry exists in the real profile's chat docs (checked in the copied `docs.sqlite3`), and producing one needs a signed-in agent harness on the host, which the scratch profile deliberately does not have. Rendering is covered by `crates/mobile/src/layout/tests.rs` (`a_bot_reply_is_an_attributed_card`), not by device evidence | blocking the gate (#169) |
| T5 | Automation cards show the correct state | NOT EXERCISED (host) | Two real chat docs contain `automation_card` payloads, but both are child/subagent transcripts that the phone renders through the parent's tool row; the card needs that row opened. No device evidence | blocking the gate (#169) |
| T6 | Structured replies render from their immutable snapshots and jump to targets when possible | PASS (code+tests) | `crates/mobile/src/layout/tests.rs` (`a_reply_quotes_the_entry_it_answers`, `a_reply_links_when_its_target_arrives_later`); the Tester conversation doc carries `replyTo` entries. A fresh device check needs a signed-in agent (T4) | blocking the gate (#169) for the device half |

### Composer and interaction

| # | Scenario | Result | Evidence | Classification |
| --- | --- | --- | --- | --- |
| C1 | `@` completion includes bots and files without encoding collisions | PASS (code+tests) | `apps/ios/ZeronTests/MentionIndexTests.swift` covers the bot-handle vs file-basename collision (`@hermes` / `@bots/hermes` / `@/hermes`) and every `FileMatch` path it uses is plain ASCII, so the **iOS index is tested with ASCII paths only**. The shared encoding half is covered in Rust: `crates/proto/src/file_mentions.rs` `provider_text_preserves_paths_and_literal_examples` round-trips `src/a file#[x].rs` and `src/é.rs` through `local_file_link`/`file_mention_links`, i.e. spaces and non-ASCII are covered — **CJK is the only uncovered case**. The handles visible on home (`@settings`, `@q-a`, `@tester`, `@wiki`, `@mac`, `@tester-2`) are the ones the index uses. The list itself needs a keypress/tap → not exercised; #169 must exercise the CJK half on a device | blocking the gate (#169) |
| C2 | Sending `@bot` invokes `MentionBots` after the successful message send | PASS (host) | Sending into a real chat through the host's MCP produced the mention delivery path (`send_message` → run) and the engine log shows the chat attaching and the run starting. On the client side only the plain-text send is covered (`crates/client/tests/demo.rs` `send_streams_a_reply_and_adopts_the_echo`); the FFI `SendRequest` in `crates/mobile/src/client_ffi/session.rs`, including the mention/reply payload, has no test, and the phone-side send was not exercised | blocking the gate (#169) for the device send |
| C3 | A structured reply can be created with the pinned reply strip | NOT EXERCISED (host) | Reply strip is a tap/long-press surface. The reply payload is covered on the Rust side (`crates/proto/src/agent.rs` `run_request_reply_target_default_round_trip_and_block` — replyTo JSON plus prompt block; `crates/client/src/session/mod.rs` `a_reply_excerpt_is_one_trimmed_line`), but the composer-side payload (`SendRequest.replyTo`) and the strip itself have no test. `QueueEditTests` covers queued text edits, not replies. No device evidence | blocking the gate (#169) |
| C4 | Questions and approvals can be answered from the relevant conversation | NOT EXERCISED (host) | No question/approval was pending on the host during the audit. The `respond_input` call behind `CoreSessionSource.answer` is covered by `crates/client/tests/demo.rs` `questions_answer_through_respond_input`, but the iOS wiring (`SessionSource.answer` → `CoreSessionSource.answer`) has no test in `apps/ios/ZeronTests`, so the phone-side answering half is uncovered | blocking the gate (#169) |

### Operational behaviour

| # | Scenario | Result | Evidence | Classification |
| --- | --- | --- | --- | --- |
| O1 | Host offline and unsupported-host cases are understandable | GAP | `home-offline.png` (engine stopped, phone relaunched): the list renders, every bot silently reads `Idle`, and there is no host-offline banner or stale marker on home or in the session header. Compare `home-live.png` where Q&A reads `Working` | blocking the MVP (#166) |
| O2 | Foregrounding or reopening refreshes device-local bot/task/automation state | PASS (device) | Relaunching after host-side changes (thread counts changed by the audit's sends) repainted the bot rows and activity bar from the host | — |
| O3 | No mobile settings or host configuration screens are needed for the above | PASS (device) | Every scenario above ran with only `-dev`/`-edge` launch arguments; the phone's `Settings` is the device surface, not host configuration | — |
| O4 | No push notifications are required for the above | PASS (device) | All state arrived through the live connection; notifications were never enabled on the simulator | — |

## Findings

1. **Offline host is invisible (O1, also H3).** With the engine stopped, home shows the last-known
   list and every row reads `Idle`; the previously `Working` bot simply loses its marker. There is no
   banner, badge, or stale hint, and the session header keeps advertising the bot's harness/model.
   **Blocking the MVP** — tracked in #166.
2. **A chat that the host has never published renders empty.** On a fresh edge, opening an ordinary
   chat shows a blank transcript until the host attaches that chat (a send or an open session does it);
   screenshots before/after the attach (`chat-hermes.png`) show the difference. Production edges already
   hold published docs, so this is an onboarding sharp edge rather than a regression.
   **Post-MVP** — tracked in #167.
3. **Failure text is very long.** `chat-hermes.png` renders a harness failure card whose body includes
   full stderr (dozens of lines of plugin logs). Legible and correctly attributed, but it dominates the
   transcript. **Post-MVP** — tracked in #168.
4. **Eight scenarios never ran on a device and three ran only in part** (H4, B3-open, B4, T2-expand,
   T4, T5, T6-device, C1, C2, C3, C4). **Blocking the gate** — tracked in #169; #141 stays open until
   it lands.
5. No other integration defect was found in scope: home ordering, bot conversation routing, task
   chips/thread counts, speaker attribution, and backstage collapse all behaved correctly against real
   host data.

## Fixes

No code fix was made: nothing in scope was a small integration seam that could be changed and verified
on this host. This is not a clean sweep — O1/H3 was exercised here and fails (#166), and the eleven
touch-only rows above are unverified (eight) or only partly verified (three) rather than passing
(#169). The two remaining findings (#167 empty first publish, #168 long failure cards) are rough
edges, not integration seams.

## Remaining gaps

- **Blocking the MVP**: offline host state (#166). The gate row O1/H3 fails as audited.
- **Blocking the gate**: H4 row menus, B3 child-thread open, B4 bot info, T2 expand, T4 `BotReply`,
  T5 automation cards, T6 device check, C1 `@` list, C2 phone send, C3 reply strip, C4 answers — one
  device pass with touch input and a signed-in agent harness (#169).
- **Post-MVP**: empty transcript before the host publishes a chat (#167); failure cards that dump full
  stderr (#168).

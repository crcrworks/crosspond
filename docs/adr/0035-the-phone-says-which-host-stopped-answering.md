# 0035 — The phone says which host stopped answering

- Status: accepted
- Date: 2026-12-02
- Issue: #166
- Builds on: 0033 (bots above the chats), 0030 (bots from the registry,
  ledgers from the host)

## Context

The mobile MVP audit (#141, findings O1/H3) stopped the host engine and looked
at the phone: the home page kept its last list, every bot read `Idle`, and the
bot that had been `Working` simply lost its marker. There was no banner, no
badge, no stale hint — and the session header went on advertising the bot's
harness and model as if it could answer.

The registry is not wrong about this. A device's `online` is presence, a
heartbeat (`WorkspaceSnapshot::devices`, `PRESENCE_FRESH_MS`), so a host that
stopped beating does turn `online: false` within the window. But the page said
nothing about it: the bot row model already had an `offline` state and the cell
the word `Offline`, while the chats around it kept their `Done` / `Working`
words, and nothing anywhere said *why* the rows stopped moving or *how old*
they were.

That is the most common real failure — the laptop slept, the engine crashed,
the port was wrong — and the audit's scenario ("the first place to act is
readable from the offline state") fails on it: a person cannot tell "nothing is
running" from "the host is gone".

## Decision

**A page drawn from a host's last-known rows says so, once, above them.**

- **The home page carries a strip above the Bots section**, not a modal and not
  a badge on every row. Its first line names the host when one is silent
  (`CRCR's Mac Studio is offline`) and counts when several are; its second line
  says what the rows below are and how old the newest beat is (`Showing what
  they last reported · last seen 12m ago`).
- **Only hosts that something is placed on count**: the devices of this
  account's bots and of the chats the page lists (front page, folders, project
  groups, archived). A Cloud machine is online by definition — its own
  wake/start trouble is a session's business, not a presence beat — and this
  phone is never a host its own rows wait on.
- **This phone having no network outranks the hosts' silence**: `You're offline`
  in one line, because the hosts may be fine.
- **A chat whose host is silent says it twice, where the chat is**: the header's
  second line ends in `· offline` (`crosspond @ Mac Studio · offline`), and the
  composer's model chip is replaced by a pill — `Host offline — sends are
  saved`. The chip's menu would need the host to answer, and what is typed is
  durable in the session doc either way (`QueueCommand`, offline sends queue).
- **The reading is pure and derived.** `HostReach.read(devices:placedOn:
  phoneOffline:)` takes the snapshot's devices and where the listed rows live
  and returns the hosts that stopped answering; `AppModel` recomputes it on
  every workspace refresh and on its 30-second clock, so staleness decays
  without needing an event to arrive.
- **A debug rig draws it without a host.** `-host-offline` (DEBUG only) reads
  every answering host as gone, so the home strip and the session pill can be
  seen — and shot for the issue — on the demo dataset, where there is no engine
  to stop.

Why a page-level strip rather than a mark per row: reachability is per host,
not per row, and one sentence above the list is where "the host is gone" is
told apart from "nothing is running"; a row that dimmed itself would still say
nothing about the other rows drawn from the same host. The bot rows keep their
own word (`Offline`) because the row model has one; chat rows keep theirs and
rely on the strip.

## Consequences

- A person can tell "nothing is running" from "the host is gone" without
  opening a chat, and the rows a silent host left behind are labelled as its
  last words rather than read as live.
- No new synced field and no new host RPC: the strip cannot be fresher than
  presence (45 s window plus the app's 30 s clock), so it is not a liveness
  probe and does not pretend to be one.
- The session header's subtitle only shows in the `⋯` menu today (the nav bar's
  title view is deliberately empty), so the visible session-side signal is the
  pill; the subtitle is what the menu says.
- Android has no equivalent yet.

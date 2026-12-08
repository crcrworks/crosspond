# 0079 — A bot's browser is the app's pages, reached by ref, one tab at a time

- Status: Proposed (implemented: `crates/proto/src/browser.rs` (the wire),
  `crates/browser` (the registry, the scripts, the door), `apps/zgx/src/browser.rs`
  and `browser_host.rs` (the host), `crates/engine/src/rpc/browser.rs` (the RPC and
  the owner), `crates/mcp/src/tools/browser.rs` (the tool))
- Date: 2026-12-08
- Issue: [#472](https://github.com/crcrworks/crosspond/issues/472)
- Builds on: [0071](0071-a-gui-machine-is-a-tasks-operated-by-the-a11y-tree.md)
  (a GUI machine is operated by a tree, not by pixels), ADR 0006 (a bot's work
  is a thread's)

## Context

Crosspond's own window has browser tabs (`apps/zgx/ui/screens/panel/browser.luau`,
`ui.web` controllers). A bot's work regularly stops at a page: a README behind a
cookie wall, a form only the site accepts, a sign-in the person asked it to walk
through. The alternatives on the table were what every other agent framework
does — a remote-controlled Chrome with a CDP debug port — or nothing.

A CDP port is the wrong shape here four times over: it is a port any local
process can reach, it exposes `Runtime.evaluate` (arbitrary JavaScript in a page
holding the person's sessions), it names elements by coordinates or selectors
that go stale invisibly, and it makes a second browser with a second profile
rather than the pages the person is already looking at.

## Decision

**One, the app owns the pages and the engine asks it.** `ui.web` lives in the
zgx process. The engine gets a call and asks that process over its own door:
one TCP listener on `127.0.0.1`, bound to port 0, whose port and a
per-run bearer are written into the engine's data dir
(`browser-host.json`), the same directory and permissions as `ipc-token`. The
door's thread hands the call to the window's own thread and waits for the
answer; nothing on the network but loopback, no CDP, and a page is never
reachable without the bearer.

**Two, the wire is typed and bounded, not JavaScript.** `BrowserCall` is a
verb and its arguments (`crates/proto/src/browser.rs`); the only scripts a page
runs are `zeron_browser::script`'s two constants, and every argument is quoted
into them as JSON. `Snapshot` is at most 400 nodes, 24 deep, names clipped to
200 characters, each node carrying a ref (`e12`), its role, its name and a
handful of states.

**Three, a ref is the snapshot's, and it dies.** The page's script numbers its
own elements into `window.__zeronBrowser`, and the registry keeps the refs by
generation. A navigation, a DOM swap the page's MutationObserver sees, a
person's takeover, or a click the page reports as changing it bumps the
generation: a ref of an older one is `StaleRef`, whose words say to take a new
snapshot. A ref is never resolved as a selector, so a model cannot name an
element it was not handed.

**Four, one queue per tab.** A call holds its tab's queue while it runs; another
tab's call takes its own and goes ahead. Two calls on one page never interleave
(a page's script can take a second), and a person's click in another tab is
never behind a bot's.

**Five, a person's field stays the person's.** A node that asks for a password,
a payment, a one-time code or a confirmation is marked sensitive in the
snapshot, and `fill` or `click` on one is refused with words that name it: the
snapshot never reads a field's value, and a model cannot type into it. A tab the
person takes over is refused for acting (`TakenOver`) until they let it go.

**Six, ownership is the transport's.** A tab belongs to the chat that opened it.
The engine takes that chat from its own token (`caller`), rewrites `chatId` for
an agent's call (`agent_gate`), and the host resolves a named tab only within
that chat's list: another chat's name is `NoSuchTab`, never a peek at it.

## What a model sees

One tool, `browser`, with an `action` (like `desktop`, for the Antigravity
budget in issue #107): `list`, `open`, `snapshot`, `click`, `fill`, `press`,
`scroll`, `wait`, `navigate`, `back`, `forward`, `reload`, `screenshot`,
`close`, `status`. A snapshot comes back twice — as the typed nodes and as an
indented `tree` of lines — because the lines are what a model reads and the
nodes are what its next call names.

## An open piece

The door, the registry, the tool and the engine's ownership are built and
tested. What is not finished is the last hop inside the app: a `BrowserCall`
runs on the window's thread, and a page's `eval` is answered by the scripts on a
later turn of that same thread, so the call must not block it while it waits.
The pump that takes a call off the door (`apps/zgx/src/browser_host.rs`) does
exactly that today — it runs the call to its end — and a page that has to answer
asynchronously (every `snapshot`, every `read`) therefore never gets its turn.
The fix is to drive a call as a task on the app's own executor and make each
page wait a future woken by the shared `browser.answers` signal, so the loop
keeps ticking while a call waits; the registry, the wire and the tool do not
change for it.

## Consequences

- The app must be running for a bot to reach a page. That is deliberate: the
  pages are the person's, and a closed window is not a silent second browser.
  A bot is told so in words (`browser-host.json` missing, or its pid gone).
- A bot's tab is one of the app's own `ui.web` pages (its id is
  `bot-<owner>-<n>`, made by the panel's page factory), so its snapshot keeps
  working while the panel is on another tab. Showing it in the panel's strip,
  so a person can watch it, is the next step: today a person opens a page of
  their own, and the bot's tab is the app's page when they go to it.
- A screenshot is the window's own frame of the page's node: native pages
  (`ui.webview`) are the platform's to draw, so a picture of one is what the
  host already had under it, which the tool's words say.
- No JavaScript, no coordinates, no cookies a bot may read: what a page offers
  as accessible, semantic nodes is the whole surface.
- Not in this slice: a bot driving a tab on another of the person's devices
  (the door is this device's), downloads, and a page's files.

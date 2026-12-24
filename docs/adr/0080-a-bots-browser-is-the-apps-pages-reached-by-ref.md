# 0080 — A bot's browser is the app's pages, reached by ref, one tab at a time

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

**Three, a ref is its element's, and it dies with the element.** Every read
and every act runs `script::BASE` first, which gives the page its refs' home
(`window.__zeronBrowser`). A snapshot keeps the element→ref pairing: a node
still in the page keeps the ref it had, and only a new node gets the next
number. Reading the page again therefore does not retire a ref, and there is
no `MutationObserver` bumping a generation on every child added. The page's
generation is the document's: a replaced document (`document` itself changed)
bumps it, a snapshot carries it, and an act carries it back. On the host's side
a navigation (`Registry::changed`, which the panel's browser tab calls as its
page navigates, and `browser_bot.luau` exposes as `Bot.changed`) bumps the
tab's generation. A node that leaves the page, or whose role or name is no
longer what the snapshot read, is refused when it is acted on. Both are
`StaleRef`, with the cause (document replaced / node removed / node changed)
and the live generation in its words; a node that left retires only its own
ref. A ref is never resolved as a selector or by a role/name match, so a model
cannot name an element it was not handed and an ambiguous replacement is
stale rather than a guess.

**Four, one queue per tab.** A call holds its tab's queue while it runs; another
tab's call takes its own and goes ahead. Two calls on one page never interleave
(a page's script can take a second), and a person's click in another tab is
never behind a bot's. The door serves each connection on a thread of its own, and the app's own
requests are taken one in flight **per page** (`browser_bot.luau`): two chats'
pages are two pages, at the wire and in the app. Measured: two 300 ms calls
took 614 ms when the door answered one at a time (~310 ms now), and two pages
holding their scripts open run at 2 at once in the app's drain (1 before). A
`wait`'s polls name no ref, so they are armed `null` (unarmed) and never
refused on a page's generation. An act can ask for a fresh snapshot in its own
reply (`includeSnapshot`), and its `changed` says the page may have moved:
success is confirmed from that reply, not by taking a snapshot merely to
check.

**Five, a person's field stays the person's.** A node that asks for a password,
a payment, a one-time code or a confirmation is marked sensitive in the
snapshot, and `fill` or `click` on one is refused with words that name it: the
snapshot never reads a field's value, and a model cannot type into it. A tab the
person takes over is refused for acting (`TakenOver`) until they let it go.

**Six, ownership is attribution, not a barrier.** A tab records the chat that
opened it (or the person, for a tab they opened in the Browser), and the engine
takes that chat from its own token (`caller`), rewriting `chatId` for an agent's
call (`agent_gate`). Amended by issue #1040: any chat may list, inspect and act
on any tab in Crosspond's window — the person's tabs and other chats' included
— because the person asked for one agent to pick up work in the tabs already
open; `open` still attributes a new tab to the calling chat. A tab the person
has taken over remains refused (`TakenOver`) until they let it go, and the
sensitive-field and no-JavaScript rules are unchanged. External browsers remain
out of scope.

## What a model sees

One tool, `browser`, with an `action` (like `desktop`, for the Antigravity
budget in issue #107): `list`, `open`, `snapshot`, `click`, `fill`, `press`,
`scroll`, `wait`, `navigate`, `back`, `forward`, `reload`, `screenshot`,
`close`, `status`. A snapshot comes back twice — as the typed nodes and as an
indented `tree` of lines — because the lines are what a model reads and the
nodes are what its next call names.

## Consequences

- The app must be running for a bot to reach a page. That is deliberate: the
  pages are the person's, and a closed app is not a silent second browser.
  A bot is told so in words (`browser-host.json` missing, or its pid gone).
  The pages live in a dedicated invisible host window (`browser-host`, opened
  unseen by the app host), not in the main window: hiding, minimizing,
  switching chats or closing the main window leaves the app process and the
  bot's pages alive. The panel viewer and the host window share one `ui.web`
  controller through the existing claim stack (one view at a time); platform
  limits of an occluded hidden window are noted in
  `docs/design/bot-browser.md`.
- A bot's tab is one of the app's own `ui.web` pages (its id is
  `bot-<owner>-<n>`, made by the panel's page factory), so its snapshot keeps
  working while the panel is on another tab. **Showing it is mounting that
  page** (issue #535): `BrowserTabs` lists every tab the window holds with the
  task or thread its owner resolves to, and a row opens the actual page in a
  browser tab (`Panel.open_bot_tab`). The list is the Browser's start page,
  beside the address field (issue #561): one Browser, for the person and for
  the agents, rather than a second "Bot browser" panel tab next to it. A page
  has one controller and one view:
  the panel tabs that want it keep a claim stack (`browser_bot.luau`'s
  `claim`/`release`), so opening a viewer gives the page up in its owner's
  panel and closing the viewer gives it back, and the window's hidden mount
  (`browser_bot.luau`'s `host`) takes it only when no panel does. The browser
  tab's existing take-over toggle is the viewer's input: a person who uses the
  page makes the bot's acting calls wait, and the page's own controls are the
  person's, not a forwarded pointer over a picture.
- A screenshot is refused, in `zeron_browser`'s own words: a native page
  (`ui.webview`) is the platform's to draw, and zgx's picture of the window is
  what it drew under the page. The verb is in the wire for a host that can
  take one, so a caller is told why not rather than that it is unknown. A
  viewer does not need one: it mounts the page itself (the first option in
  issue #535), which is why no DOM mirror and no platform capture layer were
  added.
- No JavaScript, no coordinates, no cookies a bot may read: what a page offers
  as accessible, semantic nodes is the whole surface.
- Not in this slice: a bot driving a tab on another of the person's devices
  (the door is this device's), downloads, and a page's files.

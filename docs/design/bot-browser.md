# A bot's browser

Issue [#472](https://github.com/crcrworks/crosspond/issues/472). The decision
and its reasoning are [ADR 0080](../adr/0080-a-bots-browser-is-the-apps-pages-reached-by-ref.md);
this page is what a person running it needs.

## What it is

A bot's work often stops at a page: a form only the site accepts, a sign-in the
person asked it to walk through, a README behind a cookie wall. `browser` gives
it the browser tabs of **Crosspond's own window** — the pages the person is
already looking at — instead of a second Chrome with a debug port.

It acts by **ref**, never by JavaScript or coordinates:

```text
browser { action: "open",   url: "https://example.com/settings", title: "Settings" }
browser { action: "snapshot" }
browser { action: "click",  ref: "e4@1" }    # the Save button the snapshot named
browser { action: "fill",   ref: "e9@1", text: "cats", includeSnapshot: true }
```

A ref belongs to its element, not to one snapshot: taking another snapshot
keeps the refs of nodes still in the page and issues numbers only for new
ones. A successful act is its own confirmation (`changed` says the page may
have moved); `includeSnapshot` brings the view back in the same reply instead
of a second call.

## The pieces

| where | what |
| --- | --- |
| `crates/proto/src/browser.rs` | the wire: `BrowserCall`, `Snapshot`, `TabInfo`, `BrowserError` |
| `crates/browser` | the registry (tabs by chat, refs by generation, one queue per tab), the two page scripts, the door (`door.rs`) |
| `apps/zgx/src/browser.rs` | the host: the app's `ui.web` pages behind the registry |
| `apps/zgx/src/browser_host.rs` | the door's thread and the pump that runs a call on the window's thread |
| `apps/zgx/ui/screens/panel/browser_bot.luau` | the scripts' half: makes a tab's page, runs the host's scripts, answers |
| `crates/engine/src/rpc/browser.rs` | `Browser`: the owner from the calling chat, the door in the data dir |
| `crates/mcp/src/tools/browser.rs` | the `browser` tool |

## What is guaranteed

- **No debug port.** One loopback listener, bound to port 0, whose port and a
  bearer minted for the run are written into the engine's own data dir
  (`browser-host.json`). Any local process could read that file — it is the
  engine's token directory — and nothing else can reach the door.
- **No JavaScript.** The only scripts a page runs are `zeron_browser::script`'s
  two constants. Every argument a call carries is quoted into them as JSON.
- **Bounded snapshots.** 400 nodes, 24 deep, 200 characters a name, and the
  reply says when it was cut.
- **A ref belongs to its element.** Every read and every act runs
  `script::BASE` first (the refs' home). A snapshot keeps the existing
  element→ref pairing and renumbers only new nodes, so reading the page again
  does not retire the refs the model holds; there is no `MutationObserver`
  bumping on every DOM change. The page's generation is its document's, and a
  navigation bumps the tab's (`Registry::changed`, called by the panel's
  browser tab as its page navigates, and `Bot.changed`). A node that left the
  page, or whose role/name changed, is refused when acted on. The stale error
  names its cause and the live generation, and the recovery is one new
  snapshot and one retry with its ref. A ref is never resolved as a selector,
  and an ambiguous replacement is stale rather than a guess.
- **One queue per tab.** Two calls on a page are one after the other; two pages
  are at the same time, because the door serves each connection on a thread of its
  own and the app takes a request per page, not one for the window (a `wait`'s
  polls name no ref, so they are unarmed and never refused on a generation).
  A person's click in another tab is never queued behind a bot's.
- **A person's field.** A password, a payment, a one-time code or a
  confirmation is marked sensitive, never read, and refused for `fill`/`click`.
  A tab the person takes over is refused for acting until they let it go.
- **Ownership is attribution.** A tab records the chat that opened it, or the
  person for a tab they opened in the Browser (`panel-browser-<tab>`); the
  engine takes the calling chat from its own token when a new tab is opened.
  Any chat may `list`, inspect and act on any tab in Crosspond's window —
  the person's tabs and other chats' included (issue #1040) — while a tab the
  person took over still refuses acts until they let it go.
- **The app is the browser.** The pages live in Crosspond's process; if the
  app is not running there are no pages, and the tool says so in words rather
  than opening a second browser. A dedicated invisible host window
  (`browser-host`, declared by `browser_bot.luau`'s `declare_host` and opened
  unseen by the app host) mounts the pages no panel shows, so hiding,
  minimizing, switching chats or closing the main window does not stop a bot's
  page (or a person's followed tab); the app process stays alive while that
  window is open.

## What a model sees

`snapshot` answers twice: the typed nodes, and a `tree` of lines — depth by
indent, then `ref role "name" [states]`, with a sensitive node marked "(the
person's)". The lines are what it reads; the refs are what it acts on. An
act's reply carries `changed`, and `includeSnapshot: true` asks for a fresh
snapshot in the same reply, so a snapshot to confirm a click is not needed. A
stale ref's refusal says whether its document was replaced or its node left or
changed, and names the generation that is live.

`list` is every tab the window holds (`id`, `web`, owner, address, title,
whether a person took it over): the person's own Browser tabs and every chat's
bot tabs. A tab is named by its `tab` id (or its `web` page id). A bot's tab is
one of the app's pages (the panel's page factory makes it), made when the bot
first acts and reached by its id; a tab the person opened is followed into the
same registry when the panel makes its page, and the window's hidden mount keeps
either running while no panel shows it.

`screenshot` is refused, in words: a page is the platform's own view, and zgx's
picture of the window is what it drew under the page, not the page. It is named
in the wire and the tool for a host that can take one (a future page drawn into
the window), so a caller's `screenshot` fails as a statement rather than an
unknown verb.

## The skill a bot reads

The declaration says what the tool is and what it refuses; how to work it — the
loop, the recovery, the steps a bot must hand back — is a skill, the same way
the workflow procedure is. Adding it to the declaration had made the tool's
text a manual, and a declaration is what a harness has to carry whole.

The skill ships as `crates/engine/skills/browser/SKILL.md` and is seeded into
`<bot home>/.agents/skills/browser/SKILL.md` (`crates/engine/src/bundled_skills.rs`):
on home creation, by the boot walk over existing homes, and before each turn.
That folder is the cross-agent convention every adapter already discovers, so a
harness that injects skill descriptions into its prompt (Pi, Claude Code, Codex)
finds it with no new mechanism. The body carries
`<!-- zeron-skill: browser … -->`: a later engine refreshes a copy it wrote
(the shipped words must match the shipped tool), and an unmarked skill of the
same name — a person's, a bot's — is never touched. Unlike the `development`
pair, the file comes back when deleted: it is engine text about an engine tool,
not a procedure the person was given.

Discovery alone is not enough. A thread that runs in a project checkout reads
that checkout's skills, not the bot's home (ADR 0023), and the browser is
offered in threads — exactly the runs that may be in a checkout. So a thread,
a subbot's thread and a collaboration thread are told the file's absolute path
in the prompt (`bots.rs`, `browser_skill_note`), which their file tools can
read from any working folder. That one line is progressive disclosure: the
whole skill is read when the work is a page, never in every turn.

A copy in this repository's own `.agents/skills` was rejected: it reaches only
bots working in this checkout, which is the opposite of what a shipped tool
needs. A device-wide shared skill would have been a second definition to keep
in step, and the shared library is the person's to attach, not the engine's to
fill.

## Watching a bot's page

The person sees the page itself, not a picture of it (issue #535), in the same
**Browser** the person uses (issue #561: the old Browser and the separate Bot
browser were two entries side by side, and are one now). The Browser's start
page — a tab with no address yet, opened from the panel's home's Browser row —
lists every tab the window holds, with the task or thread its owner resolves
to, under the address field. A row opens the actual page in a browser tab of
the panel: the same `bot-<owner>-<n>` page the bot acts on, with the browser
tab's own **Take over** toggle. A thread footer's Browser action
(`Panel.open_bot_browser`) opens a Browser whose list is that chat's tabs
alone. Nothing in the list opens a tab by itself, and with no bot tabs it says
so. The address bar, history, previews, find, downloads, zoom and the element
picker (a page's parts attached to the message) are the person's, unchanged:
the merged Browser is the old browser tab plus the bots' list, not a new
surface.

A page has one view. The panel tabs that show it keep a claim stack
(`browser_bot.luau`'s `claim`/`release`): opening a viewer takes the page from
its owner's panel, and closing the viewer gives it back. Closing a viewer of
another chat's page lets the page go rather than closing it: the dedicated
hidden host window's mount keeps it running (`browser_bot.luau`'s `host`),
with the bot's work, which is what lets a bot's `snapshot` answer in a chat
that is not in front (issue #492). Showing a viewer in the panel and mounting
it in the host window are the same `ui.web` controller in two windows (one
view at a time, handed over by the claim stack).

A row's × ends the bot's own tab, not a viewer of it (issue #565): the person
is the owner, so what they close is the page the bot works in. That is the
same call a bot's own `close` makes — `Browser {action = "close"}`, asked of
the app's registry through `browser.call` (`browser_api.close_tab`) — so
there is one close path rather than a person's and a bot's. The page goes
with the tab, and the bot's next call naming it is refused by name
(`BrowserError::NoSuchTab`), which is how a bot learns the person closed it:
the recovery is the one it already has for a page that is not there. The ×
shows under the row's pointer, as the panel's tab strip shows its own.

`BrowserTabs` is the app viewer's read (filtered to the bots' tabs); an agent
lists every tab in the window through its `browser` tool and is refused
`BrowserTabs` itself. The door's `ALL_OWNERS` is only a name the app sends over
the same bearer, so it grants nothing a bot's call can use.

The panel reaches it through the app's own bridge: `BrowserTabs` is a host
action (`apps/zgx/src/browser.rs`) that asks the engine and hands the scripts
the rows it answered. A `ui.call` hands back a promise **userdata**, never a
table, so a screen guards the call — which throws when the host registered
no handler — and never the promise's shape. Judging `type(promise) ==
"table"` read a working read as a missing handler and put the list in its
error state over an engine that had answered (issue #549).

## The invisible host window and platform limits

The pages are mounted in a dedicated `browser-host` window (`WindowOptions`
with `visible: false`, no decorations/shadow/resizing/window tabs), so the
main window's visibility, minimization, chat switches or closing do not decide
whether a page is mounted. The host window's string is the same script host's
`ui.web` controllers and claim stack as a panel viewer: the claim stack gives
a page's one view to the panel while it shows, and the host window mounts it
otherwise. When the main window closes, `browser.panel_open` turns false and
the host window takes every page back even if a panel left a claim behind; the
door's pump runs on the host window's executor and the host window's
`window_view` keeps the script host alive. The app process stays alive while
the host window is open.

What to check by hand on a real desktop (the UI tests cover layout and
ownership, not the platform web process):

- macOS: a hidden (`orderOut`) window still lays out and attaches its WKWebView
  (zgx draws its hidden first frame), and explicit `load`/`evaluateJavaScript`
  calls reach the web process. WebKit may throttle `setTimeout` /
  `requestAnimationFrame` and background timers in an occluded or hidden
  window, and a page that relies on a timer-driven redirect may take longer;
  `snapshot` (explicit eval) and `open`/`click`/`close` still answer. Check by
  hiding the app (⌘H), minimizing the main window, switching chats and closing
  the main window while the process stays in `pgrep zeron-zgx`, then running
  `browser` `open` → `snapshot` → `click` → `close` against a non-panel chat.
  If the page is shown in a panel viewer, its one view is in the main window:
  the same occlusion caveat applies to a minimized main window until the
  viewer is closed or the chat switched, which hands it back to the host.
- Linux (X11): a hidden window still draws its first frame and attaches
  WebKitGTK pages. Linux (Wayland): zgx maps a window as it first draws and
  draws nothing before it is shown, so the invisible window may not mount a
  page until shown; that is a known Wayland limitation of this design rather
  than a regression from the old in-main-window mount. Verify with a hidden
  window on X11 and, on Wayland, report if a tiny offscreen window is needed.
- Windows: WebView2 attaches through the native host; an unshown window is
  expected to keep its page process, but occluded/hidden rendering may still be
  throttled by WebView2. Check with the same manual sequence.

If an OS suspends or kills the hidden web process, the existing per-request
deadline answers in words (15 s in the scripts, 20 s in the host) and the next
call reports the page's refusal instead of hanging the bot.

## Not in this slice

- A page whose script does not answer within 15 s is given up on, with the
  tab's turn let go (issue #492).
- A bot driving a tab on another of the person's devices: the door is this
  device's.
- Downloads, a page's files, and cookies a script may read.
- Recording what a bot did in a page for an audit beyond the transcript's own
  call rows.

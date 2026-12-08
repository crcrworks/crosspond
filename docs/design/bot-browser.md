# A bot's browser

Issue [#472](https://github.com/crcrworks/crosspond/issues/472). The decision
and its reasoning are [ADR 0079](../adr/0079-a-bots-browser-is-the-apps-pages-reached-by-ref.md);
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
browser { action: "click",  ref: "e4" }      # the Save button the snapshot named
browser { action: "snapshot" }               # the page moved: the refs did too
browser { action: "fill",   ref: "e9", text: "cats" }
```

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
- **A ref dies with its page.** A navigation, a DOM swap, a takeover, or a click
  that reports a change bumps the page's generation: a ref from before is
  refused, and the words say to take a new snapshot. A ref is never a selector.
- **One queue per tab.** Two calls on a page are one after the other; two pages
  are at the same time. A person's click in another tab is never queued behind a
  bot's.
- **A person's field.** A password, a payment, a one-time code or a
  confirmation is marked sensitive, never read, and refused for `fill`/`click`.
  A tab the person takes over is refused for acting until they let it go.
- **Ownership.** A tab belongs to the chat that opened it; the engine takes the
  owner from its own token, and the host resolves a named tab within that list
  only. Another chat's name is "no such tab".
- **The app is the browser.** If Crosspond's window is closed, there are no
  pages, and the tool says so in words rather than opening a second browser.

## What a model sees

`snapshot` answers twice: the typed nodes, and a `tree` of lines — depth by
indent, then `ref role "name" [states]`, with a sensitive node marked "(the
person's)". The lines are what it reads; the refs are what it acts on.

`list` is the chat's own tabs (`id`, address, title, whether a person took it
over). A bot's tab is one of the app's pages (the panel's page factory makes it),
made when the bot first acts and reached by its id: a page its snapshot reads
while the panel is on another tab.

`screenshot` is the window's own frame of the page's node — a native page is the
platform's to draw, so a picture is of the box it occupies — and it is for when
the look itself is the question.

## An open piece

A call currently runs on the window's thread to its end, and a page answers on a
later turn of that same thread: a `snapshot` or a `read` therefore waits for a
turn it is blocking. The fix (a call driven as an app task, each page waiting a
future woken by `browser.answers`) is `apps/zgx/src/browser_host.rs`'s next
change; the registry, the wire and the tool stand as they are. Everything up to
that hop — the door, ownership, the bounded snapshot and its refs, the tab
queues, the refusal of a person's field — is built and tested.

## Not in this slice

- Showing a bot's tab in the panel's strip (it is one of the app's pages, but
  the strip lists the person's tabs).
- A bot driving a tab on another of the person's devices: the door is this
  device's.
- Downloads, a page's files, and cookies a script may read.
- Recording what a bot did in a page for an audit beyond the transcript's own
  call rows.

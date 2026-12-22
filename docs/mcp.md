# Zeron MCP server

`zeron mcp` serves the Model Context Protocol on stdin/stdout and proxies every
tool into the running engine's localhost IPC (`ws://127.0.0.1:$ZERON_IPC_PORT`,
default 27654) — the same `zeron_rpc` surface the headed app and `zeron sync`
dial. It is a subcommand of the one `zeron` binary: no Node runtime, no extra
install, a few MB resident.

Crate: `crates/mcp` (`zeron-mcp`). The protocol layer is hand-rolled
(`initialize`, `ping`, `tools/list`, `tools/call`; newline-delimited JSON-RPC
2.0) — the repo already owns JSON-RPC framing for the Codex and ACP drivers and
the stdio tool-server subset is tiny, so no SDK dependency was taken.

## Identity

The engine can inject this server into a harness's MCP config with the
originating chat in the environment:

| Variable                | Meaning                                                  |
| ----------------------- | -------------------------------------------------------- |
| `ZERON_IPC_PORT`        | Engine to proxy (default 27654).                         |
| `ZERON_IPC_TOKEN_FILE`  | The engine's IPC bearer file (see below).                |
| `ZERON_CHAT_ID`         | The chat whose agent spawned this server.                |
| `ZERON_DEVICE_ID`       | That chat's host device.                                 |
| `ZERON_SIDE_CHATS_ONLY` | `1`: the agent has no subagent tools of its own (below). |

`ZERON_SIDE_CHATS_ONLY=1`: the host device turned the provider's native
subagents off (Settings → Providers), so `initialize` tells the agent to
delegate with `create_chats` — or, in a bot's own conversation, to start a
thread with `create_thread`/`start_task` (a child chat there reports nothing).
Never set for a chat that has a parent, nor for one whose host doesn't know its
parent yet.

### IPC authentication

The IPC port is loopback-only, but loopback is not an identity: any local
process could otherwise drive the engine (start agents, broker Cloud vault
grants). Every engine start that binds the port mints a fresh 32-byte token
and writes it to `{data_dir}/ipc-token` (owner-only `0600`, atomic replace;
on Windows the file inherits `%LOCALAPPDATA%\Zeron`'s per-user ACL). The
WebSocket handshake must carry `Authorization: Bearer <token>` (compared in
constant time) and is refused with `401` otherwise; the browser `Origin`
rejection (`403`) still applies on top. In-process (in-memory) transports are
unaffected.

Clients resolve the token at every dial — `$ZERON_IPC_TOKEN`, then the file
named by `$ZERON_IPC_TOKEN_FILE`, then `{ZERON_DATA_DIR or ~/.zeron}/ipc-token`
(`zeron_rpc::connect_ipc`) — so they follow the rotation across engine
restarts. The engine hands injected servers the file PATH
(`ZERON_IPC_TOKEN_FILE`), never the token itself: Claude receives this env on
its command line (`--mcp-config <inline json>`), which other local users can
read with `ps`. A client run against a different data dir (e.g. a viewport on
a daemon's port) sets `ZERON_IPC_TOKEN_FILE` to the daemon's file.

When `ZERON_CHAT_ID` is set, every `send_message` is prefixed with a
`[Message from Zeron chat <title> (<id8>) …]` line so the receiving agent and the
human reading that transcript can tell an agent-to-agent message from a typed
one, and the server refuses to message its own chat. The transcript renders
this routing header as “Message from **chat name**”, keeping the full routing
instructions in the stored prompt for agents.

### Parent links

`create_chat` and each request in `create_chats` accept `kind`:

| Input | Placement |
| --- | --- |
| `kind: "chat"` | Standalone session, visible in the left **Sessions** sidebar; no `parentChatId` is written. |
| `kind: "side"` | Child of the explicit `parent` or origin chat. Requires one of those. |
| Kind omitted, origin or parent supplied | Child, preserving the previous default. |
| Kind omitted, no origin or parent | Standalone, preserving terminal usage. |

`kind: "chat"` with a nonempty `parent`, `kind: "side"` without an origin/parent,
and unknown kinds fail before any writes. Empty `parent` uses the default.
The creation result includes the effective `kind`, `chatId`, `deviceId`,
`project` and `parentChatId`. Kind is derived from the parent; it is not persisted.

Children record `Chat.parent_chat_id` (proto) ⇄ `parentChatId` on the registry
row (`Mutate createChat { parentChatId? }`). Any chat may delegate to any provider.
Delegation is one level deep: a chat that has a parent creates no chats at all,
and a new chat's parent (the origin, or an explicit `parent`) must be top-level.
Standalone sessions have no parent.

`cloud: true` runs the child on a Cloud machine of its own (Codex or Claude
Code), cloning the project's GitHub repository; from a Cloud chat, the parent's
repository. Without it, a child of a Cloud chat shares the parent's machine. A
Cloud machine starts children only for the chat it runs, and sees and manages
only those children (docs/design/cloud-device.md, "Delegation").

For children, `parent` (id, prefix, or title) overrides the origin (`ZERON_CHAT_ID`).
`list_chats { parent }` returns children, and chat summaries carry `parentChatId`.
Rows from older engines read as parentless; a dangling parent id is tolerated.

The left sidebar hides chats that have a parent: `AppState::visible_chats`
(the Sessions list, project tabs, jump slots) and the Archived section both
require `parent_chat_id == None`. Children remain addressable by id, deep
link, and every MCP tool; `list_chats { parent }` is how an orchestrator
finds them.

### Injection

The host engine stamps this server onto every run it drives
(`RunRequest.mcp`, additive): the same `zeron` binary with `args: ["mcp"]`
and the variables above, pointed at the port the engine itself serves
(never a port it lost the bind race for). Each driver spells it in its own
dialect and leaves the user's configured servers alone:

| Harness | Where |
| ------- | ----- |
| Claude  | `--mcp-config <inline json>` (no `--strict-mcp-config`)             |
| ACP (Devin, Grok, Hermes, Antigravity) | `session/new` and `session/load` → `mcpServers: [{name, command, args, env}]` |
| Pi | Per-run `--extension` bridges stdio MCP into Pi tools in the native RPC process |
| OpenCode | Child-only `OPENCODE_CONFIG_CONTENT`: `mcp.zeron` on 1.x, `mcp.servers.zeron` on 2.x |
| Codex   | `thread/start` config overrides `mcp_servers.zeron.{command,args,env}` |
| Cursor  | SDK `Agent.create` / `Agent.resume` → inline `mcpServers.zeron`, plus `local.settingSources: ["user", "team", "mdm", "plugins"]` so `~/.cursor/mcp.json` and plugin servers load (not `project`: the SDK skips MCP approvals, so repo-defined servers would run unprompted) |

OpenCode preserves inherited inline configuration and other servers. Its config
shape follows the installed binary's major version. Cursor uses the SDK's
[inline MCP configuration](https://cursor.com/docs/sdk/typescript); OpenCode's
[1.x config layer](https://opencode.ai/docs/config/) and
[2.x MCP format](https://opencode.ai/v2/docs/mcp-servers) differ.
Pi's temporary extension lives only for the native RPC process lifetime;
user settings, extensions, and session arguments remain intact. The bridge
registers the core `zeron_<tool>` tools directly and exposes the rest through
`zeron_tool_search` / `zeron_tool_call` (the lazy surface below), propagates
cancellation and errors, and closes the MCP child when the Pi session shuts
down.

Title runs never carry it. A run with no served port (embedded engine that
lost the bind) gets no Zeron tools rather than a dead server.

#### A frozen tool list

A harness connects these servers once, when it creates a session, and lists
their tools then. Antigravity's `session/resume` reattaches a conversation
without connecting them again — probed against 1.5.20: one `tools/list` at
`session/new`, none at `session/resume` — so a session started before a tool
became visible for its chat would never show it. That is how a Settings bot
saw `automations` without `automation` and reported automation creation as
unimplemented (issue #99).

The engine therefore records the Crosspond tools it hands a session on
`SessionStarted.tools` when the run creates that session (a resume reports the
one it reattached, and leaves the record alone) and, before resuming an
Antigravity session whose recorded surface differs from the one now offered
(`zeron_mcp::offered`) — or that has no record at all, which is every session
started before this record existed — starts a fresh session with the prior
transcript as context: the chat keeps its continuity, only the provider session
is new. See
[ADR 0027](adr/0027-a-resumed-session-whose-tool-list-moved-is-replaced.md).

#### A declaration the harness will keep

Antigravity also drops tool declarations it finds too large, silently, and it
is the *sum* it holds a budget for: a Settings bot offered 75 tools had 67 in
its function table and the eight missing ones were exactly the largest
declarations (issue #107); a bot offered 75 declarations of 60,900 bytes had 71
in its table, totalling 54,803 — again the four largest gone, and the same four
were the largest by any measure (issue #282). Every named harness is handed
the compact form of a declaration over a conservative budget
(`zeron_mcp::offered`, `tools::declarations`), because every request pays for
its words — a bot conversation's whole surface is read each turn (issue #509).
The compact form keeps the same tools with the same schemas — names, types,
enums, defaults, `required` — and shorter prose, the property descriptions of a
delegating parent's `mode` / `wake` included.

Because the harness sheds whole declarations from the largest down until the
sum fits, the surface is fitted here first, the same way and in the same order
but with words: from the largest declaration down, property descriptions go
until the whole surface is under what the harness was seen to keep, so no tool
is lost. A shape that is still over with every description gone says so in the
log and is named in the tests — that is declarations to trim, not silence to
ship. A server started by hand with no `ZERON_HARNESS` keeps the full text.
See [ADR 0029](adr/0029-a-declaration-the-harness-will-keep.md) and
[ADR 0083](adr/0083-a-bots-prompt-is-paid-for-once-per-session.md).

#### Pi's lazy surface: core directly, the rest through search (issue #691)

The MCP server's `tools/list` does not change for Pi: it still returns every
offered tool in one deterministic page, with no cursor. Pi's temporary bridge
(`crates/harness/src/pi/mcp.mjs`) reads that complete list and registers only
the curated core tools directly (`whoami`, devices/projects/chats,
`read_chat`, `send_message(s)`, `wait_for_turn`, `create_chat(s)`,
`create_thread`, `start_task`, `update_task`, `tasks`, bot mail/memory, and
`run_command`/`command_output`/`stop_command`/`list_commands`; keep the list
in sync with `declarations::PI_DIRECT_TOOLS`). It also registers two small meta
tools:

- `<server>_tool_search` (for Zeron, `zeron_tool_search`) searches the
  deferred tools by name, description and schema fields, deterministically,
  and returns up to five matches (at most ten) in stable catalog order. The
  top three exact/strong matches include their input schema, so one search is
  enough to call them, OpenBot-style.
- `<server>_tool_call` (for Zeron, `zeron_tool_call`) calls any tool by original
  or prefixed name with `{name, arguments}` (`tool` is a `name` alias). It goes
  through the same `tools/call` path as a direct tool, so timeout bounds,
  cancellation, error text, `structuredContent` and dead-connection healing are
  unchanged.

`tools::declarations::adapt` follows the same split for `HarnessId::Pi`:
oversized core declarations are still compacted because Pi pays for them on
every request, while deferred declarations keep their full text so the search
result carries the original schema. The other named harnesses remain eager and
keep the compact-over-budget rule from issue #509; Antigravity's whole-surface
fit is unchanged. See
[ADR 0087](adr/0087-a-pi-surface-is-core-tools-plus-search.md).

A bot's own tools (`create_thread`, `start_task`, `message_bot`,
`new_bot_conversation`) are gated on
the run's bot identity, so that identity is read from the chat row rather than
the bot row: a chat row names its bot, and a bot row the doc has not caught up on
must not shrink a run's surface mid-session. When the two disagree the run keeps
the row's answer and the engine logs it (issue #282).

#### Seeing the surface a harness receives

Every path above ends at the same two calls this server answers, so the surface
is inspectable without a provider. Stamp the context and the harness on a
hand-started server and list its tools:

```sh
BIN=target/debug/zeron
{ echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"probe","version":"1"}}}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
  sleep 3; } | ZERON_IPC_PORT=1 ZERON_HARNESS=devin ZERON_CHAT_ID=probe \
    ZERON_BOT_ID=tester ZERON_BOT_WORKSPACE=1 $BIN mcp
```

`ZERON_HARNESS` picks the declaration form (eager named harnesses compact an
oversized declaration, while Pi compacts only its direct core and leaves
deferred declarations full; a server without one keeps the full text), and the
rest put the server in a context — drop them for a plain chat's surface (which
keeps `workflow_state`, and only that, of the workflow tools — ADR 0059).
`ZERON_IPC_PORT=1` is a port nothing serves, so the answer is the static tool
set rather than whatever the engine's plugins add, and it needs no daemon.
Inside a run, `describe_tool` answers the same question, one tool at a time.

Devin shows what it actually received: an oversized `mcp_list_tools` result is
written to `$TMPDIR/devin-overflows-<pid>/<hash>/content.txt`, and
`~/.local/share/devin/cli/logs/devin_*.log` records "Successfully wrote overflow
content to disk" together with every tool call in order. That pair is how
issue #271 was measured.

#### A tool of another context says where it appears

A tool that cannot succeed in a context is not offered there, but silence about
it reads as a missing feature: a bot whose prompt named `collaboration_say`
spent eight calls grepping a truncated listing for a tool its own conversation
correctly does not offer, then reported it missing (issue #271). So the surface
is askable, and a filtered name is named:

- `describe_tool` is offered everywhere. With no `name`, `tools` is every tool
  this chat is offered and `elsewhere` is every built-in tool it is not, each
  with where it appears; with a `name`, that tool's full declaration, `offered`,
  and `appears` where it is offered elsewhere. It is the listing without the
  listing's size — one small reply, never the tool table.
- `tools/call` for a built-in this context is not offered answers where it
  appears, as an `isError` result, instead of `unknown tool`. A name that is no
  tool at all is still `unknown tool`.
- `initialize`'s instructions and the bot prompts say the same: the tools
  listed here are the whole surface for this context, and a tool their text
  names but the list lacks appears in another one.

One workflow tool is not filtered: a chat that holds no task — a plain chat, a
collaboration thread — is offered `workflow_state`, and its answer says where a
workflow is walked instead of being silent (a run belongs to a bot's task, the
bot's conversation opens it with `start_task`, and the thread that task starts
walks it). `action: start` there is refused in the same words, so a chat that is
handed no tool to move a run opens none: an empty position is worse than a
question. The refusal sits in this layer, which holds the marker, rather than in
the engine, which would have to re-derive "a bot works here" (issue #282). The
rest of the group — `advance`, `workflow_criteria`, `workflow_artifact`,
`workflow_review`, `workflow_skill`, `workflow_templates` — stays where a run can
be walked. See [ADR 0059](adr/0059-a-chat-that-holds-no-task-is-told-where-a-workflow-lives.md).

The rules live in `tools::appears_rule`, beside the filter in `tools::offered`,
and `every_filtered_tool_says_where_it_appears` fails when one is filtered
without a sentence or a sentence names nothing filtered. See
[ADR 0054](adr/0054-a-tool-of-another-context-says-where-it-appears.md).

### Forks and the session card

`ForkSideChat { chatId, sourceChatId, parentChatId? }` copies a chat's
history through its latest completed response into a new chat and appends
a `fork` part (a system entry: `sourceChatId`, `sourceTitle`) as the seam;
the transcript draws it as "This chat was forked from <title>". The copy
settles what only the source's runtime could finish: open questions copy
answered, and a spawn chip still `running` in the source copies `failed`
(its `subagentRef` intact). `parentChatId` defaults to the source; a side
chat's own fork button passes its parent so the copy lists as a sibling. The lanes card, under the session card, draws
a chat as a main line with its **side chats** (its children: forks and
`kind: "side"` spawns) and **subagents** (its spawn chips) branching off it,
and opens either in the right pane.

## Tools

Chat status uses the same shared derivation as the sidebar, including OSC 7501
reports from chat-owned terminals. `status` is `working`, `waiting` (on what
will wake it: `waitingOn`), `awaitingInput`, `completed` (an unseen result), `errored`, or `idle`; `sessionStatus` retains the
native execution state. `statusStale` distinguishes expired live reports, and
`terminalActivity` identifies a terminal's input reason or result. Native waits
can return `interrupted`; a lost host is never interpreted as successful
completion. See [agent and terminal status](program-status.md).

Chats are referenced by full id, a unique id prefix, or an exact title.
Projects by id, path, display name, or unique path suffix. Devices by id or
name (default: the local engine's device).

| Tool               | Engine calls                                              |
| ------------------ | --------------------------------------------------------- |
| `whoami`           | `LocalDevice`, `EngineInfo`, origin chat summary          |
| `list_devices`     | `WatchDevices` snapshot                                   |
| `list_projects`    | `WatchSpaces` snapshot                                    |
| `add_project`      | `Mutate createSpace` for a folder, or `RegisterProject` for a GitHub repository URL (cloned/reused, registered, linked; the engine stamps the calling chat as its provenance) |
| `list_harnesses`   | `ListHarnesses` + `ListAgentAccounts` (`targetDeviceId?`) |
| `list_models`      | `ListModels {harness, targetDeviceId?}`                                    |
| `list_chats`       | `WatchChats` + `WatchSessions` snapshots (status merged)  |
| `get_chat`         | above + `WatchDocMessages` opening frame (pending input)  |
| `create_chat`      | `Mutate createChat` (+ `renameChat`; optional first send) |
| `create_chats`     | Concurrent `create_chat` requests with per-request results |
| `send_messages`    | Concurrent `send_message` requests with per-request results |
| `read_chat`        | `WatchDocMessages` opening `reset` frame, rendered        |
| `send_message`     | `QueueCommand` Run / Steer, or `QueueMessage`             |
| `wait_for_turn`    | `WatchSessions` until the chat settles                    |
| `interrupt_chat`   | `QueueCommand` Interrupt                                  |
| `respond_to_input` | `QueueCommand` RespondInput                               |
| `archive_chat`     | `Mutate setChatArchived`                                  |
| `task_status`      | `ListDelegatedTasks` (background delegation only)          |
| `cancel_task`      | `UpdateDelegatedTask cancel` (background delegation only)  |
| `show_visual`      | `PublishVisual {chatId, title, script, assets}` (origin chat only; assets base64 by name, read by the MCP server from the agent's cwd) |
| `show_image`       | `PublishImage {chatId, name, data}` (origin chat only; the file base64, read by the MCP server from the agent's cwd) |

Watch streams are the engine's only read surface (there is no one-shot "get
transcript" RPC); a snapshot is "subscribe, take the first item, drop" — drop
cancels server-side, exactly what the sidebar does on attach.

`send_message` mode `auto` starts idle chats and steers working chats through
their live mailbox without interrupting tools or child processes. Providers
consume it at their next supported input boundary. Only explicit `queue` mode
creates a held queue row. `awaitingInput` refuses and points at
`respond_to_input`. Quiet, long-running turns still receive steering; the host
falls back to starting a turn if the live runtime has already exited.

Claude uses `priority: "next"` and confirms consumption through replayed user
messages. Cursor uses the SDK's native `Run.steer`, waits for active tools to
finish, and retains input until its delivery acknowledgment. New injections do
not wait for earlier delivery acknowledgments; that wait serializes responses
even when the SDK reports a single active turn. These are mid-turn
paths; they do not terminate the harness process. Adapters that only accept input
between turns are labeled **Send next** in the composer.

The opt-in `steering_live` engine test checks a rapid burst, foreground and
background process survival, retained context, exactly-once effects, and ordered
normal queue delivery. For Claude, Cursor and Codex it additionally requires the
burst to finish within the original turn. Set `ZERON_TEST_BURST=6` to reproduce a
six-message burst; select an inexpensive model with `ZERON_TEST_MODEL` and the
harness with `ZERON_TEST_HARNESS`. Codex is checked for child survival during
the active tool: its runtime cleans up background jobs on normal tool completion
even without steering. Other providers also check a job that outlives that tool.

For conversational redirection, run `cargo run -p zeron-harness --example
cursor_steering_probe -- gemini-3-flash`. It sends six bare digits during streamed
prose and requires only the latest requested answer. Counting turn completions
alone cannot distinguish real steering from serial responses inside one run.

`wait_for_turn` after a send is edge-triggered on the `Session` row captured
before the send: it returns on a new `last_completed_turn`, an
`awaitingInput`/`errored` stamp newer than the baseline, or a working→idle
edge. A brand-new chat has no session row until the host picks the run up, so
the wait keeps waiting in that case rather than reporting the unstarted run as
done (this was the one bug the first live run found).

A wait is a poll, not a session (issue #390): `timeout_secs` defaults to 90 s
for `wait_for_turn`, `send_message` and `create_chat`, and may be asked up to
3600 s. A long wait is the wrong shape — the caller is a model turn that can end
and be woken with the result — so the tools say so, and the default is short
enough that a "not yet" costs a poll rather than most of a turn. A blocking call
that times out returns `turn.timedOut` and goes on in the background.

The Pi bridge (`crates/harness/src/pi/mcp.mjs`) used to cap every `tools/call`
at a flat 660 s, cutting waits the schema accepted. Its timer now follows the
call: `timeout_secs * 1000 + 30 s` (the longest request of a batch), with 660 s
only as the fallback for a call that names none. When the bridge does give up,
its error names the tool and the bound and points at `get_chat`, because the
chat may still be working.

### Visual replies

`show_visual` is listed only when `ZERON_CHAT_ID` is set: it shows an
interactive visual (chart, table, dashboard, diagram, simulation, 3D view)
inline in the calling chat, above the agent's final reply. A visual is a Luau
script, not a web page. The script builds its data and state once and returns a
view function; the view returns a tree of `ui.*` nodes (rows, columns, grids,
text, stats, tables, charts, tabs, toggles, sliders, buttons, links, 2D
canvases, 3D scenes, and GPU shaders). Controls call the script's handlers, and Zeron renders
the view again.

`crates/visual` (`zeron-visual`) is the runtime. Scripts run in a Luau sandbox
with only the `string`, `table`, `math`, `utf8` and `bit32` libraries (no I/O,
network, or `require`), a 64 MB memory cap, and a time budget per call (250 ms
for setup, renders and handlers, 60 ms per canvas or scene frame), so a runaway
script fails with an error instead of freezing the app. `math.random` is
reseeded from the visual's id before every call, so random data is identical on
every render and device. The style rules are the API rather than advice: colors
are theme tokens (`text`, `muted`, `faint`, `accent`, `on-accent`, `success`,
`warning`, `danger`, `border`, `chart1`…`chart6`), text sizes are steps on the
transcript's type scale, the font is always the interface font, and layout nodes
have no fill, border, shadow, padding, or font props; using one is an error that
names the rule. 3D scenes render on the GPU (`zeron-visual-gpu`: physically
based materials, shadows, glass with dispersion, glTF models, textures,
environment maps, sprites and bloom), with the runtime's software rasterizer
(`raster.rs`) as the fallback where there's no GPU: Zeron frames an orbit
camera on the geometry and draws it into one transparent image. A visual's
files (`assets`: at most 16, 8 MB each, 10 MB together) are stored beside its
script as `{id}-asset-{name}` with an `{id}-assets.json` list, and travel to
other devices like attachments. `ui.shader` takes Shadertoy-style GLSL
(`mainImage`, `iResolution`, `iTime`, `iMouse`, plus `iCamera` for an orbit
camera, named float inputs bound to the script's state, `iNoise`, and up to four
Shadertoy-style buffer passes read as `iChannel0`-`3`, with feedback from their
own previous frame); `zeron_visual::shader` wraps each pass in a GLSL 4.50
program and validates it with naga, so a compile error reaches the agent with
its pass and line. A shader composites onto the chat by `blend` (`alpha`,
`light` for emitted light where black is clear, or `opaque`) with optional
bloom, so it never sits in a black box.

The engine runs every script before showing it (`zeron_visual::check`: setup,
the first render, every canvas and scene draw, then each tab, toggle, slider
end, and button once) and returns the first error with its line, so the agent
fixes it before the reader sees anything. A passing script is stored in uploads
(`{id}-visual.luau`) and a `visual` doc part is folded into the chat's live turn
through the run's engine event channel; with no live turn on this device the
call fails and nothing is stored. The doc carries only the path and title, so
clients read the script with `ReadAttachmentChunk` like any attachment; old
clients see an empty part.

The desktop (`crates/ui/src/visuals.rs`) renders the tree with the transcript's
own GPUI elements: markdown's table treatment, the settings tab, switch, and
button idioms, canvases as GPUI paths and shaped text in theme colors, and
scenes and shaders as images. Shaders run offscreen on the GPU through wgpu
(`crates/visual-gpu`, one shared device, pipelines cached by source) and are
read back like a scene's image. Nothing foreign is hosted, so a visual scrolls, clips, blurs under
the glass composer, and takes input like any other row, identically on Linux,
macOS, and Windows, and it follows theme, appearance, and text-size changes
without rerunning the script.

### Image replies

`show_image {path}` is listed under the same condition: it shows an image file
(a screenshot, a rendered PNG) inline in the calling chat as the same `image`
doc part Codex's generated images use, so every client already renders it
(the desktop's image row with its lightbox, iOS's image row). The MCP server
reads the file from the agent's working directory with the agent's own access
(at most 10 MB) and sends it base64 in `PublishImage {chatId, name, data}`. The
engine refuses anything but a PNG, JPEG, WebP, or GIF the desktop can preview
(at most 4096 pixels on a side, read from the header), stores it in uploads as
`{id}-image.{ext}`, and folds the part into the live turn through the run's
engine event channel, past the generated-image intake (whose root is Codex's
own folder). The doc carries the stored path and the file's name, never the
original path, and the image stays viewable after the source file changes or
is deleted. Codex rarely finds `show_image` (it defers MCP tools behind its
tool search) and answers "show me" with `![alt](/abs/path.png)`, the way its
own app displays local files; the transcript draws such an image in place,
from the chat's own folder only and never copied (see
[image-preview.md](image-preview.md#images-in-agent-replies)). Nothing tells
an agent about that: the tool description and server instructions name only
`show_image`, and no harness prompt changes.

## Selecting a host and project

`list_projects {device?}` filters by device id or exact name; without arguments
it lists all projects. `add_project {path}` registers a folder on the engine's
own device as a project (ADR 0057); `add_project {url}` takes a GitHub
repository URL (`https://github.com/owner/repo` or `owner/repo`) instead and
clones (or reuses an existing clone/project of the same repository), registers
and links it in one call. The row records which chat added it, a project that
is already there is answered with that project instead of a second row, and
invalid or non-GitHub URLs fail visibly without creating a project. It is the
one project change an agent may make — Cloud projects, other devices' folders,
and removing or relinking an existing project stay the person's. A bot's own
conversation that adds one is linked to it in the same call; the settings bot
may name another `bot` to link.
`list_harnesses {device?}` and
`list_models {harness, device?}` query the selected host with `targetDeviceId`;
without `device` they retain the local engine catalogs.

For creation, project alone determines the host. Device alone creates a session
without a project on that device. With both, the project is resolved **within**
the selected device, and a project id belonging to another device is rejected.
Neither argument means a projectless session on the local engine. Repeated names
or paths are errors with candidate ids and devices; use ids from discovery.

Before writing, creation checks the chosen engine's harness catalog, chooses
its connected default (Claude Code when connected, otherwise the first connected
non-mock harness, falling back to an available provider), and validates any
explicit model against that host's catalog.
An explicit harness must be offered, installed and enabled. Catalog failures,
including model lookup failures, are returned with the device id; there is no
fallback to the local catalog. A successful remote query checks reachability;
`lastSeenAt` alone does not establish that an engine is online.

Discover and launch a standalone session:

```text
list_devices {}
list_projects { device: "<device-id>" }
list_harnesses { device: "<device-id>" }
list_models { device: "<device-id>", harness: "codex" }
create_chat {
  kind: "chat",
  device: "<device-id>",
  project: "<project-id>",
  harness: "codex",
  model: "<model-id from that host's catalog>",
  title: "Implement feature",
  prompt: "Implement the feature...",
  wait: false
}
```

Without a project (the host uses its home directory unless `cwd` is given):

```json
{"kind":"chat", "device":"<device-id>", "harness":"codex", "prompt":"Reply with pong", "wait":true}
```

A mixed `create_chats` batch, with an origin chat or explicit top-level parent:

```json
{
  "requests": [
    {"kind":"chat", "device":"<device-id>", "project":"<project-id>", "title":"Feature", "prompt":"Implement the feature"},
    {"kind":"side", "parent":"<parent-chat-id>", "project":"<project-id>", "prompt":"Review the API"}
  ]
}
```

The first prompt and later sends use durable chat commands drained by the host.
Transcript reads target the chat's host; session status comes from the shared
registry. Sends remember the session and existing message ids on the MCP connection before
sending, so a subsequent `wait_for_turn` after `wait:false` waits for that send,
even before a session row appears. A separate MCP server has no send baseline
and reports the chat's current posture. Creation records the send time before dispatching its first
prompt. If completion arrives before the transcript, the wait allows the new
assistant response to arrive within the **same timeout**. A previous response
is never substituted for a missing response to a new send. An unfinished
transcript or missing response at the deadline returns `timedOut`.

## Delegating across providers

The `zeron` server is injected into every real harness (table above), and
`create_chat` takes any `harness`, so every provider agent can hand work to any
other: Claude Code → Codex and the reverse, or to Cursor, OpenCode, and so on.
`list_harnesses` marks each provider:

- `available` — installed and enabled on this device.
- `signedIn` — whether a login for it is present on the selected host
  (`ListAgentAccounts`), or `null` when that could not be determined.
- `connected` — available and not known to be signed out. This is what a
  delegating agent should choose from; `create_chat` without a `harness` also
  prefers a connected provider (claude-code first).

`signedIn` is advisory: credential detection does not see every source (an API
key in the environment, say), so only an explicit `false` counts against a
provider. `create_chat` still creates the chat but returns a `warning` when the
chosen provider looks signed out, rather than refusing.

## Switching a chat's provider

A chat is not tied to the provider it started on. Picking another provider in
the composer (or `Mutate setChatConfig` with a different `harness`) moves the
conversation between turns; it is refused while a turn is running.

- A harness-native resume id only means something to the harness that minted
  it, so the chat row stores which one that was
  (`Chat.harness_session_harness`). `resume_for` turns away an id owned by a
  different harness; rows from before the tag are attributed from the run
  journal on first use.
- On the first run after a switch the host writes a `switch` part (a system
  entry: `from`, `to` display names) into the transcript, sets the session doc's
  `providerSwitched` flag, and hands the new provider's fresh session the prior
  conversation once (`Inner::fork_history_prompt`, the side-chat bootstrap,
  generalised). That replay is capped (about 80k characters, newest messages
  win; long messages and tool output are clipped), so a long chat continues
  with its recent context and a note that earlier messages were omitted.
- Later turns on the new provider resume its own session natively; switching
  back starts a fresh session there and replays again.

## Delegating in the background

Where the host has it on (Settings → General, on for new installations), a subagent's `create_chat` and `send_message`
return a `taskId` at once (`mode: "wait"` blocks), the parent ends its turn into Waiting, and the engine wakes it with
the results. An agent then works with its own children; other chats need `peer: true`. See
[Delegating in the background](delegation.md). What follows describes it off.

## Parallel side chats

Use `create_chats` with a `requests` array to launch independent workers in
one tool call, including when the harness executes its tool calls sequentially:

```json
{
  "requests": [
    {"project": "/repo", "title": "Review tests", "prompt": "Review test coverage"},
    {"project": "/repo", "title": "Review API", "prompt": "Review API compatibility"}
  ]
}
```

Use `send_messages` with the same envelope for existing chats; each item uses
`send_message` arguments. Both accept 1–32 requests, run them concurrently,
and return `results` in input order with `index`, `isError`, and either `result`
or `error`. A failed request does not cancel or roll back successful requests.
Each request defaults to `wait: false`; explicit waits also run concurrently.
Only batch independent work, not ordered messages to the same chat.

When using individual tools, launch **all** chats/messages with `wait: false`
first, then collect replies with `wait_for_turn`. Waiting on each individual
launch before issuing the next serializes work at the caller, even though
both the MCP transport and engine support concurrent chat runs.

## Smoke recipe

```sh
BIN=target/debug/zeron
{ echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_chats","arguments":{"limit":5}}}'
  sleep 5; } | ZERON_IPC_PORT=27655 ZERON_DATA_DIR=/path/to/that/engine/data $BIN mcp
```

`create_chat` with `"prompt": "Reply with exactly the word pong", "wait": true`
against a live daemon returns the assistant's `pong` in a few seconds; archive
the chat afterwards with `archive_chat`. Unit tests (`cargo test -p zeron-mcp`)
drive the whole tool set against an in-memory stub `RpcService`.

An isolated stdio instance is available with
`cargo run -p zeron-engine --example mcp_standalone_smoke`. It provides a temporary
project, an origin coordinator and a scripted `codex` adapter (`smoke-1`) returning
`pong`. Discover its ids with the list tools, create `kind: "chat"` with a prompt
and `wait: true`, then check `read_chat`, `send_message` and a mixed batch. The
profile is removed on exit. This checks MCP dispatch and engine execution without
changing your running app's sessions or requiring provider credentials.

The `mcp_standalone_session_executes_on_the_selected_device` test in
`device_routing` additionally runs two engines with a shared registry and device
relay, verifies execution on the selected host (and absence of execution on the
caller), and retrieves responses through MCP.

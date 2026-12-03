# ADR 0023: A skill and an MCP server are defined once and attached per bot

- Status: Accepted (implemented: `Bot::skills`/`Bot::mcp_servers`,
  `crates/engine/src/bot_skills.rs`, `SetBotSkills`/`SetBotMcpServers`/
  `ListSharedSkills`, the `configure_bot_capabilities`/`list_shared_skills`
  tools, and `extra_mcp_servers(.., only)`).
- Date: 2026-12-04
- Issue: [#58](https://github.com/crcrworks/crosspond/issues/58)
- Builds on: ADRs [0012](0012-a-bot-works-in-its-home.md) (a bot runs in its
  home), [0015](0015-the-settings-bot-is-built-in.md) (Settings is the
  machine-operable settings surface),
  [0020](0020-thread-first-bot-coordination.md) (a bot's threads act as the bot).
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  the attachment and its ceiling stay on the bot; the subbot holds the narrower
  set a run is stamped with, so a read-only reviewer is least capability by
  construction (issue #239).

## Context

A bot owns its instructions, its memory, its skills, its MCP servers and its
backend (v2 design). The tree already had three of those five: `BOTS.md` and
`MEMORY.md` are files in the bot's home, a harness reads
`<home>/.agents/skills` because the bot's turns run there (ADR 0012), and the
binding is a row field. Capability was the exception in both directions:

- **Skills had no sharing story.** The only skills a bot had were the files in
  its own home, so giving three bots the same procedure meant three copies that
  drift, or making every skill visible to every bot — which is not neutral:
  a skill is behaviour, it changes how a bot judges its work, it enlarges the
  discovery surface a turn reads, and it may refer to tools that bot does not
  have.
- **MCP was global.** `SessionsEngine::extra_mcp_servers` stamped every plugin
  native server and every enabled managed server onto *every* agent run. The
  built-in `zeron` server is scoped by chat/bot identity and is platform
  infrastructure; third-party capability was not scoped at all, so a bot made
  for the pond site reached Linear's tools exactly as far as the bot made for
  issue triage.

The pull in both directions is the same: the *definition* belongs to the device
and should exist once; the *activation* belongs to the bot and should be a
decision. Copying is how definitions drift; global availability is how a bot
gets capability nobody chose for it.

## Decision

1. **Two fields on the bot row, both whole lists.** `zeron_proto::Bot` gains
   `skills: Vec<String>` (shared library ids) and `mcp_servers: Vec<String>`
   (server ids), `serde(default)` and skipped when empty, so a row written by an
   older peer reads as "nothing attached" — never as "everything". They are
   written whole (one list, last writer wins, like `projects`): attaching and
   detaching are the same write, two devices editing at once end on one of their
   lists rather than on a merge nobody asked for. **No secret ever enters the
   row**: a server's token stays where the server is registered, and a skill is
   text.

2. **Skills: a library on the device, a link in the home.**
   `crates/engine/src/bot_skills.rs` reads `{data}/skills/<id>/SKILL.md` — plain
   folders, like a bot's home, so a person or a bot adds one with ordinary file
   tools and the engine only reads it (`SharedSkill {id, name, description,
   path}`, id = one safe path segment, `MAX_SHARED_SKILL_ID = 64`). Activation is
   a **symlink** `<home>/.agents/skills/<id>` → the library folder, made and
   removed by `bot_skills::sync` before every bot turn (and immediately by
   `SetBotSkills`), so an attachment takes effect on the next turn with no
   restart and no second store. The harness needs no new discovery path: the
   folder it already scans now holds the attached shared skills beside the
   private ones.

3. **Private skills stay the person's.** A real folder in the home is never
   touched, and wins over a shared skill of the same name (reported as
   `shadowed`, because the person should know which one a turn reads). Only a
   symlink that resolves *inside* the library is removed by a later sync, so a
   folder someone put there by hand cannot be deleted by a background pass.

4. **MCP: the device's set is the catalogue, the bot's set is what runs.**
   `McpServers::extra_mcp_servers(endpoint, grant, only)` takes the bot's
   attachment set; `None` (an ordinary chat) keeps the whole enabled set it had
   before, and `Some(ids)` stamps only those. Plugin native servers are narrowed
   the same way, by the name they are stamped under, `plugin-<pluginId>`. Other
   managed rules are unchanged: reserved `zeron`, enabled-and-ready only,
   gateway-routed remotes, stdio locals direct.

5. **A bot's threads inherit, and archiving does not widen.**
   `SessionsEngine::extra_mcp_servers(chat_id, …)` asks `capability_bot(chat_id)`
   — the chat's own `botId`, which a bot's conversation and every thread it
   started both carry — so the set follows the bot into its threads. It reads the
   row **even when the bot is archived**: archiving steps a bot's identity aside,
   it does not hand its runs the device's whole capability.

6. **Least capability is the default, and the compatibility cost is accepted.**
   A new bot holds no shared skill and no MCP server. Existing profiles keep
   their rows, so a bot that had the global set yesterday has none today until
   it is attached: that is the deliberate break this issue asked for (the
   alternative — a silent "default = everything" — is the bug). Ordinary
   non-bot chats are untouched, which keeps the app's own behaviour intact. An
   attachment marked as a default for new bots is left as a later decision, not
   guessed here.

7. **The settings surface is machine-operable.** `ListSharedSkills {}` →
   `{root, skills}` is the read side of the library. `SetBotSkills {botId,
   skills}` and `SetBotMcpServers {botId, mcpServers}` write the two sets and
   return the row; both use `settings_writer()` — the app always, an agent only
   from Settings' own conversation — and are on the agent allow-list, so the
   settings bot configures them the way it configures a binding.
   `BotSettings` reports both halves inspectably: for skills, `attached`,
   `private`, `missing`, `shadowed`, `available` and `root`; for servers,
   `attached`, `missing`, `effective`, `available` and `native`. "Attached" and
   "what a run actually gets" are different sentences on purpose: a skill the
   library does not hold here, a skill a private folder shadows, and a server
   that is off or still signing in are all listed rather than smoothed away. The
   MCP tools are `configure_bot_capabilities` (Settings only) and
   `list_shared_skills` (anyone), and the `attach-capabilities` bundled skill
   carries the discipline: read first, each set is whole, choose least
   capability, say what the bot actually got, never handle a secret here.

8. **Refusals are by name.** An id this device's library does not hold, or a
   server it does not have, is refused when the write happens rather than kept
   as a promise the next run cannot keep. An unknown and an archived bot are
   refused too: which skills and servers a working bot holds is a decision about
   a working bot.

## Consequences

- Reuse is a link, not a copy: editing `{data}/skills/<id>/SKILL.md` changes what
  every attached bot reads on its next turn, and nothing has to be re-attached.
- A bot is a capability boundary that can be read: two bots on one device hold
  different servers and see different skills, which the regression test asserts
  through run assembly rather than through the row alone.
- The device's library has no UI yet (issue #37's settings surface): a person
  writes a folder. Deliberate — the engine does not own the library's content
  and should not grow a second place where a skill's text lives.
- Deleting a library folder leaves attached bots reporting `missing` rather than
  silently losing a skill; nothing is deleted from a bot's home on that account.
- Detaching a server affects the next run, not one already running: a turn keeps
  the tools it started with, as it keeps the model it started with.
- A thread that runs in a **linked project** reads skills from that checkout, not
  from the bot's home (ADR 0013), so a shared skill is visible there only if the
  project has it. That is the checkout's business, and unchanged by this ADR.

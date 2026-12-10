# ADR 0011: A bot's memory is files, and the search index is a derivative

- Status: Accepted (implemented: the `memory/` folder, the prompt guidance, the
  FTS5 index over it, `MemorySearch` and the `memory_search` tool)
- Date: 2026-11-29
- Issue: #28
- Amended by: [0046](0046-subbots-are-bot-entities-that-act-in-threads.md) —
  memory gains a third owner (the subbot) with the same file-and-index shape;
  the parent bot's own memory is untouched (issue #239).
- Amended by: [0083](0083-a-bots-prompt-is-paid-for-once-per-session.md) — the
  prompt no longer lists the topic files beside `MEMORY.md`; the index the bot
  writes is the one listing (issue #509).

## Context

A bot's knowledge could not live in `MEMORY.md` alone. The engine injects the
whole file into every turn's prompt (`BotStore::prompt`), so the file is a
per-turn token cost: it has to stay short. Both systems we compared converged on
the same shape — a small always-injected curated layer plus a large
search-on-demand layer:

- **Jaz** keeps `MEMORY.md` (short, curated, by topic heading) and puts longer
  material in linked files.
- **OpenBot** keeps "essential entries" in the prompt and the rest behind a
  search.

Above that, a bot's memory wants to be *readable and editable by a person* — a
markdown file in an editor, a diff in git, a grep — and the bot itself already
has file tools that read and write its home. Any second write path (a database
the bot writes through an RPC) would need dual-write consistency with the files,
and would put the bot's knowledge somewhere the person cannot see it.

## Decision

1. **`MEMORY.md` is the index, not the store.** It holds decisions and the reason
   for them, the person's preferences, *where things live*, and lessons and
   gotchas. It is rewritten by topic, superseded facts replaced, status lines
   deleted. Its body text never goes into the file.

2. **The bodies are files under `memory/` in the bot's home.** One topic per
   file (`memory/pond.md`, `memory/projects/gateway.md` — sub-folders are walked,
   by the index and by the prompt's listing, so a bot is told about exactly the
   files it can search), plain markdown, written **only** by the bot with its
   ordinary file tools. The
   engine gains no write machinery for memory: no `SetBotMemoryTopic`, no
   round-trip through a doc. `MEMORY.md` carries the catalogue of what each file
   holds, so a bot knows what it can search without reading any of it.

   One topic per file is also the concurrency story: sibling threads of one bot
   writing memory at the same time touch different files, so the worst case is
   one file's write, not the loss of the store.

3. **The engine builds a search index over the folder, and the index is a pure
   derivative.** `crates/engine/src/bot_memory.rs` keeps SQLite FTS5 rows (one per
   file, replaced whole when the file changes) in
   `{data_dir}/memory-index.sqlite3`, device-local because the homes are. The
   index holds nothing the files do not: `rebuild()` drops every row and walks
   the folders again, and deleting the database costs a rebuild, not data. That
   is what makes it safe to keep — there is no dual write to keep consistent.

   Currency comes from the filesystem: the shared `FsWatchHub` watches the bots
   root recursively (one registration for every home), a change is debounced
   (`DEBOUNCE` 300 ms, `DEBOUNCE_MAX` 2 s), and a sweep stats each file and
   rewrites only what moved. The worker takes the watch's dirty flag as it
   sweeps, so a folder with no events costs the 60 s tick and nothing in
   between. A 60 s tick sweeps anyway, which is also the whole
   mechanism on a host where no watcher could be installed. `MemorySearch` sweeps
   before it answers, so a file the bot wrote a moment ago is searchable at once.

4. **Bots reach it through one surface, ranked.** `memory_search(query, limit?)`
   (MCP tool) → `MemorySearch {botId?, query, limit?}` → `{hits, topics}`: FTS5
   `bm25` over the calling bot's files, and the same topic listing the prompt
   carries. Hits carry the topic path, the absolute file, and the matching
   passage. A query FTS5 cannot parse is retried as one quoted literal, so
   `results[0]` finds the file that mentions it. A query with no words is
   refused by the tool, by the RPC and by the index alike: it would rank
   nothing, and on a forwarded caller it would otherwise mean the whole folder.

   The engine scopes an agent caller to the bot whose **own conversation** is
   calling (`EngineRpc::bot_conversation`, the same reading `SpawnBotThread`
   uses): a caller cannot read another bot's memory by asking for it. The tool is
   offered only where the engine stamps `ZERON_BOT_ID` (a bot's conversation),
   matching `create_thread` / `message_bot`.

   Grep and read stay legitimate and remain the truth: an agent has its file
   tools either way, so this surface is a ranking, not a new reach. That is why
   `MemorySearch` is on the agent allow-list and forwardable to the device that
   runs the bot's turns — it grants nothing the agent did not already have.

5. **The prompt says all of it.** `BotStore::assemble` reads `MEMORY.md` under
   `## Your memory`; the `MEMORY.md` template states the division: this file is
   the index, `memory/` is the body, progress/task ids/commit hashes belong in
   threads and git. The `## Memory` section names the folder and how to search
   it, never a second listing of the topic files (ADR 0083, issue #509).

## Consequences

- Knowledge survives everything the home survives: a restart, an update, a
  re-created row, a tar of the bot, and (if a person wants) `git`.
- The index is a cache in the strict sense. Losing it costs one walk of a folder
  that holds prose; nothing has to be repaired.
- A bot that writes a 5 MB log into `memory/` is not indexed for it
  (`MAX_FILE_BYTES` 1 MiB per file) and does not slow every search.
- FTS only, on purpose: embeddings are a change of ranking over the *same*
  files, so that decision stays cheap and does not touch the write path.
- Machine-readable state (tasks, thread state, run journals) deliberately stays
  outside the home — memory is prose knowledge, and the two are not mixed.

Deliberately not in this change: dream-style consolidation of raw sources into
curated topics, semantic/vector search, a UI that browses `memory/` (the files
are already there to open), and any engine-side write of memory.

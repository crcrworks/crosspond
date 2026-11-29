-- A conversation's bot child threads, as the engine has them
-- (`ListBotThreads`: crates/engine/src/rpc/bot_threads.rs, ADR 0006), kept
-- here for the chat that shows them: its strip above the composer, and its
-- archive in the right sidebar.
--
--   bot_threads.of(chat)             a chat's threads, oldest first (a read)
--   bot_threads.follow(chat, stamp)  read them once now, and again whenever
--                                    `stamp` (a value the chat's own row and
--                                    its children move) changes: the engine
--                                    has no stream for threads, and a timer
--                                    would be the polling this UI doesn't do
--   bot_threads.active(chat)         the ones still open (queued, running,
--                                    or asking), oldest first: what the strip
--                                    shows, since a settled one's result is
--                                    in the chat
--   bot_threads.open_newest_first(c)  the same, newest first: the pane's
--                                    Running list (ADR 0015)
--   bot_threads.settled(chat)        the rest, newest first: the archive's
--
-- A thread is `{ id, bot, chat, parent, turn, title, brief, device, status,
-- harness?, model?, created, updated, settled, result? }` (`chat`: the child
-- chat a click opens; `status`: "queued", "running", "awaitingInput", then
-- "completed", "failed" or "cancelled").

local sessions = require("@account/sessions")

local M = {}

export type Thread = {
	id: string,
	bot: string,
	chat: string,
	parent: string,
	turn: string,
	title: string,
	brief: string,
	device: string,
	status: string,
	harness: string?,
	model: string?,
	created: number,
	updated: number,
	settled: number,
	result: string?,
}

local threads = ui.state("bot_threads", {} :: { [string]: { Thread } })
-- The stamp each chat's threads were last read (or asked for) at: a plain
-- table, since nothing drawn reads it (the rows published do).
local asked: { [string]: string } = {}

local function quietly(): (any) -> ()
	return function() end
end

-- Whether a thread is still someone's to watch: its turn has not settled it.
function M.is_open(t: Thread): boolean
	return t.status ~= "completed" and t.status ~= "failed" and t.status ~= "cancelled"
end

function M.of(chat: string?): { Thread }
	if chat == nil then
		return {}
	end
	return threads:get()[chat] or {}
end

function M.active(chat: string?): { Thread }
	local out = {}
	for _, t in M.of(chat) do
		if M.is_open(t) then
			table.insert(out, t)
		end
	end
	return out
end

-- The open ones, newest first: the pane's Running list (ADR 0015). The
-- store keeps creation-ascending, as a read returns them, so this reverses
-- it, as `all` and `settled` do.
function M.open_newest_first(chat: string?): { Thread }
	local out = {}
	for _, t in M.of(chat) do
		if M.is_open(t) then
			table.insert(out, 1, t)
		end
	end
	return out
end

-- Every thread, newest first: the archive's list, settled or not.
function M.all(chat: string?): { Thread }
	local out = {}
	for _, t in M.of(chat) do
		table.insert(out, 1, t)
	end
	return out
end

-- The settled ones, newest first: what came back most recently at the top.
function M.settled(chat: string?): { Thread }
	local out = {}
	for _, t in M.of(chat) do
		if not M.is_open(t) then
			table.insert(out, 1, t)
		end
	end
	return out
end

-- The threads of `chat`, written as the engine would list them: for a
-- fixture (or a gallery page) that has no engine behind it. A seeded chat
-- reads nothing more: what it was given stands.
function M.seed(chat: string, list: { Thread })
	local stamped: { Thread } = {}
	for _, t in ipairs(list) do
		table.insert(stamped, t)
	end
	-- (Oldest first, as a read keeps them: `of` and the archive read it so.)
	table.sort(stamped, function(a: Thread, b: Thread): boolean
		return a.created < b.created
	end)
	threads:set_key(chat, stamped)
	asked[chat] = M.stamp(chat)
end

-- Read `chat`'s threads (once per `stamp`), and keep what comes back.
function M.follow(chat: string?, stamp: string)
	if chat == nil or chat == "" then
		return
	end
	if asked[chat] == stamp then
		return
	end
	asked[chat] = stamp
	-- (A host without the action — a fixture's, a test's — reads nothing:
	-- the strip and the archive stay empty rather than the page failing.)
	local ok, promise = pcall(ui.call, "sessions.bot_threads", { chat = chat })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local list: { Thread } = {}
		if type(answer) == "table" and type(answer.threads) == "table" then
			for _, t in answer.threads do
				table.insert(list, t)
			end
		end
		table.sort(list, function(a: Thread, b: Thread): boolean
			return a.created < b.created
		end)
		-- (One key: only what moved is copied.)
		threads:set_key(chat, list)
	end, function()
		-- (A read that failed reads again when the chat moves next: what
		-- the row already showed is not lost.)
		if asked[chat] == stamp then
			asked[chat] = ""
		end
	end)
end

-- The stamp a chat's threads are read at: its own row as the sidebar shows
-- it (a turn moving, a result landing) and each of its children's, so a
-- child starting to work or finishing reads them again. Cheap: those rows
-- are here already.
function M.stamp(chat: string?): string
	if chat == nil then
		return ""
	end
	local now = sessions.now:get()
	local parts: { string } = {}
	for _, c in now.chats or {} do
		if c.id == chat then
			table.insert(parts, `{c.updated}:{c.status or ""}`)
		end
	end
	for _, k in (now.children or {})[chat] or {} do
		table.insert(parts, `{k.id}:{k.updated}:{k.status or ""}`)
	end
	return table.concat(parts, "|")
end

return M

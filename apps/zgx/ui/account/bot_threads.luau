-- A conversation's bot child threads, as the engine has them
-- (`ListBotThreads`: crates/engine/src/rpc/bot_threads.rs, ADR 0006), kept
-- here for what shows them: the composer's native subagents tray (a thread's
-- child chat is a running row while its thread is open, screens/chat/lanes)
-- and the right sidebar's archive (ADR 0016).
--
--   bot_threads.of(chat)             a chat's threads, oldest first (a read)
--   bot_threads.follow(chat, stamp)  read them once now and again whenever
--                                    `stamp` (a value the chat's own row and
--                                    its children move) changes: the engine has
--                                    no stream for threads, and a timer would
--                                    be the polling this UI doesn't do
--   bot_threads.all(chat)            every thread, newest first: the
--                                    archive's list, settled or not
--   bot_threads.is_open(t)           a thread whose turn has not settled it
--                                    (queued, running, or asking): its child
--                                    chat is one of the tray's open rows
--   bot_threads.open_newest_first(c)  the open ones (is_open), newest first:
--                                    the pane's Running list (ADR 0016), in
--                                    the archive's order
--
-- A thread is `{ id, bot, subbot?, chat, parent, turn, title, brief, device,
-- status, harness?, model?, chip_chat?, chip_turn?, created, updated, settled,
-- result? }` (`chat`: the child chat a click opens; `status`: "queued",
-- "running", "awaitingInput", then "completed", "failed" or "cancelled"), or
-- `bot_threads.seed` for a fixture.

local sessions = require("@account/sessions")

local M = {}

export type Thread = {
	id: string,
	bot: string,
	-- The named subbot this thread runs as (ADR 0046, issue #385/#717): nil for
	-- a thread that runs as the bot itself (issue #639).
	subbot: string?,
	chat: string,
	parent: string,
	turn: string,
	-- Where its chip stands, when that is not `parent`/`turn` (issue #352): a
	-- run's reviewer is parented to the chat that did the work, so its chip
	-- belongs to the conversation turn that started the task.
	chip_chat: string?,
	chip_turn: string?,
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
-- Which read each chat last started, so a slow answer for an older stamp
-- cannot overwrite a newer one (a remote read can land after a retry).
local reads: { [string]: number } = {}
-- Failed reads since the last good one, and waits before a retry: a remote
-- host may still be waking or its link still coming up when a chat first
-- opens. Bounded so an offline host is not polled forever; a later session
-- move still reads again.
local failures: { [string]: number } = {}
local retrying: { [string]: boolean } = {}
local RETRY_MS = { 500, 1000, 2000, 4000 }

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

-- The open ones, newest first: the pane's Running list (ADR 0016). The
-- store keeps creation-ascending, as a read returns them, so this reverses
-- it, as `all` does.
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
	reads[chat] = (reads[chat] or 0) + 1
	failures[chat] = 0
end

-- A failed read reads again soon, a few times with backoff: what the row
-- already showed is not lost meanwhile.
local function retry_later(chat: string)
	if retrying[chat] then
		return
	end
	local n = failures[chat] or 0
	if n >= #RETRY_MS then
		-- (The budget is spent: stop here, but hand the next read a fresh
		-- one. Without the reset a later session move would read exactly
		-- once and never retry again, however long the host stays away.)
		failures[chat] = 0
		return
	end
	failures[chat] = n + 1
	retrying[chat] = true
	ui.after(RETRY_MS[n + 1], function()
		retrying[chat] = false
		local now = M.stamp(chat)
		if asked[chat] ~= now then
			M.follow(chat, now)
		end
	end)
end

-- Read `chat`'s threads once per `stamp`, and keep what comes back.
function M.follow(chat: string?, stamp: string)
	if chat == nil or chat == "" then
		return
	end
	if asked[chat] ~= stamp then
		asked[chat] = stamp
		-- (A host without the action — a fixture's, a test's — reads nothing:
		-- the tray and the archive stay empty rather than the page failing.)
		local ok, promise = pcall(ui.call, "sessions.bot_threads", { chat = chat })
		if ok then
			local read = (reads[chat] or 0) + 1
			reads[chat] = read
			promise:after(function(answer: any)
				if reads[chat] ~= read then
					return
				end
				-- (The chat's row — the one that names its device — has not
				-- arrived yet: ask again once it does, rather than keeping the
				-- local empty answer for this stamp.)
				if type(answer) == "table" and answer.pending == true then
					if asked[chat] == stamp then
						asked[chat] = ""
					end
					retry_later(chat)
					return
				end
				failures[chat] = 0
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
				if reads[chat] ~= read then
					return
				end
				if asked[chat] == stamp then
					asked[chat] = ""
				end
				retry_later(chat)
			end)
		end
	end
end

-- The stamp a chat's threads are read at: its own row as the sidebar shows
-- it (a turn moving, a result landing) and every chat below it, at every
-- level, so a child starting to work or finishing reads them again. A
-- workflow's review thread is a grandchild of the conversation (a thread under
-- the implement thread, issue #340), so one level would miss it. Cheap: those
-- rows are here already.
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
	for _, k in sessions.descendants(chat) do
		table.insert(parts, `{k.id}:{k.updated}:{k.status or ""}`)
	end
	return table.concat(parts, "|")
end

return M

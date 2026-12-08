-- A conversation's bot child threads, as the engine has them
-- (`ListBotThreads`: crates/engine/src/rpc/bot_threads.rs, ADR 0006), kept
-- here for what shows them: the composer's native subagents tray (a thread's
-- child chat is a running row while its thread is open, screens/chat/lanes)
-- and the right sidebar's archive (ADR 0016).
--
--   bot_threads.of(chat)             a chat's threads, oldest first (a read)
--   bot_threads.follow(chat, stamp)  read them once now — the collaborations
--                                    the chat hosts with them (issue #253) —
--                                    and again whenever `stamp` (a value the
--                                    chat's own row and its children move)
--                                    changes: the engine has no stream for
--                                    threads, and a timer would be the polling
--                                    this UI doesn't do
--   bot_threads.all(chat)            every thread, newest first: the
--                                    archive's list, settled or not
--   bot_threads.is_open(t)           a thread whose turn has not settled it
--                                    (queued, running, or asking): its child
--                                    chat is one of the tray's open rows
--   bot_threads.open_newest_first(c)  the open ones (is_open), newest first:
--                                    the pane's Running list (ADR 0016), in
--                                    the archive's order
--
-- A thread is `{ id, bot, chat, parent, turn, title, brief, device, status,
-- harness?, model?, chip_chat?, chip_turn?, created, updated, settled, result?,
-- kind?, members? }`
-- (`chat`: the child chat a click opens; `status`: "queued", "running",
-- "awaitingInput", then "completed", "failed" or "cancelled"; a
-- collaboration is the same row with `kind` "collaboration", `members` its
-- bot count and "open" while its chat is), or `bot_threads.seed` /
-- `seed_collaborations` for a fixture.

local sessions = require("@account/sessions")

local M = {}

export type Thread = {
	id: string,
	bot: string,
	chat: string,
	parent: string,
	turn: string,
	-- The newest message of the parent's conversation when the thread was
	-- started, when that is not `parent`/`turn` (issue #418): a message that
	-- joined a live run is a newer user entry the run does not answer, so the
	-- chip stands on the reply answering either id.
	spawn_turn: string?,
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
	-- What it is: nothing for a thread the bot started, "collaboration" for a
	-- shared thread its conversation hosts (issue #253).
	kind: string?,
	-- How many bots are in a collaboration (nothing for a thread).
	members: number?,
}

local threads = ui.state("bot_threads", {} :: { [string]: { Thread } })
-- The collaboration threads a conversation hosts, as the same rows: they live
-- in a ledger of their own (`ListCollaborations`, issue #159) and a closed
-- one's chat is archived, so the thread read never lists them (issue #253).
local collaborations = ui.state("bot_collaborations", {} :: { [string]: { Thread } })
-- The stamp each chat's threads were last read (or asked for) at: a plain
-- table, since nothing drawn reads it (the rows published do).
local asked: { [string]: string } = {}
local asked_collaborations: { [string]: string } = {}

local function quietly(): (any) -> ()
	return function() end
end

-- Whether a thread is still someone's to watch: its turn has not settled it.
function M.is_open(t: Thread): boolean
	return t.status ~= "completed" and t.status ~= "failed" and t.status ~= "cancelled"
end

-- A collaboration the host conversation opened, as a thread row: the child
-- chat a click opens, its brief and title, and how many bots are in it. Its
-- state is the chat's own while it is open (a bot working, awaiting input),
-- the breaker's when it paused, and done once it closed — the row stays, and
-- the engine archived the chat, so it reads as the history it is.
local function collaboration_row(c: any, host: string): Thread
	local live: any = nil
	for _, k in sessions.children(host) do
		if k.id == c.chat then
			live = k
		end
	end
	local status = "open"
	if c.open ~= true then
		status = "completed"
	elseif type(c.failure) == "table" and c.failure.kind == "stopped" then
		-- The person stopped the turn (issue #269): the thread is still theirs
		-- to pick back up, and it stops reading as running.
		status = "cancelled"
	elseif type(c.failure) == "table" and c.failure.kind == "failed" then
		-- The engine settled a turn nothing was running: failed, with why in
		-- the thread's own transcript.
		status = "failed"
	elseif c.paused then
		status = "awaitingInput"
	elseif live and live.status == "working" then
		status = "running"
	elseif live and live.status == "input" then
		status = "awaitingInput"
	end
	return {
		id = c.id or "",
		bot = c.host or "",
		chat = c.chat or "",
		parent = c.hostChat or host,
		turn = "",
		title = c.title or "",
		brief = c.brief or "",
		device = "",
		status = status,
		kind = "collaboration",
		members = if type(c.members) == "table" then #c.members else 0,
		created = c.created or 0,
		updated = if live and (live.updated or 0) > 0 then live.updated else c.created or 0,
		settled = c.closed or 0,
	}
end

function M.of(chat: string?): { Thread }
	if chat == nil then
		return {}
	end
	local mine = threads:get()[chat] or {}
	local shared = collaborations:get()[chat] or {}
	if #shared == 0 then
		return mine
	end
	-- (Both keep creation-ascending, as a read returns them: one merge keeps
	-- the order the pane's lists and the archive read.)
	local out: { Thread } = {}
	local i, j = 1, 1
	while i <= #mine or j <= #shared do
		if j > #shared or (i <= #mine and (mine[i].created or 0) <= (shared[j].created or 0)) then
			table.insert(out, mine[i])
			i += 1
		else
			table.insert(out, shared[j])
			j += 1
		end
	end
	return out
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
end

-- The collaboration threads of `chat`, seeded as the engine's
-- `ListCollaborations` would list them: for a fixture (or a gallery page)
-- with no engine behind it. A seeded chat reads nothing more.
function M.seed_collaborations(chat: string, list: { any })
	local stamped: { Thread } = {}
	for _, c in ipairs(list) do
		table.insert(stamped, collaboration_row(c, chat))
	end
	table.sort(stamped, function(a: Thread, b: Thread): boolean
		return a.created < b.created
	end)
	collaborations:set_key(chat, stamped)
	asked_collaborations[chat] = M.stamp(chat)
end

-- Read `chat`'s threads — and the collaborations it hosts — once per
-- `stamp`, and keep what comes back.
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
	end
	if asked_collaborations[chat] ~= stamp then
		asked_collaborations[chat] = stamp
		local ok, promise = pcall(ui.call, "sessions.collaborations", { chat = chat })
		if ok then
			promise:after(function(answer: any)
				local list: { Thread } = {}
				if type(answer) == "table" and type(answer.collaborations) == "table" then
					for _, c in answer.collaborations do
						table.insert(list, collaboration_row(c, chat))
					end
				end
				table.sort(list, function(a: Thread, b: Thread): boolean
					return a.created < b.created
				end)
				collaborations:set_key(chat, list)
			end, function()
				if asked_collaborations[chat] == stamp then
					asked_collaborations[chat] = ""
				end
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

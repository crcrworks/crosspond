-- A bot's automations, as the engine has them (`ListAutomations`:
-- crates/engine/src/rpc/automations.rs, ADR 0017), kept here for the right
-- sidebar's section and for the conversation card that says one was made.
--
--   automations.of(bot)               a bot's rows, oldest first (a read)
--   automations.follow(bot, stamp)    read them once now, and again whenever
--                                     `stamp` changes (a bot's own chats, as
--                                     `stamp_bot` reads them — never the legacy
--                                     conversation): the engine has no stream
--                                     for automations, and a timer would be
--                                     the polling this UI doesn't do
--   automations.pause(row, paused)    the person's pause (a row keeps its
--                                     history and fires nothing)
--   automations.delete(row)           the row goes
--   automations.refresh(bot)          ask again at once (a pause or a delete
--                                     asks by itself; the read is not polled)
--   automations.problem(row)          what the last action on it came back
--                                     with, while it says something
--
-- A row is `{ id, bot, name, trigger, status, paused, keepRunning, next,
-- lastStatus, lastAt, lastResult, threadChat }` (`trigger`: what fires when,
-- in words; `status`: "active", "paused", "held" while the person is away, or
-- "blocked" by a restart's settle). A row that the section opens carries the
-- rest of its definition too: `prompt` (the goal it is asked to do), `kind`
-- ("recurring", "once" or "event"), `thread` ("child" or "main") and
-- `whenMissed` ("skip" or "catchUp").
--
-- One automation is one row (issue #268): a list that arrives with the same id
-- twice is kept once, and a pause or a delete moves the row it was pressed on
-- before the engine's answer is read back.

local M = {}

export type Row = {
	id: string,
	bot: string,
	name: string,
	-- The goal the run is handed, read-only here.
	prompt: string?,
	-- The trigger's shape: "recurring", "once", "event".
	kind: string?,
	trigger: string,
	status: string,
	paused: boolean,
	-- Where a run works: "child" (a thread of its own) or "main" (the bot's
	-- conversation).
	thread: string?,
	-- What a slot it was not awake for does: "skip" or "catchUp".
	whenMissed: string?,
	keepRunning: boolean,
	next: number,
	lastStatus: string?,
	lastAt: number,
	lastResult: string?,
	threadChat: string?,
}

local rows = ui.state("automations", {} :: { [string]: { Row } })
-- The stamp each bot's rows were last read (or asked for) at: a plain table,
-- since nothing drawn reads it (the rows published do).
local asked: { [string]: string } = {}
-- How many times a bot's rows have been asked for again by something the person
-- did here (a pause, a resume, a delete). Reactive: the pane reading the rows
-- watches it, so an action the engine accepted is read again at once instead of
-- waiting for the conversation to move (issue #268).
local bumped = ui.state("automation_refresh", {} :: { [string]: number })
-- What an action came back with, by automation id: a failure the person can
-- read in place, instead of a button that says nothing (issue #268).
local problems = ui.state("automation_problems", {} :: { [string]: string })

-- Ask for `bot`'s rows again (the next read of the pane shows what the engine
-- says now).
function M.refresh(bot: string?)
	if bot == nil or bot == "" then
		return
	end
	bumped:set_key(bot, (bumped:get()[bot] or 0) + 1)
end

-- What the last action on `row` came back with, while it says something.
function M.problem(row: { id: string }): string?
	local text = problems:get()[row.id]
	return if text ~= nil and text ~= "" then text else nil
end

-- Say (or clear) why an action on an automation failed. A fixture seeds it too,
-- so a page with no engine behind it can say what a refusal reads like.
function M.note_problem(id: string, text: string?)
	problems:set_key(id, text or "")
end

function M.of(bot: string?): { Row }
	if bot == nil then
		return {}
	end
	return rows:get()[bot] or {}
end

-- The ones that will fire on their own: what a section's count says.
function M.active(bot: string?): { Row }
	local out = {}
	for _, row in M.of(bot) do
		if row.status == "active" then
			table.insert(out, row)
		end
	end
	return out
end

-- Whether a row's state is one the person can act on from the list.
function M.can_resume(row: Row): boolean
	return row.paused
end

-- Read `bot`'s automations (once per `stamp`, or again when an action asked),
-- and keep what comes back.
function M.follow(bot: string?, stamp: string)
	if bot == nil or bot == "" then
		return
	end
	-- (Read here, in the pane's own computed: a pause or a delete writing it is
	-- what makes the read happen again at once.)
	local key = `{stamp}:{bumped:get()[bot] or 0}`
	if asked[bot] == key then
		return
	end
	asked[bot] = key
	-- (A host without the action — a fixture's, a test's — reads nothing: the
	-- section stays empty rather than the page failing.)
	local ok, promise = pcall(ui.call, "sessions.automations", { bot = bot })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local list: { Row } = {}
		-- One automation, one row, everywhere it is listed (issue #268): a row
		-- that comes back twice is listed once.
		local seen: { [string]: boolean } = {}
		if type(answer) == "table" and type(answer.automations) == "table" then
			for _, row in answer.automations do
				if type(row) == "table" and type(row.id) == "string" and not seen[row.id] then
					seen[row.id] = true
					table.insert(list, row)
				end
			end
		end
		table.sort(list, function(a: Row, b: Row): boolean
			return a.name < b.name
		end)
		rows:set_key(bot, list)
	end, function()
		-- (A read that failed is tried again the next time the pane reads — the
		-- rows it already had are kept, and the attempt is not remembered as one
		-- that answered: a host that was not ready once must not leave the
		-- section empty for good (issue #268).)
		if asked[bot] == key then
			-- (`""` is no key — every key carries its stamp and a `:` — so the
			-- next read asks again.)
			asked[bot] = ""
		end
	end)
end

-- The stamp a bot's automations are read at when no single chat is the anchor
-- (issue #425's Phase 3): the bot's own chats as the sidebar shows them, at the
-- one that moved last — its background chat when a run just wrote there, a chat
-- the person talked in otherwise. A bot with no chat yet stamps nothing and the
-- rows are read once; an action in the pane asks again through `refresh`
-- regardless, and a chat of the bot appearing or moving is what makes a bot
-- with no legacy conversation re-read at all.
function M.stamp_bot(bot: string?): string
	if bot == nil or bot == "" then
		return ""
	end
	local settings = require("@account/sessions")
	local now = settings.now:get()
	local best: any = nil
	local at = -1
	for _, list in { now.chats or {}, now.archived or {} } do
		for _, c in list do
			if (c :: any).bot == bot then
				local u = c.updated or 0
				if u > at then
					best, at = c, u
				end
			end
		end
	end
	if best == nil then
		return ""
	end
	return `{best.updated}:{best.status or ""}`
end

-- The person's pause (or resume), then read again so the row shows it. The
-- row moves at once (the button is not silent), and what the engine refused is
-- said under it rather than swallowed.
function M.pause(row: Row, paused: boolean)
	M.note_problem(row.id, nil)
	local ok, promise = pcall(ui.call, "automations.pause", { id = row.id, paused = paused })
	if not ok then
		M.note_problem(row.id, "pause")
		return
	end
	promise:after(function()
		M.patch(row.bot, row.id, function(r: Row)
			r.paused = paused
			r.status = if paused then "paused" else "active"
		end)
		M.refresh(row.bot)
	end, function(message: any)
		M.note_problem(row.id, tostring(message))
	end)
end

-- One row of a bot's list, as a local edit leaves it (the next read is the
-- engine's own word, so this only has to hold until it arrives).
function M.patch(bot: string?, id: string, edit: (Row) -> ())
	if bot == nil then
		return
	end
	local list: { Row } = {}
	for _, r in rows:get()[bot] or {} do
		if r.id == id then
			r = table.clone(r)
			edit(r)
		end
		table.insert(list, r)
	end
	rows:set_key(bot, list)
end

function M.delete(row: Row)
	M.note_problem(row.id, nil)
	local ok, promise = pcall(ui.call, "automations.delete", { id = row.id })
	if not ok then
		M.note_problem(row.id, "delete")
		return
	end
	promise:after(function()
		local left: { Row } = {}
		for _, r in rows:get()[row.bot] or {} do
			if r.id ~= row.id then
				table.insert(left, r)
			end
		end
		rows:set_key(row.bot, left)
		M.refresh(row.bot)
	end, function(message: any)
		M.note_problem(row.id, tostring(message))
	end)
end

-- The rows of `bot`, written as the engine would list them: for a fixture (or
-- a gallery page) that has no engine behind it.
function M.seed(bot: string, list: { Row })
	local stamped: { Row } = {}
	local seen: { [string]: boolean } = {}
	for _, row in ipairs(list) do
		if not seen[row.id] then
			seen[row.id] = true
			table.insert(stamped, row)
		end
	end
	table.sort(stamped, function(a: Row, b: Row): boolean
		return a.name < b.name
	end)
	rows:set_key(bot, stamped)
	asked[bot] = "seed"
end

return M

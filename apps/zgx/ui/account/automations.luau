-- A bot's automations, as the engine has them (`ListAutomations`:
-- crates/engine/src/rpc/automations.rs, ADR 0016), kept here for the right
-- sidebar's section and for the conversation card that says one was made.
--
--   automations.of(bot)               a bot's rows, oldest first (a read)
--   automations.follow(bot, stamp)    read them once now, and again whenever
--                                     `stamp` (the conversation's own row)
--                                     changes: the engine has no stream for
--                                     automations, and a timer would be the
--                                     polling this UI doesn't do
--   automations.pause(row, paused)    the person's pause (a row keeps its
--                                     history and fires nothing)
--   automations.delete(row)           the row goes
--
-- A row is `{ id, bot, name, trigger, status, paused, keepRunning, next,
-- lastStatus, lastAt, lastResult, threadChat }` (`trigger`: what fires when,
-- in words; `status`: "active", "paused", "held" while the person is away, or
-- "blocked" by a restart's settle).

local M = {}

export type Row = {
	id: string,
	bot: string,
	name: string,
	trigger: string,
	status: string,
	paused: boolean,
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

local function quietly(): (any) -> ()
	return function() end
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

-- The bot whose own conversation `chat` is, if it is one.
function M.bot_of(chat: string?): string?
	if chat == nil then
		return nil
	end
	local settings = require("@account/sessions")
	for _, b in settings.bots:get() do
		if b.conversation == chat then
			return b.id
		end
	end
	return nil
end

-- Read the automations of the bot whose conversation `chat` is — the call a
-- conversation page makes as it opens. The section in the right sidebar only
-- offers its tab once there is something to list, so this read has to happen
-- before the tab can be asked for: the tab's own body cannot be the only one
-- that fetches.
function M.follow_chat(chat: string?)
	local bot = M.bot_of(chat)
	if bot then
		M.follow(bot, M.stamp(chat))
	end
end

-- Read `bot`'s automations (once per `stamp`), and keep what comes back.
function M.follow(bot: string?, stamp: string)
	if bot == nil or bot == "" then
		return
	end
	if asked[bot] == stamp then
		return
	end
	asked[bot] = stamp
	-- (A host without the action — a fixture's, a test's — reads nothing: the
	-- section stays empty rather than the page failing.)
	local ok, promise = pcall(ui.call, "sessions.automations", { bot = bot })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local list: { Row } = {}
		if type(answer) == "table" and type(answer.automations) == "table" then
			for _, row in answer.automations do
				table.insert(list, row)
			end
		end
		table.sort(list, function(a: Row, b: Row): boolean
			return a.name < b.name
		end)
		rows:set_key(bot, list)
	end, function()
		-- (A read that failed reads again when the conversation moves next:
		-- what the row already showed is not lost.)
		if asked[bot] == stamp then
			asked[bot] = ""
		end
	end)
end

-- The stamp a bot's automations are read at: its conversation's own row as the
-- sidebar shows it. Cheap: that row is here already.
function M.stamp(chat: string?): string
	local settings = require("@account/sessions")
	local now = settings.now:get()
	for _, c in now.chats or {} do
		if c.id == chat then
			return `{c.updated}:{c.status or ""}`
		end
	end
	return ""
end

-- The person's pause (or resume), then read again so the row shows it.
function M.pause(row: Row, paused: boolean)
	local ok, promise = pcall(ui.call, "automations.pause", { id = row.id, paused = paused })
	if not ok then
		return
	end
	promise:after(function()
		asked[row.bot] = ""
	end, quietly())
end

function M.delete(row: Row)
	local ok, promise = pcall(ui.call, "automations.delete", { id = row.id })
	if not ok then
		return
	end
	promise:after(function()
		asked[row.bot] = ""
	end, quietly())
end

-- The rows of `bot`, written as the engine would list them: for a fixture (or
-- a gallery page) that has no engine behind it.
function M.seed(bot: string, list: { Row })
	local stamped: { Row } = {}
	for _, row in ipairs(list) do
		table.insert(stamped, row)
	end
	table.sort(stamped, function(a: Row, b: Row): boolean
		return a.name < b.name
	end)
	rows:set_key(bot, stamped)
	asked[bot] = "seed"
end

return M

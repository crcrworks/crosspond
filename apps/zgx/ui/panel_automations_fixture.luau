-- The right sidebar's automations section (screens/panel/automations), for
-- tests/automations.test.luau: the rows seeded as the engine's
-- `ListAutomations` would list them, and a pause/delete noted in `calls` (the
-- engine call the store would make).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local Automations = require("@account/automations")
local PanelAutomations = require("@app/screens/panel/automations")
local sessions = require("@account/sessions")

local calls = ui.state("calls", {} :: { string })
local function call(what: string)
	local list = table.clone(calls:peek())
	table.insert(list, what)
	calls:set(list)
end

sessions.now:set(({
	state = "ready",
	here = "mac",
	devices = { { id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true } },
	projects = {},
	chats = { { id = "s2", title = "The bot's conversation", device = "mac", updated = 10, created = 1 } },
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
	bots = { { id = "ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "s2" } },
}) :: any)

local now = os.time()
local seeded = {
	{
		id = "au1",
		bot = "ada",
		name = "Morning report",
		prompt = "Summarise what the project's threads did overnight, and say what needs me today.",
		kind = "recurring",
		trigger = "every day at 07:00 (Asia/Tokyo)",
		status = "active",
		paused = false,
		thread = "child",
		whenMissed = "skip",
		keepRunning = false,
		next = now + 3600,
		lastStatus = "completed",
		lastAt = now - 3600,
		lastResult = "ran",
	},
	{
		id = "au2",
		bot = "ada",
		name = "Dentist reminder",
		prompt = "Remind me to leave for the dentist.",
		kind = "once",
		trigger = "once on 2026-12-01 08:00 (Asia/Tokyo)",
		status = "paused",
		paused = true,
		thread = "main",
		whenMissed = "catchUp",
		keepRunning = false,
		next = now + 7200,
		lastStatus = nil,
		lastAt = 0,
	},
	{
		id = "au3",
		bot = "ada",
		name = "CI watch",
		prompt = "Read the failing build and say what broke.",
		kind = "event",
		trigger = "when ci: subject contains fail",
		status = "held",
		paused = false,
		thread = "child",
		whenMissed = "skip",
		keepRunning = false,
		next = 0,
		lastStatus = "failed",
		lastAt = now - 600,
		lastResult = "failed",
	},
	{
		-- An active automation whose last run failed: the row says so, rather
		-- than a triangle and no words (issue #268).
		id = "au4",
		bot = "ada",
		name = "Nightly digest",
		prompt = "Collect the day's decisions.",
		kind = "recurring",
		trigger = "every day at 22:00 (Asia/Tokyo)",
		status = "active",
		paused = false,
		thread = "child",
		whenMissed = "skip",
		keepRunning = false,
		next = now + 18000,
		lastStatus = "failed",
		lastAt = now - 1800,
		lastResult = "failed",
	},
	{
		-- Under a minute away, and another already overdue: both read "due now",
		-- never "in now".
		id = "au5",
		bot = "ada",
		name = "Imminent check",
		prompt = "Check the queue.",
		kind = "once",
		trigger = "once on 2026-12-01 08:00 (Asia/Tokyo)",
		status = "active",
		paused = false,
		thread = "child",
		whenMissed = "skip",
		keepRunning = false,
		next = now + 20,
		lastStatus = nil,
		lastAt = 0,
	},
	{
		id = "au6",
		bot = "ada",
		name = "Overdue check",
		prompt = "Check the queue again.",
		kind = "once",
		trigger = "once on 2026-12-01 08:00 (Asia/Tokyo)",
		status = "active",
		paused = false,
		thread = "child",
		whenMissed = "skip",
		keepRunning = false,
		next = now - 120,
		lastStatus = nil,
		lastAt = 0,
	},
}
-- One automation is one row (issue #268): a list that repeats one is kept once.
table.insert(seeded, seeded[1])
Automations.seed("ada", seeded)
-- A refused action says why, under the row it was pressed on.
Automations.note_problem("au4", "the automation ledger is not wired here")

-- The store the panel reads: a click asks the engine, which the fixture
-- records (no engine behind this page).
local pause, remove = Automations.pause, Automations.delete
Automations.pause = function(row: any, paused: boolean)
	call(`pause:{row.id}:{if paused then "on" else "off"}`)
end
Automations.delete = function(row: any)
	call(`delete:{row.id}`)
end
_ = pause
_ = remove

-- The engine's answer coming back (a pause, then the row gone from its list).
ui.command {
	id = "engine_pauses_au1",
	title = "The engine's list shows au1 paused",
	run = function()
		Automations.patch("ada", "au1", function(r: any)
			r.paused = true
			r.status = "paused"
		end)
	end,
}
ui.command {
	id = "engine_deletes_au1",
	title = "The engine's list no longer has au1",
	run = function()
		local left = {}
		for _, row in Automations.of("ada") do
			if row.id ~= "au1" then
				table.insert(left, row)
			end
		end
		Automations.seed("ada", left)
	end,
}

return ui.column {
	w = 320,
	h_full = true,
	PanelAutomations.Automations {
		bot = function(): string?
			return "ada"
		end,
		session = function(): string?
			return "s2"
		end,
	},
}

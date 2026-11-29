-- A bot's conversation with the right panel open, for
-- tests/bot_pane.test.luau: the panel the bot's own surface stands in
-- (screens/panel/bot_info, ADR 0013), over made-up rows as the shell's store
-- has them (a bot, its conversation, an ordinary chat beside it).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local threads = require("@account/bot_threads")
local Panel = require("@app/screens/panel")

-- What the pane's rows did: `open:<child>` for a thread, `archive` for the
-- archive row, `kind:<name>` for one of the bot's own tools.
local calls = ui.state("test_bot_pane_calls", {} :: { string })
local function note(what: string)
	local list = table.clone(calls:peek())
	table.insert(list, what)
	calls:set(list)
end
ui.command {
	id = "test.bot_pane_calls",
	title = "What the bot's pane did",
	run = function() end,
}

-- A bot's conversation (`z1`, Ada's) and an ordinary chat (`s2`), so the
-- same panel beside each shows what each should.
local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "acp.claude-code", model = "opus-4.5", reasoning = "high" } },
	},
	devices = { { id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true } },
	projects = {},
	chats = {
		{ id = "z1", title = "Ada's conversation", device = "mac", updated = at, created = at - 600, status = "working", bot = "Ada" },
		{ id = "s2", title = "An ordinary chat", device = "mac", updated = at, created = at - 600 },
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}) :: any)

-- Ada's two open threads (the strip's own rows, as the engine lists them).
threads.seed("z1", {
	{
		id = "bt1",
		bot = "Ada",
		chat = "k9",
		parent = "z1",
		turn = "t1",
		title = "Audit the parser's fuzz targets",
		brief = "Add a fuzz target for the parser.",
		device = "mac",
		status = "running",
		created = at - 900,
		updated = at - 30,
		settled = 0,
	},
	{
		id = "bt2",
		bot = "Ada",
		chat = "k10",
		parent = "z1",
		turn = "t1",
		title = "Check the release notes",
		brief = "Read the draft release notes.",
		device = "mac",
		status = "awaitingInput",
		created = at - 600,
		updated = at - 60,
		settled = 0,
	},
	{
		id = "bt3",
		bot = "Ada",
		chat = "k11",
		parent = "z1",
		turn = "t0",
		title = "Measure the transcript's layout",
		brief = "Time a long reply's layout.",
		device = "mac",
		status = "completed",
		created = at - 7200,
		updated = at - 7000,
		settled = at - 7000,
	},
})

local which = ui.state("test_bot_pane_session", "z1")
ui.command {
	id = "test.bot_pane_z1",
	title = "The bot's conversation",
	run = function()
		which:set("z1")
	end,
}
ui.command {
	id = "test.bot_pane_s2",
	title = "An ordinary chat",
	run = function()
		which:set("s2")
	end,
}

return ui.column {
	w_full = true,
	h_full = true,
	ui.presence(which, function(id: string): Node
		return Panel.Panel {
			visible = function(): boolean
				return true
			end,
			session = { id = id },
			project = { id = "p1", path = "/proj", name = "proj" },
			w_full = true,
			h_full = true,
		}
	end, { w_full = true, grow = 1, min_h = 0 }),
}

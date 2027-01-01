-- A bot's conversation with the right panel open, for tests/bot_archive.rs:
-- the shape the shell gives `Panel.Panel` — its `session` an object
-- (`{ id, device, ... }`), not a bare id (issue #109). The archive tab reads
-- the conversation's threads from the panel's key; read from the session as
-- an id it asked the engine for none, and the archive stayed empty.
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local subbots = require("@account/subbots")
local threads = require("@account/bot_threads")
local chat_store = require("@app/screens/chat/store")
local Panel = require("@app/screens/panel")
-- (No Rust host here: the browser host's one-way actions are no-ops.)
local browser_api = require("@app/screens/panel/browser_api") :: any
browser_api.host_call = function(_name: string, _arg: any) end

-- A bot's conversation (`z1`, Ada's) and an ordinary chat (`s2`).
local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "opus-4.5", reasoning = "high" } },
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

-- This device's models, as its pickers read them (`chat.catalog`).
chat_store.catalog:set(({
	state = "ready",
	harnesses = { { id = "claude-code", label = "Claude Code" } },
	models = {
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
	},
}) :: any)
-- (The model registry is no longer the pane's: a thread runs the model of the
-- subbot it was started as, issue #243.)

-- A subbot identity for one thread (issue #717); bt2 names none, so it keeps
-- the parent bot (issue #639).
subbots.seed(({
	{ id = "s11", name = "Ada's reviewer", description = "Reviews a diff.", scope = "own", owner = "Ada", device = "mac", model = { inherit = true }, memory = "own", readOnly = true, done = false, worker = false },
}) :: any)

-- Ada's threads as the engine lists them, oldest first: two still open, one
-- long settled. Created in an order that is not their titles', so a list
-- kept in creation order reads differently from the archive's (newest first).
threads.seed("z1", {
	{
		id = "bt1",
		bot = "Ada",
		subbot = "s11",
		chat = "k9",
		parent = "z1",
		turn = "t1",
		title = "Audit the parser's fuzz targets",
		brief = "Add a fuzz target for the parser.",
		device = "mac",
		status = "running",
		created = at - 300,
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
		created = at - 900,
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

-- The session open, as the shell hands it over: an object with an id.
local session = ui.state("test_bot_archive_session", { id = "z1", device = "mac" } :: any)
ui.command {
	id = "test_bot_archive_s2",
	title = "An ordinary chat",
	run = function()
		session:set({ id = "s2", device = "mac" })
	end,
}

return ui.column {
	w_full = true,
	h_full = true,
	-- (Under the window's own buttons, which this fixture has no shell to
	-- stand them in: the pane starts where the title bar ends.)
	pt = ui.raw(38, "the title bar's strip, which this fixture has no shell for"),
	Panel.Panel {
		visible = function(): boolean
			return true
		end,
		session = session,
		project = { id = "p1", path = "/proj", name = "proj" },
		h_full = true,
	},
}

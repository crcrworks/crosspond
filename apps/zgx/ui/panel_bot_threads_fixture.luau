-- The right sidebar's archive of a bot's child threads
-- (screens/panel/bot_threads), for tests/bot_threads.test.luau: the threads
-- seeded as the engine's `ListBotThreads` would list them, and a click on
-- one noted in `calls` (a lane the panel would open).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local BotThreads = require("@account/bot_threads")
local subbots = require("@account/subbots")
local PanelThreads = require("@app/screens/panel/bot_threads")
local sessions = require("@account/sessions")

local calls = ui.state("calls", {} :: { string })
local function call(what: string)
	local list = table.clone(calls:peek())
	table.insert(list, what)
	calls:set(list)
end

-- The bot whose conversation the threads are of, and the conversation:
-- the panel's archive is a chat's, so both rows stand as the sidebar has
-- them.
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

-- The subbot identity one thread runs as (issue #717); another names none,
-- so its row keeps the parent bot (issue #639).
subbots.seed(({
	{ id = "s11", name = "Ada's reviewer", description = "Reviews a diff.", scope = "own", owner = "ada", device = "mac", model = { inherit = true }, memory = "own", readOnly = true, done = false, worker = false },
}) :: any)

local at = os.time()
BotThreads.seed("s2", {
	{
		id = "bt1",
		bot = "ada",
		subbot = "s11",
		chat = "k9",
		parent = "s2",
		turn = "t1",
		title = "Audit the parser's fuzz targets",
		brief = "Add a fuzz target for the parser and report what it finds in a day's run.",
		device = "mac",
		status = "running",
		created = at - 900,
		updated = at - 30,
		settled = 0,
	},
	{
		id = "bt2",
		bot = "ada",
		chat = "k10",
		parent = "s2",
		turn = "t1",
		title = "Check the release notes",
		brief = "Read the draft release notes and say which claims the changelog doesn't back.",
		device = "mac",
		status = "awaitingInput",
		created = at - 600,
		updated = at - 60,
		settled = 0,
	},
	{
		id = "bt3",
		bot = "ada",
		chat = "k11",
		parent = "s2",
		turn = "t0",
		title = "Measure the transcript's layout",
		brief = "Time a long reply's layout and write down where it goes.",
		device = "mac",
		status = "completed",
		created = at - 7200,
		updated = at - 7000,
		settled = at - 7000,
	},
})

-- The archive's collaborations (issue #253): an open one, and one the engine
-- closed — its chat archived with it, so only this ledger still names it.
BotThreads.seed_collaborations("s2", {
	{
		id = "collaboration-1",
		chat = "k12",
		host = "ada",
		hostChat = "s2",
		title = "Settle the parser's error codes",
		brief = "Agree on the codes a failed parse reports.",
		open = true,
		paused = false,
		turns = 2,
		budget = 12,
		members = {
			{ id = "ada", name = "Ada", status = "joined" },
			{ id = "bo", name = "Bo", status = "joined" },
			{ id = "cy", name = "Cy", status = "invited" },
		},
		created = at - 1200,
		closed = 0,
	},
	{
		id = "collaboration-2",
		chat = "k13",
		host = "ada",
		hostChat = "s2",
		title = "Audit the docs' examples",
		brief = "Run every example in the guide.",
		open = false,
		paused = false,
		turns = 4,
		budget = 12,
		members = {
			{ id = "ada", name = "Ada", status = "joined" },
			{ id = "bo", name = "Bo", status = "joined" },
		},
		created = at - 7300,
		closed = at - 7100,
	},
})

return ui.column {
	w_full = true,
	h_full = true,
	p = "$space.4",
	PanelThreads.BotThreads {
		session = function(): string?
			return "s2"
		end,
		opening = function(child: string, title: string)
			call(`open:{child}:{title}`)
		end,
	},
}

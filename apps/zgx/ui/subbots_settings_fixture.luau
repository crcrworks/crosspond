-- Settings → Subbots alone, the host played by the test
-- (tests/subbots_settings.rs): three bots as the sessions store has them, this
-- device's model catalog, and the account's subbots — a shared one every bot
-- may run, one of Umi's own with a model of its own, and one retired. No
-- `worker` stands among them (issue #316): a bot's worker is that bot's own
-- identity, read in the bot's own pane, not a row here.
--
-- The rows the page reads are seeded, so nothing is asked for at start: the
-- test sees the page as it stands, then what a click writes (the host's stubs
-- note every call and answer the rows it keeps).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local chat_store = require("@app/screens/chat/store")
local subbots = require("@account/subbots")
local page = require("@app/screens/settings/subbots")

local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "opus-4.5" } },
		{ id = "Umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "z2", backend = { harness = "pi" } },
		-- (A bot with no subbot of its own: the account's list leaves it out
		-- rather than naming a worker for it — issue #316.)
		{ id = "Cy", name = "Cy", handle = "cy", device = "mac", here = true, conversation = "z3", backend = { harness = "claude-code" } },
	},
	devices = {
		{ id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true },
	},
	projects = {},
	chats = {
		{ id = "z1", title = "Ada's conversation", device = "mac", updated = at, created = at - 600, status = "waiting", bot = "Ada" },
		{ id = "z2", title = "Umi's conversation", device = "mac", updated = at, created = at - 600, status = "waiting", bot = "Umi" },
		{ id = "z3", title = "Cy's conversation", device = "mac", updated = at, created = at - 600, status = "waiting", bot = "Cy" },
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}) :: any)

-- This device's agents and models, as `chat.catalog` answers them: what a
-- subbot's own model is picked from.
chat_store.catalog:set(({
	state = "ready",
	harnesses = {
		{ id = "claude-code", label = "Claude Code" },
		{ id = "pi", label = "Pi" },
	},
	models = {
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "claude-code/sonnet-5", label = "Sonnet 5", harness = "claude-code", efforts = { { value = "low", label = "Low" } } },
		{ value = "pi/plan", label = "Plan", harness = "pi", efforts = {} },
	},
}) :: any)

-- The account's subbots: a shared implementer every bot may run, one of Umi's
-- own that follows a model of its own, and an archived draft (kept as reference,
-- starting no run, and left out of the Subbots list for Settings → Archived).
-- A `worker` is not here — it is its bot's own identity (issue #316).
subbots.seed(({
	{
		id = "s1",
		name = "implementer",
		description = "Builds the change and runs the tests.",
		scope = "shared",
		device = "mac",
		model = { inherit = true },
		memory = "own",
		readOnly = true,
		done = false,
		worker = false,
	},
	{
		id = "s2",
		name = "Umi's reviewer",
		scope = "own",
		owner = "Umi",
		device = "mac",
		model = { inherit = false, harness = "pi", model = "plan" },
		memory = "inherit",
		readOnly = true,
		done = false,
		worker = false,
	},
	{
		id = "s3",
		name = "draft",
		description = "",
		scope = "shared",
		device = "mac",
		model = { inherit = true },
		memory = "off",
		readOnly = false,
		done = true,
		worker = false,
	},
}) :: any)

-- The page with no subbots at all: the empty state, and the form that makes
-- the first one.
ui.command {
	id = "test.subbots_settings_none",
	title = "No subbots",
	run = function()
		subbots.seed({})
	end,
}

-- The page, with the toast stack a refused write says its reason in (the
-- window's root holds one; a page alone does not).
return ui.column {
	w_full = true,
	h_full = true,
	page.view(),
	ds.toast.Host {},
}

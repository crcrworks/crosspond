-- Settings → Bots alone, the host played by the test (tests/bots_settings.rs):
-- three bots as the sessions store has them (two here, one on another
-- device), this device's model catalog, and the registry's entries (a shared
-- one, and one bot's own).
--
-- The rows the page reads are seeded, so nothing is asked for at start: the
-- test sees the page as it stands, then what a click writes (the host's
-- stubs note every call).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local models = require("@account/models")
local chat_store = require("@app/screens/chat/store")
local page = require("@app/screens/settings/bots")

local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "opus-4.5", reasoning = "high" } },
		{ id = "Umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "z2", backend = { harness = "pi" } },
		{ id = "Kite", name = "Kite", handle = "kite", device = "mini", here = false },
	},
	devices = {
		{ id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true },
		{ id = "mini", name = "Mac mini", platform = "macos", here = false, online = true },
	},
	projects = {},
	chats = {
		{ id = "z1", title = "Ada's conversation", device = "mac", updated = at, created = at - 600, status = "waiting", bot = "Ada" },
		{ id = "z2", title = "Umi's conversation", device = "mac", updated = at, created = at - 600, status = "waiting", bot = "Umi" },
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}) :: any)

-- This device's agents and models, as `chat.catalog` answers them: two
-- agents, the same two models of one, and an agent whose model declares no
-- effort at all.
chat_store.catalog:set(({
	state = "ready",
	harnesses = {
		{ id = "claude-code", label = "Claude Code" },
		{ id = "pi", label = "Pi" },
	},
	models = {
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "claude-code/sonnet-5", label = "Sonnet 5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "pi/plan", label = "Plan", harness = "pi", efforts = {} },
	},
}) :: any)

-- The registry: one purpose every bot may name and one of Umi's own. No
-- default here: a person sets one through the page's own rows, so the seed for
-- a page with defaults is a command below (issue #78).
models.seed({
	{ id = "m1", label = "implementation", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
	{ id = "m2", label = "review", bot = "Umi", harness = "pi" },
})

-- The device's shared bot default (issue #85): nothing set, so the card's bot
-- picker says Agent default and its thread picker Not set — the empty states.
models.bot_default:set(nil)

-- The same card with a bot default set: a pick shows what unpinned bots run.
ui.command {
	id = "test.bots_settings_bot_default",
	title = "A shared bot default",
	run = function()
		models.bot_default:set({ harness = "claude-code", model = "sonnet-5" })
	end,
}

-- The registry with a shared default and one of Umi's own: each row says
-- which entry answers its bot, and the bot that only inherits does not show the
-- shared one as its own.
ui.command {
	id = "test.bots_settings_defaults",
	title = "A registry with defaults",
	run = function()
		models.seed({
			{ id = "m1", label = "implementation", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
			{ id = "m3", label = "default", harness = "claude-code", model = "sonnet-5" },
			{ id = "m4", label = "default", bot = "Umi", harness = "pi", model = "plan" },
		})
	end,
}

-- The registry with nothing in it: the page still stands the default's section
-- (a person sets the fallback before they ever name a purpose).
ui.command {
	id = "test.bots_settings_no_entries",
	title = "An empty registry",
	run = function()
		models.seed({})
	end,
}

-- The page, with the toast stack a refused pick says its reason in (the
-- window's root holds one; a page alone does not).
return ui.column {
	w_full = true,
	h_full = true,
	page.view(),
	ds.toast.Host {},
}

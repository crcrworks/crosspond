-- Settings → Models alone, the host played by the test (tests/models_settings.rs):
-- the app-wide model settings (the shared bot default, the Decision Model and
-- the Title Model) at the top of the page (issue #1081), and the preset
-- recipes below — the engine-seeded Default preset (editable in place) and one
-- saved recipe. The rows the page reads are seeded, so nothing is asked for at
-- start: the test sees the page as it stands, then what a click writes.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local models = require("@account/models")
local presets = require("@account/presets")
local subbots = require("@account/subbots")
local chat_store = require("@app/screens/chat/store")
local page = require("@app/screens/settings/presets")

local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "opus-4.5", reasoning = "high" } },
		{ id = "Umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "z2", backend = { harness = "pi" } },
	},
	devices = {
		{ id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true },
		{ id = "mini", name = "Mac mini", platform = "macos", online = true },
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

-- This device's agents and models, as `chat.catalog` answers them.
chat_store.catalog:set(({
	state = "ready",
	harnesses = {
		{ id = "claude-code", label = "Claude Code" },
		{ id = "pi", label = "Pi" },
		{ id = "gemini-decision", label = "Decision Model" },
	},
	models = {
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "claude-code/sonnet-5", label = "Sonnet 5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "pi/plan", label = "Plan", harness = "pi", efforts = {} },
		{ value = "gemini-decision/gemini-decision-2", label = "Gemini Decision 2", harness = "gemini-decision", kind = "decision", efforts = {} },
		{ value = "gemini-decision/jev-latest", label = "Jev (jev-latest)", harness = "gemini-decision", kind = "decision", efforts = {} },
	},
}) :: any)

-- The device's shared bot default and common Decision/Title Model start unset,
-- so each row says its fallback.
models.bot_default:set(nil)
models.decision_model:set(nil)
models.title_model:set(nil)
models.browser_decision_model:set(nil)

-- Settings → Models → Presets: the engine-seeded Default recipe (editable in
-- place, never deleted) and one saved recipe.
presets.now:set(({
	state = "ready",
	rows = {
		{
			id = "default",
			name = "Default",
			description = "The Default recipe: what every new bot starts with.",
			roles = {
				{ role = "implementer", subbotId = "implementer" },
				{ role = "reviewer", subbotId = "reviewer" },
			},
			bundled = true,
		},
		{
			id = "my-recipe",
			name = "My recipe",
			description = "My own combination.",
			backend = { harness = "claude-code", model = "sonnet-5" },
			threads = { model = { harness = "pi", model = "plan" } },
			roles = { { role = "implementer", subbotId = "s1", model = { harness = "claude-code", model = "opus-4.5" } } },
			bundled = false,
		},
	},
}) :: any)

subbots.seed({
	{
		id = "s1",
		name = "implementer",
		description = "Builds the change and runs the tests.",
		scope = "shared",
		device = "mac",
		model = { inherit = true },
		memory = "own",
		readOnly = false,
		done = false,
		worker = false,
	},
})

-- A shared bot default set: the row shows what unpinned new bots start with.
ui.command {
	id = "test.models_settings_bot_default",
	title = "A shared bot default",
	run = function()
		models.bot_default:set({ harness = "claude-code", model = "sonnet-5" })
	end,
}

-- The common Decision Model set: the row shows the stored binding.
ui.command {
	id = "test.models_settings_common_decision_model",
	title = "A common decision model",
	run = function()
		models.decision_model:set({ harness = "claude-code", model = "sonnet-5", reasoning = "high" })
	end,
}

-- The Browser Decision Model set (enabled fast loop), shown by its row.
ui.command {
	id = "test.models_settings_browser_decision_model",
	title = "A browser decision model",
	run = function()
		models.browser_decision_model:set({ harness = "gemini-decision", model = "jev-latest" })
	end,
}

-- The common Title Model set: the row shows the stored binding.
ui.command {
	id = "test.models_settings_common_title_model",
	title = "A common title model",
	run = function()
		models.title_model:set({ harness = "claude-code", model = "sonnet-5", reasoning = "high" })
	end,
}

-- The remote device's catalog (issue #1180): models this Mac does not offer.
ui.command {
	id = "test.models_settings_remote_catalog",
	title = "A remote device has its own model catalog",
	run = function()
		local local_catalog = chat_store.catalog:peek()
		chat_store.catalogs:set({
			[""] = local_catalog,
			["mini"] = {
				state = "ready",
				complete = true,
				harnesses = {
					{ id = "pi", label = "Pi" },
				},
				models = {
					{ value = "pi/remote-plan", label = "Remote Plan", harness = "pi", efforts = {} },
				},
			},
		})
	end,
}

-- The page, with the toast stack a refused pick says its reason in.
return ui.column {
	w_full = true,
	h_full = true,
	page.view(),
	ds.toast.Host {},
}

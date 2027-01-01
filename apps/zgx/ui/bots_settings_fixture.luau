-- Settings → Bots alone, the host played by the test (tests/bots_settings.rs):
-- three bots as the sessions store has them (two here, one on another device),
-- the models this device offers, and the shared bot default (unset).
--
-- The rows the page reads are seeded, so nothing is asked for at start: the
-- test sees the page as it stands, then what a click writes (the host's
-- stubs note every call).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local models = require("@account/models")
local subbots = require("@account/subbots")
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
		-- (A model whose own id holds a `/`: only the agent's prefix comes off
		-- a picker's value, so `pi/opencode-go/deepseek-v4.1-flash` stores
		-- `opencode-go/deepseek-v4.1-flash`.)
		{ value = "pi/opencode-go/deepseek-v4.1-flash", label = "DeepSeek V4.1 Flash", harness = "pi", efforts = { { value = "low", label = "Low" } } },
		-- (A model configured in place (Devin Fusion's shape): its lead and
		-- sidekick are choices a chat keeps in its own options — a binding has
		-- nowhere to store one, so a setting must not offer them.)
		{
			value = "claude-code/fusion",
			label = "Fusion",
			harness = "claude-code",
			efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } },
			options = {
				{ id = "lead", label = "Lead", default = "fable", choices = { { id = "fable", label = "Fable 5.1" }, { id = "sol", label = "GPT-6 Sol" } } },
				{ id = "sidekick", label = "Sidekick", default = "swe-medium", choices = { { id = "swe-medium", label = "SWE-2 Medium" }, { id = "swe-high", label = "SWE-2 High" } } },
			},
		},
	},
}) :: any)

-- The device's shared bot default (issue #85): nothing set, so the card's bot
-- picker says Agent default — the empty state. The common Decision/Title Model
-- start unset too, so their rows say the fallback.
models.bot_default:set(nil)
models.decision_model:set(nil)
models.title_model:set(nil)

-- The same card with a bot default set: a pick shows what unpinned bots run.
ui.command {
	id = "test.bots_settings_bot_default",
	title = "A shared bot default",
	run = function()
		models.bot_default:set({ harness = "claude-code", model = "sonnet-5" })
	end,
}

-- Ada with a dedicated decision model (ADR 0091): the settings card's
-- Decision Model row reads it as configured, with the model the catalog names.
ui.command {
	id = "test.bots_settings_decision_model",
	title = "Ada with a decision model",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.decisionModel = { harness = "claude-code", model = "sonnet-5", reasoning = "high" }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- Ada with the development workflow turned off (issue #999): the Workflows
-- group's switch reads off and its summary says so.
ui.command {
	id = "test.bots_settings_no_development",
	title = "Ada without the development workflow",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.developmentWorkflow = false
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- Ada with a per-bot title model override: the settings card's Title Model
-- group reads it as fixed, and clearing inherits the device/Auto path again.
ui.command {
	id = "test.bots_settings_title_model",
	title = "Ada with a title model",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.titleModel = { harness = "claude-code", model = "sonnet-5", reasoning = "high" }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- The device-wide common Decision Model / Title Model set: Settings → Bot's
-- shared rows read them as configured and clearing returns the fallback.
ui.command {
	id = "test.bots_settings_common_decision_model",
	title = "A common decision model",
	run = function()
		models.decision_model:set({ harness = "claude-code", model = "sonnet-5", reasoning = "high" })
	end,
}

ui.command {
	id = "test.bots_settings_common_title_model",
	title = "A common title model",
	run = function()
		models.title_model:set({ harness = "claude-code", model = "sonnet-5", reasoning = "high" })
	end,
}

-- Ada bound to a model whose own id holds a `/` (issue #97: a picker's value
-- is `<agent>/<model>`, and the stored binding is the declared id alone).
ui.command {
	id = "test.bots_settings_slashed",
	title = "A binding whose model id holds a slash",
	run = function()
		local bots = {}
		for _, b in sessions.now:get().bots do
			local bot = { id = b.id, name = b.name, handle = b.handle, device = b.device, here = b.here, conversation = b.conversation, backend = b.backend }
			if b.id == "Ada" then
				bot.backend = { harness = "pi", model = "opencode-go/deepseek-v4.1-flash", reasoning = "low" }
			end
			bots[#bots + 1] = bot
		end
		sessions.now:set_key({ "bots" }, bots)
	end,
}

-- Ada bound to a model that declares options of its own (Devin Fusion's
-- lead and sidekick): a chat keeps a choice of each, a binding only its model
-- and reasoning (issue #97).
ui.command {
	id = "test.bots_settings_options",
	title = "A binding whose model declares options",
	run = function()
		local bots = {}
		for _, b in sessions.now:get().bots do
			local bot = { id = b.id, name = b.name, handle = b.handle, device = b.device, here = b.here, conversation = b.conversation, backend = b.backend }
			if b.id == "Ada" then
				bot.backend = { harness = "claude-code", model = "fusion", reasoning = "high" }
			end
			bots[#bots + 1] = bot
		end
		sessions.now:set_key({ "bots" }, bots)
	end,
}

-- The subbots a workflow role may pick (ADR 0046, issues #241 and #365): one
-- shared `implementer` and one of Umi's own. The page's role rows choose among
-- these, and a pick is the account's binding, not any bot's.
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
	{
		id = "s2",
		name = "Umi's reviewer",
		description = "Reviews a diff, never the author.",
		scope = "own",
		owner = "Umi",
		device = "mac",
		model = { inherit = false, harness = "pi", model = "plan" },
		memory = "off",
		readOnly = true,
		done = false,
		worker = false,
	},
})

-- The account's workflow-role listing, as `ListRoleBindings` folds it: two roles
-- the bundled `development` names, one bound and one not, plus a binding whose
-- workflow went away so it can still be cleared (issue #365).
subbots.roles_request = function(): any
	return {
		after = function(_, ok: (any) -> ())
			ui.after(0, function()
				ok({
					roles = {
						{ role = "implementer", subbotId = "s1", templates = { "development" } },
						{ role = "reviewer", templates = { "development" } },
						{ role = "composer", subbotId = "s2", templates = {} },
					},
				})
			end)
		end,
	}
end

-- The per-device catalogs the host keeps (`chat.catalogs`): the local one,
-- and the Mac mini's, with a model this Mac does not offer.
local remote_catalogs = ui.shared("chat.catalogs", {} :: any)
ui.command {
	id = "test.bots_settings_remote_catalog",
	title = "A remote bot's device has its own model catalog",
	run = function()
		local local_catalog = chat_store.catalog:peek()
		remote_catalogs:set({
			[""] = local_catalog,
			["mini"] = {
				state = "ready",
				complete = true,
				harnesses = {
					{ id = "claude-code", label = "Claude Code" },
				},
				models = {
					{ value = "claude-code/mini-opus", label = "Mini Opus", harness = "claude-code", efforts = { { value = "high", label = "High" } } },
					{ value = "claude-code/mini-only", label = "Mini Only", harness = "claude-code", efforts = {} },
				},
			},
		})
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

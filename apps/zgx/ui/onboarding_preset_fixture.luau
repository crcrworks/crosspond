-- Setup's Default preset step (issue #1081), mounted on its own: the recipe
-- every new bot is born from, as the registry holds it. ui/tests/ and the
-- visual audit's screenshots drive it.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local presets = require("@account/presets")
local chat_store = require("@app/screens/chat/store")
local state = require("@screens/onboarding/state")
local step = require("@screens/onboarding/preset")

state.step:set("preset")

chat_store.catalog:set(({
	state = "ready",
	harnesses = {
		{ id = "claude-code", label = "Claude Code" },
		{ id = "pi", label = "Pi" },
	},
	models = {
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "claude-code/sonnet-5", label = "Sonnet 5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
	},
}) :: any)

presets.now:set(({
	state = "ready",
	rows = {
		{
			id = "default",
			name = "Default",
			description = "The Default recipe: what every new bot starts with.",
			roles = {},
			bundled = true,
		},
	},
}) :: any)

return ds.Onboarding.Frame {
	step { step = 3, count = 4, on_back = function() end, on_continue = function() end },
}

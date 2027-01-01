-- The model picker with the opt-in Subbot tab, for
-- tests/model_picker_subbot.test.luau: a role-like picker that chooses a
-- named subbot (its effective model shown) or a direct model with reasoning,
-- plus standard and Decision Model pickers where the tab must stay hidden.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local ModelPicker = require("@ds/model_picker")

local MODELS: { ModelPicker.Model } = {
	{
		value = "mock/mock-1",
		label = "Mock 1",
		harness = "mock",
		kind = "standard",
		efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } },
		effort = "low",
	},
	{ value = "gemini-decision/gemini-decision-2", label = "Gemini Decision 2", harness = "gemini-decision", kind = "decision" },
	{ value = "gemini-decision/jev-latest", label = "Jev (jev-latest)", harness = "gemini-decision", kind = "decision" },
}

local HARNESSES: { any } = {
	{ id = "mock", label = "Mock", mark = "openai" },
	{ id = "claude-code", label = "Claude Code", mark = "claude" },
	{ id = "acp.factory-droid", label = "Factory Droid", mark = "acp.factory-droid" },
}

local DECISION_HARNESSES: { any } = {
	{ id = "mock", label = "Mock", mark = "openai" },
	{ id = "gemini-decision", label = "Decision Model", mark = "provider-gemini" },
}

local SUBBOTS: { ModelPicker.Subbot } = {
	{ id = "s1", name = "reviewer", description = "Reviews a diff.", model = "Follows Ada's model" },
	{ id = "s2", name = "implementer", description = "Builds things.", model = "claude-code/sonnet-5", harness = "claude-code" },
	{ id = "s3", name = "writer", description = "Writes the docs.", model = "acp.factory-droid/droid-auto", harness = "acp.factory-droid" },
}

local calls = ui.state("subbot_calls", {} :: { string })
local function note(entry: string)
	calls:push(entry)
end
local subbot_model = ui.state("subbot_model", "" :: string?)
local subbot_effort = ui.state("subbot_effort", nil :: string?)
local subbot_id = ui.state("subbot_id", nil :: string?)

return ui.row {
	p = "$space.4",
	ui.div {
		id = "subbot-picker",
		ModelPicker {
			model = subbot_model,
			effort = subbot_effort,
			subbot = subbot_id,
			subbots = SUBBOTS,
			allowSubbot = true,
			harnesses = HARNESSES,
			models = MODELS,
			panel_width = 300,
			pin_effort = false,
			keep_open = false,
			label = "Role",
			on_pick = function(value: string)
				note(`model:{value}`)
			end,
			on_subbot_pick = function(id: string?)
				note(`subbot:{tostring(id)}`)
			end,
			clear = {
				label = "The bot itself",
				id = "subbot-clear",
				on_click = function()
					ui.batch(function()
						subbot_model:set(nil)
						subbot_effort:set(nil)
						subbot_id:set(nil)
					end)
					note("subbot:nil")
				end,
			},
		},
	},
	ui.div {
		id = "plain-picker",
		ModelPicker {
			model = ui.state("plain_model", "mock/mock-1" :: string?),
			effort = ui.state("plain_effort", nil :: string?),
			harnesses = HARNESSES,
			models = MODELS,
			allowStandard = true,
			allowDecision = false,
		},
	},
	ui.div {
		id = "decision-picker",
		ModelPicker {
			model = ui.state("decision_model", nil :: string?),
			effort = ui.state("decision_effort", nil :: string?),
			harnesses = DECISION_HARNESSES,
			models = MODELS,
			allowStandard = true,
			allowDecision = true,
		},
	},
}

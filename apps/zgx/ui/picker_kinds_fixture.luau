-- A model picker with one standard model and the Decision Model's two rows,
-- for tests/model_picker_kinds.test.luau: the standard-only picker keeps
-- Decision models visible but disabled; the Decision picker offers both kinds.
-- The harness's wire id stays `gemini-decision` (frozen); its name a person
-- reads is Decision Model.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local ModelPicker = require("@ds/model_picker")

local MODELS: { ModelPicker.Model } = {
	{ value = "mock/mock-1", label = "Mock 1", harness = "mock", kind = "standard" },
	{ value = "gemini-decision/gemini-decision-2", label = "Gemini Decision 2", harness = "gemini-decision", kind = "decision" },
	{ value = "gemini-decision/jev-latest", label = "Jev (jev-latest)", harness = "gemini-decision", kind = "decision" },
}

local HARNESSES: { any } = {
	{ id = "mock", label = "Mock", mark = "openai" },
	{ id = "gemini-decision", label = "Decision Model", mark = "provider-gemini" },
}

return ui.row {
	p = "$space.4",
	ui.div {
		id = "standard-picker",
		ModelPicker {
			model = ui.state("kinds_standard_model", "mock/mock-1" :: string?),
			effort = ui.state("kinds_standard_effort", nil :: string?),
			harnesses = HARNESSES,
			models = MODELS,
			allowStandard = true,
			allowDecision = false,
		},
	},
	ui.div {
		id = "decision-picker",
		ModelPicker {
			model = ui.state("kinds_decision_model", nil :: string?),
			effort = ui.state("kinds_decision_effort", nil :: string?),
			harnesses = HARNESSES,
			models = MODELS,
			allowStandard = true,
			allowDecision = true,
		},
	},
}

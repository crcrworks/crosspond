-- A model picker on a catalog with agents that list no models, for
-- tests/model_picker_unlisted.test.luau: a provider configured but signed
-- out, one whose command isn't installed, and one that has simply nothing to
-- offer (no note). Every one of them is a tab, saying why. The agents are
-- `test_picker_harnesses`, so a test can list one's models in place. Here,
-- beside app.luau, as a mounted script loads modules from its own directory
-- down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local ModelPicker = require("@ds/model_picker")
local EffortSlider = require("@ds/effort_slider")

local THREE: { EffortSlider.Level } = {
	{ value = "low", label = "Low" },
	{ value = "medium", label = "Medium" },
	{ value = "high", label = "High" },
}

local MODELS: { ModelPicker.Model } = {
	{ value = "claude-code/opus", label = "Opus", harness = "claude-code", efforts = THREE },
	{ value = "claude-code/sonnet", label = "Sonnet", harness = "claude-code", efforts = THREE },
}

-- Claude Code lists its models; OpenCode is configured here (as is Hermes)
-- but lists none: OpenCode signed out, Hermes' command not installed;
-- Devin just has nothing to offer. A test lists OpenCode's in place, as a
-- sign-in there would.
local HARNESSES: { ModelPicker.Harness } = {
	{ id = "claude-code", label = "Claude Code", mark = "claude" },
	{ id = "opencode", label = "OpenCode", mark = "opencode", note = "signed_out" },
	{ id = "hermes", label = "Hermes", mark = "hermes", note = "missing" },
	{ id = "devin", label = "Devin", mark = "devin" },
}

return ui.column {
	w_full = true,
	h_full = true,
	p = "$space.4",
	ModelPicker {
		model = ui.state("test_picker_model", "claude-code/opus" :: string?),
		effort = ui.state("test_picker_effort", "medium" :: string?),
		favorites = ui.state("test_picker_favorites", {} :: { [string]: boolean }),
		open_with = ui.state("test_picker_open", 0),
		harnesses = ui.state("test_picker_harnesses", HARNESSES),
		models = ui.state("test_picker_models", MODELS),	},
}

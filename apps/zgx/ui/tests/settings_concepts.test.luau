-- Settings' concept sections (issues #642 and #1081): Models / Bot / Subbot /
-- Workflow. Each owns one kind of setting: Workflow lists only templates and
-- role names, Models holds the app-wide model settings and the preset recipes
-- (previewed apply, editable Default recipe), Bot each bot's own settings. On
-- the shell in ui/shell_fixture.luau with settings' host calls answered by
-- ui/settings_stub.luau.

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function open(page: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("fixture.bots")
	app:command("shell.settings")
	app:frames(20)
	if page then
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	return app
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

test("Settings lists the concept sections in order, Models above Bot", function()
	local app = open()
	for _, label in { "Models", "Bot", "Subbot", "Workflow" } do
		expect(app:has(`{NAV} >> "{label}"`)).to_be(true)
	end
	-- The Preset tab was renamed Models and moved above Bot (issue #1081):
	-- Providers → Models → Bot → Subbot → Workflow.
	expect(app:has(`{NAV} >> "Preset"`)).to_be(false)
	local tree = app:tree(NAV)
	local function at(label: string): number
		return (tree:find(`"{label}"`, 1, true)) or 0
	end
	expect(at("Bots & Models") > 0).to_be(true)
	expect(at("Bots & Models") < at("Providers")).to_be(true)
	expect(at("Providers") < at("Models")).to_be(true)
	expect(at("Models") < at("Bot")).to_be(true)
	expect(at("Bot") < at("Subbot")).to_be(true)
	expect(at("Subbot") < at("Workflow")).to_be(true)
	expect(at("Workflow") < at("Personal")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Workflow lists templates and role names, and no subbot or model control", function()
	local app = open("Workflow")
	expect(app:tree(PAGE)).to_contain("Development")
	expect(app:tree(PAGE)).to_contain("implementer")
	expect(app:tree(PAGE)).to_contain("reviewer")
	expect(app:tree(PAGE)).to_contain("from development")
	-- Ownership is only in the page's short line, not repeated above each
	-- template or role section.
	expect(app:tree(PAGE)).to_contain("Templates and the roles their stages name.")
	expect(app:tree(PAGE)).never.to_contain("Templates and role names only")
	expect(app:tree(PAGE)).never.to_contain("A workflow owns neither")
	expect(app:tree("#settings-workflow-template-development")).to_contain("implement")
	-- No binding controls on the Workflow page: no select/model picker in a
	-- role row.
	local role = app:tree("#settings-workflow-role-implementer")
	expect(role).never.to_contain("role:button")
	expect(role).never.to_contain("The bot itself")
	expect(app:has("#settings-workflow-role-implementer >> role:button")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Models puts the app-wide model settings above the presets", function()
	local app = open("Models")
	local tree = app:tree(PAGE)
	-- Every app-wide model setting stands at the top of Models (issue #1081):
	-- the shared bot default, the Decision Model and the Title Model.
	expect(app:has("#settings-models-bot-default")).to_be(true)
	expect(app:has("#settings-models-decision-model")).to_be(true)
	expect(app:has("#settings-models-browser-decision-model")).to_be(true)
	expect(app:has("#settings-models-title-model")).to_be(true)
	expect(app:tree("#settings-models-bot-default")).to_contain("New bot default model")
	expect(app:tree("#settings-models-decision-model")).to_contain("Decision Model")
	expect(app:tree("#settings-models-browser-decision-model")).to_contain("Browser Decision Model")
	expect(app:tree("#settings-models-title-model")).to_contain("Title Model")
	-- They stand above the Default preset card.
	local shared = (tree:find("For every bot", 1, true)) or 0
	local recipes = (tree:find("Presets", 1, true)) or 0
	expect(shared > 0).to_be(true)
	expect(recipes > shared).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Decision Model and Title Model pickers hide the Subbot tab", function()
	local app = open("Models")
	app:resize(1200, 2400)
	app:frames(20)
	for _, id in { "settings-models-decision-model", "settings-models-title-model" } do
		app:click(`#{id} >> role:button`)
		app:frames(20)
		if app:has(`#{id} >> .folded`) then
			app:click(`#{id} >> .folded`)
			app:frames(20)
		end
		local tree = app:tree(`#{id}`)
		expect(tree).to_contain("tab")
		expect(tree).never.to_contain('tab "Subbot"')
		app:key("Escape")
		app:frames(10)
	end
	expect(app:error()).to_be(nil)
end)

test("Preset previews before applying, then applies the chosen bot, and duplicates a copy", function()
	local app = open("Models")
	-- (A window tall enough for both cards' controls, so a click lands inside
	-- the card's clip rather than outside the scroll.)
	app:resize(1200, 3000)
	app:frames(20)
	expect(app:tree(PAGE)).to_contain("Default")
	expect(app:tree(PAGE)).to_contain("My recipe")
	-- The Default recipe is the one every new bot starts from: it cannot be
	-- deleted, and it is edited in place (issue #1081).
	expect(app:has("#settings-preset-delete-default")).to_be(false)
	app:click("#settings-preset-duplicate-default")
	app:frames(20)
	expect(asked(app, "presets.duplicate")).to_be(true)

	-- Pick a bot: the preview is read first and its changes show.
	app:click("#settings-preset-bot-default >> role:button")
	app:frames(30)
	app:click('#settings-preset-bot-default >> role:menuitem "Sora"')
	app:frames(30)
	expect(asked(app, "presets.preview_apply")).to_be(true)
	expect(app:tree("#settings-preset-changes-default")).to_contain("Role implementer")
	expect(app:tree("#settings-preset-changes-default")).to_contain("Changed")
	expect(asked(app, "presets.apply")).to_be(false)
	-- Apply writes the previewed bot.
	app:click("#settings-preset-apply-default")
	app:frames(20)
	expect(asked(app, "presets.apply")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Default preset is editable in place and a copy is an ordinary recipe", function()
	local app = open("Models")
	app:resize(1200, 2400)
	app:frames(20)
	-- The Default preset is editable right here (issue #1081): its editor
	-- carries the recipe's declared items.
	expect(app:has("#settings-preset-editor-default")).to_be(true)
	expect(app:has("#settings-preset-model-default")).to_be(true)
	expect(app:has("#settings-preset-save-default")).to_be(true)
	-- A duplicate is an independent recipe with the same editor.
	app:click("#settings-preset-duplicate-default")
	app:frames(30)
	expect(asked(app, "presets.duplicate")).to_be(true)
	expect(app:has("#settings-preset-editor-default-copy")).to_be(true)
	expect(app:has("#settings-preset-model-default-copy")).to_be(true)
	expect(app:has("#settings-preset-delete-default-copy")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a preset's declared items are editable with pickers, and save through presets.update", function()
	local app = open("Models")
	app:resize(1200, 2400)
	app:frames(20)

	-- The editable fixture copy has all three declared-item controls.
	expect(app:has("#settings-preset-model-my-recipe >> role:button")).to_be(true)
	expect(app:has("#settings-preset-threads-model-my-recipe >> role:button")).to_be(true)
	expect(app:has("#settings-preset-role-subbot-my-recipe-implementer >> role:button")).to_be(true)
	expect(app:has("#settings-preset-role-model-my-recipe-implementer >> role:button")).to_be(true)

	-- (A taller window than the page needs, so the card's own controls are all
	-- inside its clip as it is driven.)
	app:resize(1200, 3000)
	app:frames(20)
	-- Edit the name and its conversation model, then save.
	app:fill("#settings-preset-name-my-recipe >> role:textbox", "My edited recipe")
	app:click("#settings-preset-model-my-recipe")
	app:frames(20)
	if app:has("#settings-preset-model-my-recipe >> .folded") then
		app:click("#settings-preset-model-my-recipe >> .folded")
		app:frames(20)
	end
	app:click('#settings-preset-model-my-recipe >> role:tab "Claude"')
	app:frames(10)
	app:click('#settings-preset-model-my-recipe >> role:option ~"Opus 4.5"')
	app:frames(20)
	-- Threads: the model stays declared; bot-level read-only has no switch.
	expect(app:has("#settings-preset-threads-readonly-my-recipe")).to_be(false)
	app:frames(10)
	-- Workflow roles: give reviewer a subbot from the picker's Subbot tab.
	app:click("#settings-preset-role-model-my-recipe-reviewer >> role:button")
	app:frames(20)
	if app:has('#settings-preset-role-model-my-recipe-reviewer >> role:tab "Subbot"') then
		app:click('#settings-preset-role-model-my-recipe-reviewer >> role:tab "Subbot"')
		app:frames(10)
	end
	app:click('#settings-preset-role-model-my-recipe-reviewer >> role:option ~"reviewer"')
	app:frames(20)
	app:click("#settings-preset-save-my-recipe")
	app:frames(30)
	expect(asked(app, "presets.update")).to_be(true)
	-- The page reads back the saved row.
	local card = app:tree("#settings-preset-card-my-recipe")
	expect(card).to_contain("My edited recipe")
	expect(card).to_contain("claude-code/opus-4.5")
	expect(card).to_contain("pi/plan")
	expect(card).never.to_contain("pi/plan · Read-only")
	expect(card).to_contain("reviewer → s2")
	expect(app:error()).to_be(nil)
end)

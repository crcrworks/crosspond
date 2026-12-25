-- Settings' four concept sections (issue #642): Bot / Subbot / Workflow /
-- Preset. Each owns one kind of setting: Workflow lists only templates and
-- role names, Preset previews and copies a recipe onto a bot. On the shell in
-- ui/shell_fixture.luau with settings' host calls answered by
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

test("Settings lists the four concept sections in order, each naming what it owns", function()
	local app = open()
	for _, label in { "Bot", "Subbot", "Workflow", "Preset" } do
		expect(app:has(`{NAV} >> "{label}"`)).to_be(true)
	end
	-- Issue #690: they stand under Bots & Models, at the top of settings.
	local tree = app:tree(NAV)
	local function at(label: string): number
		return (tree:find(`"{label}"`, 1, true)) or 0
	end
	expect(at("Bots & Models") > 0).to_be(true)
	expect(at("Bots & Models") < at("Providers")).to_be(true)
	expect(at("Providers") < at("Bot")).to_be(true)
	expect(at("Preset") < at("Personal")).to_be(true)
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

test("Preset previews before applying, then applies the chosen bot, and duplicates a copy", function()
	local app = open("Preset")
	expect(app:tree(PAGE)).to_contain("Development")
	expect(app:tree(PAGE)).to_contain("My recipe")
	-- A bundled preset cannot be edited directly, but can be duplicated.
	expect(app:has("#settings-preset-delete-development")).to_be(false)
	app:click("#settings-preset-duplicate-development")
	app:frames(20)
	expect(asked(app, "presets.duplicate")).to_be(true)

	-- Pick a bot: the preview is read first and its changes show.
	app:click("#settings-preset-bot-development >> role:button")
	app:frames(20)
	app:click('#settings-preset-bot-development >> role:menuitem "Sora"')
	app:frames(30)
	expect(asked(app, "presets.preview_apply")).to_be(true)
	expect(app:tree("#settings-preset-changes-development")).to_contain("Role implementer")
	expect(app:tree("#settings-preset-changes-development")).to_contain("Changed")
	expect(asked(app, "presets.apply")).to_be(false)
	-- Apply writes the previewed bot.
	app:click("#settings-preset-apply-development")
	app:frames(20)
	expect(asked(app, "presets.apply")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a custom preset's declared items are editable with pickers, and save through presets.update", function()
	local app = open("Preset")
	app:resize(1200, 2200)
	app:frames(20)
	-- The bundled Development preset stays read-only: no editor, only Duplicate.
	expect(app:has("#settings-preset-editor-development")).to_be(false)
	expect(app:has("#settings-preset-model-development")).to_be(false)
	expect(app:has("#settings-preset-save-development")).to_be(false)
	-- A duplicate is a custom preset and gets the editor right away.
	app:click("#settings-preset-duplicate-development")
	app:frames(30)
	expect(asked(app, "presets.duplicate")).to_be(true)
	expect(app:has("#settings-preset-editor-development-copy")).to_be(true)
	expect(app:has("#settings-preset-model-development-copy")).to_be(true)

	-- The editable fixture copy has all three declared-item controls.
	expect(app:has("#settings-preset-model-my-recipe >> role:button")).to_be(true)
	expect(app:has("#settings-preset-threads-model-my-recipe >> role:button")).to_be(true)
	expect(app:has("#settings-preset-role-subbot-my-recipe-implementer >> role:button")).to_be(true)
	expect(app:has("#settings-preset-role-model-my-recipe-implementer >> role:button")).to_be(true)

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
	-- Threads: read-only off (the model stays declared).
	app:click("#settings-preset-threads-readonly-my-recipe >> role:switch")
	app:frames(10)
	-- Workflow roles: give reviewer a subbot.
	app:click("#settings-preset-role-subbot-my-recipe-reviewer >> role:button")
	app:frames(20)
	app:click('#settings-preset-role-subbot-my-recipe-reviewer >> role:menuitem "reviewer"')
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

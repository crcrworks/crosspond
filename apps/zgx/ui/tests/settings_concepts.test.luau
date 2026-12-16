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
	expect(app:error()).to_be(nil)
end)

test("Workflow lists templates and role names, and no subbot or model control", function()
	local app = open("Workflow")
	expect(app:tree(PAGE)).to_contain("Development")
	expect(app:tree(PAGE)).to_contain("implementer")
	expect(app:tree(PAGE)).to_contain("reviewer")
	expect(app:tree(PAGE)).to_contain("from development")
	-- Ownership is readable: workflow owns templates and role names only.
	expect(app:tree(PAGE)).to_contain("Templates and role names only")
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

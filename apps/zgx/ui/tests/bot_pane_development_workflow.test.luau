-- A bot's development workflow switch (issue #999): the shared bot detail
-- card carries a Workflows group whose switch writes `SetBotDevelopmentWorkflow`
-- and follows the bot's row. Turning it off hides the template from this bot's
-- task starts and template list; the seeded files stay in its home.
--
-- On ui/bot_pane_fixture.luau: Ada offers development by default, and
-- `test.bot_pane_no_development` turns it off on her row.

local function open(command: string?): any
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2000)
	app:frames(30)
	if command then
		app:command(command)
		app:frames(20)
	end
	app:click("#panel-bot-info-gear")
	app:frames(30)
	return app
end

local function calls(app: any): string
	return (app:state("test_bot_pane_calls") :: any) or ""
end

local function checked(app: any, row: string): boolean
	local tree = app:tree(row) or ""
	return tree:find("unchecked", 1, true) == nil and tree:find("checked", 1, true) ~= nil
end

test("a bot's development workflow switch writes SetBotDevelopmentWorkflow and follows the row", function()
	local app = open()
	expect(app:has("#panel-bot-info-group-workflows")).to_be(true)
	expect(app:has('#panel-bot-info-group-workflows >> ~"Development on"')).to_be(true)
	app:click("#panel-bot-info-group-workflows")
	app:frames(30)
	expect(checked(app, "#panel-bot-info-development-workflow")).to_be(true)

	app:click("#panel-bot-info-development-workflow >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("development_workflow:Ada:false")
	expect(checked(app, "#panel-bot-info-development-workflow")).to_be(false)

	app:click("#panel-bot-info-development-workflow >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("development_workflow:Ada:true")
	expect(checked(app, "#panel-bot-info-development-workflow")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot with the development workflow off says so and can turn it back on", function()
	local app = open("test.bot_pane_no_development")
	expect(app:has('#panel-bot-info-group-workflows >> ~"Development off"')).to_be(true)
	app:click("#panel-bot-info-group-workflows")
	app:frames(30)
	expect(checked(app, "#panel-bot-info-development-workflow")).to_be(false)
	app:click("#panel-bot-info-development-workflow >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("development_workflow:Ada:true")
	expect(checked(app, "#panel-bot-info-development-workflow")).to_be(true)
	expect(app:error()).to_be(nil)
end)

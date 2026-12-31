-- A bot's per-bot MCP server attachments and optional zeron tool profile
-- (issue #659, #676): the Settings pane's MCP group replaces the read-only
-- global list with switches on `Bot.mcpServers`, and the Zeron tools group
-- toggles `plugins`/`templates`/`themes` on `Bot.tool_profile`.
--
-- On ui/bot_pane_fixture.luau: `test.bot_pane_mcp_tools` gives Ada three
-- managed servers, `linear` attached plus an unlisted `plugin-git` id that a
-- toggle must carry through, `supabase` needing attention, and the `themes`
-- category enabled on the default profile.

local function open(command: string): any
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2600)
	app:frames(30)
	app:command(command)
	app:frames(20)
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

test("a bot's MCP servers are attached per bot, carrying unlisted ids through", function()
	local app = open("test.bot_pane_mcp_tools")
	expect(app:has("#panel-bot-info-group-mcp")).to_be(true)
	-- Groups start closed (issue #740): open the one under test.
	app:click("#panel-bot-info-group-mcp")
	app:frames(30)
	expect(app:has("#panel-bot-info-mcp-linear")).to_be(true)
	expect(app:has("#panel-bot-info-mcp-notion")).to_be(true)
	expect(checked(app, "#panel-bot-info-mcp-linear")).to_be(true)
	expect(checked(app, "#panel-bot-info-mcp-notion")).to_be(false)
	expect(app:tree("#panel-bot-info-mcp-notion")).to_contain("Off")

	app:click("#panel-bot-info-mcp-notion >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("mcp_servers:Ada:linear+plugin-git+notion")
	expect(checked(app, "#panel-bot-info-mcp-notion")).to_be(true)

	app:click("#panel-bot-info-mcp-linear >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("mcp_servers:Ada:plugin-git+notion")
	expect(checked(app, "#panel-bot-info-mcp-linear")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a Needs attention MCP server's gear opens the MCP settings", function()
	local app = open("test.bot_pane_mcp_tools")
	app:click("#panel-bot-info-group-mcp")
	app:frames(30)
	expect(app:tree("#panel-bot-info-mcp-supabase")).to_contain("Needs attention")
	expect(app:has("#panel-bot-info-mcp-supabase-settings")).to_be(true)
	expect(app:has("#panel-bot-info-mcp-linear-settings")).to_be(false)
	expect(app:has("#panel-bot-info-mcp-notion-settings")).to_be(false)

	app:click("#panel-bot-info-mcp-supabase-settings")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/mcp")
	expect(app:error()).to_be(nil)
end)

test("a bot's zeron tool categories are toggled on its profile", function()
	local app = open("test.bot_pane_mcp_tools")
	expect(app:has("#panel-bot-info-group-tools")).to_be(true)
	app:click("#panel-bot-info-group-tools")
	app:frames(30)
	expect(checked(app, "#panel-bot-info-tool-plugins")).to_be(false)
	expect(checked(app, "#panel-bot-info-tool-templates")).to_be(false)
	expect(checked(app, "#panel-bot-info-tool-themes")).to_be(true)

	app:click("#panel-bot-info-tool-plugins >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("tool_profile:Ada:categories=plugins+themes")
	expect(checked(app, "#panel-bot-info-tool-plugins")).to_be(true)

	app:click("#panel-bot-info-tool-templates >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("tool_profile:Ada:profile=full")
	expect(checked(app, "#panel-bot-info-tool-templates")).to_be(true)

	app:click("#panel-bot-info-tool-themes >> role:switch")
	app:frames(20)
	expect(calls(app)).to_contain("tool_profile:Ada:categories=plugins+templates")
	expect(checked(app, "#panel-bot-info-tool-themes")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the Settings bot keeps the full zeron tool profile read-only", function()
	local app = open("test.bot_pane_settings_bot")
	expect(app:has("#panel-bot-info-group-tools")).to_be(true)
	app:click("#panel-bot-info-group-tools")
	app:frames(30)
	expect(app:tree("#panel-bot-info-group-tools-body")).to_contain("Settings always keeps the full zeron tool profile")
	for _, category in { "plugins", "templates", "themes" } do
		expect(checked(app, `#panel-bot-info-tool-{category}`)).to_be(true)
	end
	app:click("#panel-bot-info-tool-plugins >> role:switch")
	app:frames(20)
	expect(calls(app)).never.to_contain("tool_profile:settings")
	expect(checked(app, "#panel-bot-info-tool-plugins")).to_be(true)
	expect(app:error()).to_be(nil)
end)

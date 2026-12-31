-- The command palette's session rows (issue #1089): a session's second line
-- leaves out the device or remote name it runs on, and a bot's chat wears
-- the bot's own seeded avatar in its leading slot and beside the bot's name
-- on its second line (as the sidebar does), so which bot it is reads at a
-- glance. On ui/shell_fixture.luau.

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:frames(30)
	return app
end

local function option(app: any, label: string): string
	local tree = app:tree(`#palette-list >> role:option "{label}"`)
	expect(tree).never.to_be_nil()
	return tree
end

test("Command palette sessions: a session row leaves out the device or remote name", function()
	local app = open()
	app:command("shell.palette")
	app:frames(20)
	-- The scope tabs are the same: All, Sessions, Commands, Files, Settings.
	for _, name in { "All", "Sessions", "Commands", "Files", "Settings" } do
		expect(app:has(`#shell-palette >> role:button "{name}"`)).to_be(true)
	end
	app:type("#palette-search", "Fix the build")
	app:frames(30)
	local row = option(app, "Fix the build")
	expect(row).never.to_contain("MacBook Pro")
	expect(row).to_contain("Atlas")
	expect(row).to_contain("fix/build")
	expect(app:error()).to_be(nil)
end)

test("Command palette sessions: a bot chat wears its own avatar and names its bot, found by that name", function()
	local app = open()
	app:command("shell.palette")
	app:frames(20)
	app:type("#palette-search", "Umi")
	app:frames(30)
	local row = option(app, "Wiki articles")
	expect(row:find('"Umi"', 1, true) ~= nil).to_be(true)
	expect(row).never.to_contain("MacBook Pro")
	-- Both the leading slot and the bot name on the second line carry the
	-- bot's seeded avatar, not the generic robot icon or harness mark.
	expect(app:count('#palette-list >> role:option "Wiki articles" >> .palette-bot-avatar')).to_be(2)
	expect(row:find(" img %-?%d+,%-?%d+ 16x16")).to_be(nil)
	expect(row:find(" img %-?%d+,%-?%d+ 14x14")).to_be(nil)
	expect(app:error()).to_be(nil)
end)

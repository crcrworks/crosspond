-- The bot sidepane's archive (issue #164): the All threads row pushes the
-- archive inside the same pane, as the gear does its settings, and its back
-- row is one control — the chevron and the name are both ways back. The same
-- whole-row back control is the existing Settings and task-detail rows'.
--
-- On ui/bot_pane_fixture.luau (a bot's conversation and its pane, its
-- threads seeded as the engine lists them).

-- The kinds of tab a conversation's panel holds ("subagent,files"): the
-- archive nested in the pane opens none of its own.
local function tab_kinds(app: any, chat: string): string
	local s = ((app:state("panel_sessions") :: any) or {})[`chat:{chat}`]
	local out: { string } = {}
	for _, t in (if s then s.tabs else {}) do
		table.insert(out, t.kind)
	end
	return table.concat(out, ",")
end

test("All threads opens the archive inside the pane, with its back row", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-archive")
	app:frames(30)
	-- The archive is the pane's nested view, not a tab of its own.
	expect(app:has("#panel-bot-info-archive-view")).to_be(true)
	expect(tab_kinds(app, "z1")).to_be("")
	-- Its back row: the chevron and the archive's name.
	expect(app:has("#panel-bot-info-archive-back")).to_be(true)
	expect(app:has('#panel-bot-info-archive-back-label >> ~"All threads"')).to_be(true)
	-- Every thread it started, the settled one with them.
	expect(app:has("#bot-thread-bt1")).to_be(true)
	expect(app:has("#bot-thread-bt2")).to_be(true)
	expect(app:has("#bot-thread-bt3")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the archive's name is a way back, as its chevron is", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-archive")
	app:frames(30)
	app:click("#panel-bot-info-archive-back-label")
	app:frames(30)
	expect(app:has("#panel-bot-info-ops")).to_be(true)
	expect(app:has("#panel-bot-info-archive-view")).to_be(false)
	expect(app:has("#panel-bot-info")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the archive's chevron goes back to the bot at work", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-archive")
	app:frames(30)
	app:click("#panel-bot-info-archive-back-icon")
	app:frames(30)
	expect(app:has("#panel-bot-info-ops")).to_be(true)
	expect(app:has("#panel-bot-info-archive-view")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("an archive row still opens its child chat", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-archive")
	app:frames(30)
	app:click("#bot-thread-bt1")
	app:frames(30)
	-- The lane opened: the child's chat watched as a tab of that conversation.
	expect(app:state("test_bot_pane_calls")).to_contain("open_lane:k9")
	expect(tab_kinds(app, "z1")).to_be("subagent")
	expect(app:error()).to_be(nil)
end)

test("the settings back row's name is a way back too", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-settings")).to_be(true)
	app:click("#panel-bot-info-back-label")
	app:frames(30)
	expect(app:has("#panel-bot-info-ops")).to_be(true)
	expect(app:has("#panel-bot-info-settings")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the task detail's back row is one control, its name included", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task")).to_be(true)
	app:click("#panel-bot-info-task-back-label")
	app:frames(30)
	expect(app:has("#panel-bot-info-ops")).to_be(true)
	expect(app:has("#panel-bot-info-task")).to_be(false)
	expect(app:error()).to_be(nil)
end)

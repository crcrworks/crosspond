-- The sidebar's Bots / Chats tabs (issue #748): one side shows at a time, in
-- the full height between the tabs and the foot; the inactive tab carries the
-- other side's unread count and most pressing state; Bots also shows its
-- unread count while active (issue #947); no bots means no tabs; selecting a
-- chat from elsewhere brings its side's tab forward.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function with_bots(): any
	local app = open()
	app:command("fixture.bot_chats")
	app:frames(30)
	return app
end

local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

local function hidden(app: any, target: string): boolean
	local line = string.match(app:tree(target), "^[^\n]+") or ""
	return string.find(line, " hidden", 1, true) ~= nil
end

local function chosen(app: any, name: string): boolean
	local tree = app:tree(`#sidebar-tabs >> role:radio "{name}"`)
	return tree ~= "" and string.find(tree, "checked", 1, true) ~= nil and string.find(tree, "unchecked", 1, true) == nil
end

test("the sidebar tabs: one side at a time, in the sidebar's height", function()
	local app = open()
	-- (No bots: the ordinary chat list alone, no empty Bots tab.)
	expect(app:has("#sidebar-tabs")).to_be(false)
	expect(app:has(`{SIDE} >> #sidebar >> role:button "Fix the build"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: with bots, Bots is the default and Chats is one click away", function()
	local app = with_bots()
	expect(app:has("#sidebar-tabs")).to_be(true)
	-- (Bots by default: the bot rows show, the chat list does not.)
	expect(app:has('#sidebar-tabs >> role:radio "Bots"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Chats"')).to_be(true)
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Umi"`)).to_be(true)
	expect(hidden(app, `{SIDE} >> #sidebar`)).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "checked"')).to_be(false)
	-- (Clicking Chats swaps the list.)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(30)
	expect(app:has(`{SIDE} >> #sidebar >> role:button "Fix the build"`)).to_be(true)
	expect(hidden(app, `{SIDE} >> #sidebar-bots`)).to_be(true)
	-- (The active list runs from under the tabs to the foot's top, and the
	-- bot list did too: no shared column squeezing either.)
	local tabs = box(app, "#sidebar-tabs")
	local list = box(app, `{SIDE} >> #sidebar`)
	local foot = box(app, `{SIDE} >> #sidebar-foot`)
	expect(list.y >= tabs.y + tabs.h).to_be(true)
	expect(list.h > tabs.y + tabs.h + 0 and list.y + list.h <= foot.y).to_be(true)
	expect(list.h > 600).to_be(true)
	app:click('#sidebar-tabs >> role:radio "Bots"')
	app:frames(30)
	local scroll = box(app, "#sidebar-bots-scroll")
	expect(scroll.h > 300).to_be(true)
	expect(scroll.y + scroll.h <= foot.y).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: unread badges and the inactive tab's most pressing state", function()
	local app = with_bots()
	-- (Ordinary chats: Fix the build works, Ship the release asks for input,
	-- so Chats' dot is the more pressing input.)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> role:group "Awaiting Input"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> role:group "Working"')).to_be(false)
	-- (Bots is active: its state dot is not repeated, but its unread count is
	-- shown even while active — Wiki articles' 2 unread, issue #947.)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "Awaiting Input"')).to_be(false)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "2 unread messages" >> "2"')).to_be(true)
	-- (Unread messages add up on the inactive side, and Bots' own total shows
	-- while it is active too.)
	app:command("fixture.unread")
	app:frames(30)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> "3 unread messages" >> "3"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "122 unread messages" >> "99+"')).to_be(true)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(30)
	-- (Now Chats is active; the bot side's asking state and both bots' unread
	-- messages (Sora's 120 and Wiki's 2) are on the Bots tab, past 99 as 99+.)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> role:group "Awaiting Input"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "122 unread messages" >> "99+"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> "Awaiting Input"')).to_be(false)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> "3 unread messages"')).to_be(false)
	-- (Back on Bots: its unread count stays visible while its state dot does
	-- not, and the inactive Chats side shows both again.)
	app:click('#sidebar-tabs >> role:radio "Bots"')
	app:frames(30)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "122 unread messages" >> "99+"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> "Awaiting Input"')).to_be(false)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> "3 unread messages" >> "3"')).to_be(true)
	expect(app:has('#sidebar-tabs >> role:radio "Chats" >> role:group "Awaiting Input"')).to_be(true)
	-- (Buttons in the chat list still select and focus normally.)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(30)
	app:click(`{SIDE} >> #sidebar >> role:button "Write the docs"`)
	app:frames(30)
	expect(app:state("shell_selected")).to_be("a2")
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: a bot's badge follows its most pressing state, and counts running threads", function()
	local app = open()
	app:command("fixture.bot_rows")
	app:frames(30)
	-- (Read from the Chats side, so Bots is the inactive tab with its badge.)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(30)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> role:group "Working"')).to_be(true)
	app:command("fixture.sora_failed")
	app:frames(30)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> role:group "Failed"')).to_be(true)
	app:command("fixture.sora_approval")
	app:frames(30)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> role:group "Pending Approval"')).to_be(true)
	-- (Its own state at rest but three threads running: still working.)
	app:command("fixture.sora_resting_threads")
	app:frames(30)
	expect(app:has('#sidebar-tabs >> role:radio "Bots" >> role:group "Working"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: opening a chat from elsewhere brings its side forward", function()
	local app = with_bots()
	-- (A bot's chat selected by route, as search or a deep link opens it.)
	app:set_state("shell_selected", "bot-umi")
	app:frames(30)
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Umi"`)).to_be(true)
	-- (An ordinary chat opens the Chats side.)
	app:set_state("shell_selected", "a2")
	app:frames(30)
	expect(app:has(`{SIDE} >> #sidebar >> role:button "Write the docs"`)).to_be(true)
	expect(hidden(app, `{SIDE} >> #sidebar-bots`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: re-clicking the open bot chat does not pin Bots for the next chat", function()
	local app = with_bots()
	app:click("#bot-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	-- Clicking the same already-selected bot chat again: no selection change,
	-- and no pending state that could outlive the click.
	app:click("#bot-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	-- Then an ordinary chat selected from elsewhere switches to Chats, not
	-- back to Bots.
	app:set_state("shell_selected", "a2")
	app:frames(30)
	expect(app:has(`{SIDE} >> #sidebar >> role:button "Write the docs"`)).to_be(true)
	expect(hidden(app, `{SIDE} >> #sidebar-bots`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: re-selecting the chat open leaves a hand-picked tab alone", function()
	local app = with_bots()
	app:set_state("shell_selected", "a2")
	app:frames(30)
	expect(chosen(app, "Chats")).to_be(true)
	-- (The person looks at Bots; selecting the same chat again from elsewhere
	-- does not pull the tab back — only a new selection moves it.)
	app:click('#sidebar-tabs >> role:radio "Bots"')
	app:frames(20)
	expect(chosen(app, "Bots")).to_be(true)
	app:set_state("shell_selected", "a2")
	app:frames(30)
	expect(chosen(app, "Bots")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the sidebar tabs: a reload keeps the tab chosen, even with a chat open", function()
	local app = mount("sidebar_tabs_fixture.luau")
	app:resize(500, 700)
	app:frames(30)
	-- (Saved Chats tab with a bot's chat selected: the first build does not
	-- overwrite the saved tab.)
	expect(chosen(app, "Chats")).to_be(true)
	expect(hidden(app, "#sidebar")).to_be(false)
	-- (Chosen Bots, then rebuilt as a reload: still Bots.)
	app:click('#sidebar-tabs >> role:radio "Bots"')
	app:frames(20)
	expect(chosen(app, "Bots")).to_be(true)
	app:set_state("test_tabs_generation", 2)
	app:frames(30)
	expect(chosen(app, "Bots")).to_be(true)
	-- (Chosen Chats, then rebuilt while the bot's chat is still selected: still
	-- Chats, the saved choice winning over the initial selection.)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(20)
	app:set_state("test_tabs_generation", 3)
	app:frames(30)
	expect(chosen(app, "Chats")).to_be(true)
	-- (A new selection after the rebuild still brings its own side forward.)
	app:click('#sidebar-tabs >> role:radio "Bots"')
	app:frames(20)
	app:set_state("test_tabs_selected", "a1")
	app:frames(30)
	expect(chosen(app, "Chats")).to_be(true)
	expect(app:error()).to_be(nil)
end)

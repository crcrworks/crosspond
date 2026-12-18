-- A bot's chat rows take the same sidebar behaviours a regular session row
-- does (issue #743), except Pin / Move to (issue #742): drag to a session tab
-- or a split pane, inline rename on a double click, Shift-click picking out
-- several with their shared menu, the hover card, no idle time in the corner
-- (issue #761; Sleep's countdown / Woke's alarm still stand), and the open
-- highlight while in the split. On ui/shell_fixture.luau.

local SIDE = "#shell-sidebar"
local ACTIVITY = "screens/shell/activity.luau::shell_sidebar_activity"
local CHAT = "#bot-chat-bot-umi-2"
local WIKI = `{SIDE} >> role:button "Wiki articles"`

local function open(activity: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:frames(30)
	if activity then
		app:set_state(ACTIVITY, true)
		app:frames(40)
	end
	return app
end

-- A node's box, from its tree line: x, y, w, h.
local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

local function settle(app: any)
	app:wait("#never-shown", { timeout_ms = 300 })
	app:frames(5)
end

local function said(app: any): string
	return (app:state("calls") :: any) or ""
end

local function tab(app: any, name: string)
	app:click(`#sidebar-tabs >> role:radio "{name}"`)
	app:frames(30)
end

test("bot chat parity: idle corner shows no time, and Sleep counts down while Woke wears the alarm", function()
	local app = open(false)
	-- An idle chat's corner says nothing for when it moved (issue #761), as
	-- a session row's does not.
	expect(app:tree(CHAT):find('"now"', 1, true) == nil).to_be(true)
	-- The shared menu's Sleep works on a bot chat row (Activity on).
	app:set_state(ACTIVITY, true)
	app:frames(40)
	app:right_click(CHAT)
	settle(app)
	app:hover('role:menuitem "Sleep"')
	settle(app)
	expect(app:has('~"In 1 hour"')).to_be(true)
	app:click('~"In 1 hour"')
	settle(app)
	-- Asleep, its corner counts down to when it wakes ("1h", or "60m" once
	-- the hour has started running down).
	local asleep = app:tree(CHAT)
	expect(asleep:find('text "1h"', 1, true) ~= nil or asleep:find('text "60m"', 1, true) ~= nil).to_be(true)
	-- Awake again from the menu: Wake.
	app:right_click(CHAT)
	settle(app)
	app:click('role:menuitem "Wake"')
	settle(app)
	expect(app:tree(CHAT):find('"now"', 1, true) == nil).to_be(true)
	-- Put to sleep and woken by the engine's state (the fixture's commands):
	-- asleep counts down, woke shows the alarm.
	app:command("sleep_bot_umi")
	app:frames(30)
	expect(app:tree(CHAT):find('"3h"', 1, true) ~= nil).to_be(true)
	app:command("woke_bot_umi")
	app:frames(30)
	expect(app:tree(CHAT):find("Woke from sleep", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("bot chat parity: double-click renames in the row, Enter committing and Escape cancelling", function()
	local app = open(false)
	app:double_click(CHAT)
	app:frames(20)
	local field = `{CHAT} >> role:textbox "Session name"`
	expect(app:has(field)).to_be(true)
	app:fill(field, "Wiki notes")
	app:frames(5)
	app:key("Enter")
	app:frames(20)
	expect(said(app)).to_contain("rename:bot-umi-2:Wiki notes")
	expect(app:has(field)).to_be(false)
	expect(app:has(`{SIDE} >> role:button "Wiki notes"`)).to_be(true)
	-- Escape: the old name stays.
	app:double_click(CHAT)
	app:frames(20)
	expect(app:has(field)).to_be(true)
	app:fill(field, "Nope")
	app:frames(5)
	app:key("Escape")
	app:frames(20)
	expect(app:has(field)).to_be(false)
	expect(said(app)).never.to_contain("rename:bot-umi-2:Nope")
	expect(app:has(`{SIDE} >> role:button "Wiki notes"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("bot chat parity: Shift-picked chats open their shared menu, and a plain click lets them go", function()
	local app = open(false)
	-- Pick two bot chats (the same shared state a Shift-click sets).
	app:set_state("shell_sidebar_marked", { ["bot-umi"] = true, ["bot-umi-2"] = true })
	app:frames(20)
	app:right_click(CHAT)
	app:wait('role:menuitem "Delete…"', { timeout_ms = 5000 })
	settle(app)
	-- Several picked: theirs, without the one-session entries.
	expect(app:has('role:menuitem "Rename"')).to_be(false)
	expect(app:has('role:menuitem "Copy"')).to_be(false)
	expect(app:has('role:menuitem "Archive"')).to_be(true)
	app:click('role:menuitem "Delete…"')
	local dialog = 'role:dialog "Delete 2 sessions?"'
	expect(app:wait(dialog, { timeout_ms = 5000 })).to_be(true)
	app:key("Escape")
	app:frames(20)
	-- Right-clicking another chat not picked lets them go and opens its own
	-- (the person's own chats are on the Chats tab).
	app:set_state("shell_sidebar_marked", { ["bot-umi"] = true, ["bot-umi-2"] = true })
	app:frames(20)
	tab(app, "Chats")
	app:right_click(`{SIDE} >> role:button "Fix the build"`)
	settle(app)
	expect(app:has('role:menuitem "Rename"')).to_be(true)
	app:key("Escape")
	settle(app)
	local marked = app:state("shell_sidebar_marked") or {}
	expect(next(marked)).to_be(nil)
	-- A plain click on a bot chat opens it and lets any marking go.
	app:set_state("shell_sidebar_marked", { ["bot-umi-2"] = true })
	app:frames(20)
	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(20)
	expect(next(app:state("shell_sidebar_marked") or {})).to_be(nil)
	expect(app:error()).to_be(nil)
end)

test("bot chat parity: resting on a bot chat shows the shared hover card, and a press puts it away", function()
	local app = open(false)
	app:hover(CHAT)
	expect(app:wait('.session-card >> "Wiki articles"', { timeout_ms = 3000 })).to_be(true)
	expect(app:has('.session-card >> "Atlas"')).to_be(true)
	expect(app:has('.session-card >> "MacBook Pro"')).to_be(true)
	app:click(CHAT)
	app:frames(20)
	expect(app:has(".session-card")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("bot chat parity: a bot chat drags to a session tab and a split pane, without taking a place in the list", function()
	local app = open(false)
	tab(app, "Chats")
	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("a1")
	-- Onto the tab: it joins the tab as a second pane, focused.
	tab(app, "Bots")
	app:drag(CHAT, "#session-tab-a1")
	app:frames(50)
	expect(app:has("#split-pane-bot-umi-2")).to_be(true)
	expect(app:has("#split-pane-a1")).to_be(true)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2")
	expect(app:state("split.dragging")).to_be(false)
	-- Dropped away from the bots, it takes no place in the ordinary list
	-- (Pin and Move to are deferred, issue #742): its row stays under its bot.
	app:drag(CHAT, `{SIDE} >> #sidebar-foot`)
	app:frames(40)
	expect(app:has(CHAT)).to_be(true)
	expect(next(((app:state("shell_places") :: any) or {}).pinned or {})).to_be(nil)
	expect(app:error()).to_be(nil)
end)

test("bot chat parity: a bot chat drags onto a split pane's edge and joins that split", function()
	local app = open(false)
	tab(app, "Chats")
	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(20)
	app:set_state("inset_split_trees", { { kind = "row", children = { { kind = "leaf", id = "a1" }, { kind = "leaf", id = "a2" } } } })
	app:frames(40)
	expect(app:has("#split-pane-a2")).to_be(true)
	tab(app, "Bots")
	app:drag(CHAT, "#split-pane-a2 >> #transcript-rail")
	app:frames(50)
	expect(app:has("#split-pane-bot-umi-2")).to_be(true)
	expect(app:state("split.dragging")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("bot chat parity: in the split, the bot chat row reads as open", function()
	local app = open(false)
	tab(app, "Chats")
	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(20)
	app:set_state("inset_split_trees", { { kind = "row", children = { { kind = "leaf", id = "a1" }, { kind = "leaf", id = "bot-umi-2" } } } })
	app:frames(40)
	tab(app, "Bots")
	-- The split is showing the bot chat: its row is marked open without the
	-- route's own selection being it.
	expect(app:has("#split-pane-bot-umi-2")).to_be(true)
	expect(app:has(CHAT)).to_be(true)
	expect(table.find((app:state("split.grouped") :: any) or {}, "bot-umi-2") ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

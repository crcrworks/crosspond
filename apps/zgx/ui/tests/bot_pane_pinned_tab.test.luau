-- A bot's pane keeps its own tab, pinned first in the strip (issue #439):
-- the bot's avatar alone, never a name, never closable, and the pane falls
-- back to it when the last ordinary tab closes rather than shutting.
--
-- On ui/bot_pane_fixture.luau (Ada's conversation `z1`, an ordinary chat
-- `s2` beside it).

local function open(): any
	local app = mount("bot_pane_fixture.luau")
	app:resize(900, 700)
	app:frames(30)
	return app
end

local function panel_tabs(app: any): { any }
	return (((app:state("panel_sessions") :: any) or {})["chat:z1"] or { tabs = {} }).tabs
end

-- A box from the test tree's first line under `target`: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a bot's pane carries its own tab, first in the strip, the avatar alone", function()
	local app = open()
	-- The strip is there with no ordinary tab open: the bot's tab is what it
	-- holds.
	expect(app:has("#panel-strip")).to_be(true)
	expect(app:has("#panel-bot-tab")).to_be(true)
	-- The avatar alone: no name in the tab's words (its label, for assistive
	-- technology, is the bot's name).
	expect(app:tree("#panel-bot-tab")).never.to_contain("~\"Ada\"")
	expect(app:has('#panel-strip >> role:tab "Ada"')).to_be(true)
	-- It has no × to close it with, and a right click offers no Close.
	expect(app:has('#panel-bot-tab >> role:button "Close Tab"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the bot's tab stands at the strip's start, before the conversation's other tabs", function()
	local app = open()
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	expect(#panel_tabs(app)).to_be(1)
	app:click('#panel-strip >> role:tab "Bot threads"')
	app:frames(20)
	local bx, _, bw = bounds(app, "#panel-bot-tab")
	local tx = bounds(app, '#panel-strip >> role:tab "Bot threads"')
	expect(bx <= tx).to_be(true)
	-- Small: an icon's square, not a tab as wide as its title.
	expect(bw <= 32).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("closing the last ordinary tab shows the bot's tab, not a shut pane", function()
	local app = open()
	-- (Settings → General's "Close the panel with its last tab", on: the
	-- panel would shut on an ordinary chat.)
	app:set_state("settings_close_panel_with_last_tab", true)
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	expect(#panel_tabs(app)).to_be(1)
	app:click('#panel-strip >> role:tab "Bot threads"')
	app:key("cmd+w")
	app:frames(40)
	-- No tab left, and the pane still stands: on the bot's own surface.
	expect(#panel_tabs(app)).to_be(0)
	expect(app:has("#panel-bot-tab")).to_be(true)
	expect(app:has("#panel-bot-info")).to_be(true)
	expect(app:has("#panel-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("an ordinary chat has no pinned tab", function()
	local app = open()
	app:command("test.bot_pane_s2")
	app:frames(30)
	expect(app:has("#panel-bot-tab")).to_be(false)
	expect(app:error()).to_be(nil)
end)

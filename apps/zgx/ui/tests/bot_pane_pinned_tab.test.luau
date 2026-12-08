-- A bot's pane keeps its own tab, pinned first in the strip (issue #439):
-- the bot's avatar alone, never a name, never closable, and the pane falls
-- back to it when the last ordinary tab closes rather than shutting.
--
-- On ui/bot_pane_fixture.luau (Ada's conversation `z1`, an ordinary chat
-- `s2` beside it).
--
-- Two of these guards are written to be able to fail, which takes some care:
-- a tab's own `label` (its name, for assistive technology) appears in the
-- tree on the same line as the tab, so `~"Ada"` under it is true however the
-- tab is drawn, and a check that merely says `#panel-empty` is absent passes
-- on a fixture whose panel cannot shut at all. So the avatar-only check asks
-- that no text node at all stands under the chip, and the fallback check
-- reads what the panel asked the shell (`on_last_closed`), which is the line
-- that would shut it.

local function open(): any
	local app = mount("bot_pane_fixture.luau")
	app:resize(900, 700)
	app:frames(30)
	return app
end

local function panel_tabs(app: any, chat: string): { any }
	return (((app:state("panel_sessions") :: any) or {})[`chat:{chat}`] or { tabs = {} }).tabs
end

local function last_closed(app: any): string
	return app:state("test_bot_pane_last_closed") or ""
end

-- A box from the test tree's first line under `target`: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a bot's quick actions open Browser, Terminal, Files, and Desktop tabs", function()
	local app = open()
	local actions = app:tree("#panel-bot-info-actions")
	for _, label in { "Browser", "Terminal", "Files", "Desktop" } do
		expect(actions).to_contain(label)
	end
	expect(app:has('#panel-bot-info-actions >> role:button "Desktop"')).to_be(true)
	app:click('#panel-bot-info-actions >> role:button "Desktop"')
	app:frames(30)
	expect(app:has('#panel-strip >> role:tab "Desktop"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's pane carries its own tab, first in the strip, the avatar alone", function()
	local app = open()
	-- The strip is there with no ordinary tab open: the bot's tab is what it
	-- holds.
	expect(app:has("#panel-strip")).to_be(true)
	expect(app:has("#panel-bot-tab")).to_be(true)
	-- The avatar alone: nothing drawn inside the chip but its icon. (Its name
	-- is the chip's own label, which reads on the chip's line, not under it —
	-- so a name the chip *drew* would be a text node here, and nothing else
	-- would be.)
	expect(app:has("#panel-bot-tab >> role:text")).to_be(false)
	expect(app:has("#panel-bot-tab >> role:button")).to_be(false)
	-- It is a tab of the strip, named for assistive technology.
	expect(app:has('#panel-strip >> role:tab "Ada"')).to_be(true)
	-- It has no × to close it with.
	expect(app:has('#panel-bot-tab >> role:button "Close Tab"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the bot's tab stands at the strip's start, before the conversation's other tabs", function()
	local app = open()
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	expect(#panel_tabs(app, "z1")).to_be(1)
	app:click('#panel-strip >> role:tab "Bot threads"')
	app:frames(20)
	local strip_x = bounds(app, "#panel-strip")
	local bx, _, bw = bounds(app, "#panel-bot-tab")
	local tx = bounds(app, '#panel-strip >> role:tab "Bot threads"')
	-- First: the chip stands just inside the strip's own left edge — not
	-- scrolled off it — and the ordinary tab comes after it. (A chip drawn
	-- among the tabs sits at that edge only while nothing is chosen, and once
	-- it scrolls it goes negative; reading it against the strip's edge catches
	-- both.)
	expect(bx >= strip_x).to_be(true)
	expect(bx - strip_x <= 12).to_be(true)
	expect(bx < tx).to_be(true)
	-- Small: an icon's square, not a tab as wide as its title.
	expect(bw <= 32).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the bot's tab never scrolls away, however many tabs the strip holds", function()
	local app = mount("bot_pane_fixture.luau")
	-- (Narrow enough that a few tabs overflow the strip, so it really scrolls.)
	app:resize(600, 700)
	app:frames(30)
	for _ = 1, 8 do
		app:command("test.bot_pane_open_tab")
		app:frames(12)
	end
	app:frames(30)
	local offset = (app:state("panel_strip_offset") :: any) or 0
	-- (The strip scrolled: the tabs run past it, which is what would carry a
	-- chip drawn among them out of view.)
	expect(offset > 0).to_be(true)
	local strip_x = bounds(app, "#panel-strip")
	local bx = bounds(app, "#panel-bot-tab")
	-- (Still just inside the strip's edge: not carried off it by the scroll.)
	expect(bx >= strip_x).to_be(true)
	expect(bx - strip_x <= 12).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("closing the last ordinary tab shows the bot's tab, not a shut pane", function()
	local app = open()
	-- (Settings → General's "Close the panel with its last tab", on: the
	-- panel would shut on an ordinary chat.)
	app:set_state("settings_close_panel_with_last_tab", true)
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	expect(#panel_tabs(app, "z1")).to_be(1)
	app:click('#panel-strip >> role:tab "Bot threads"')
	app:key("cmd+w")
	app:frames(40)
	-- No tab left, and the pane still stands: on the bot's own surface.
	expect(#panel_tabs(app, "z1")).to_be(0)
	expect(app:has("#panel-bot-tab")).to_be(true)
	expect(app:has("#panel-bot-info")).to_be(true)
	expect(app:has("#panel-empty")).to_be(false)
	-- And it never asked the shell to shut the panel: this is the line that
	-- would have, and the fixture notes every ask.
	expect(last_closed(app)).to_be("")
	expect(app:error()).to_be(nil)
end)

test("an ordinary chat's last tab still shuts the panel, and it has no pinned tab", function()
	local app = open()
	app:command("test.bot_pane_s2")
	app:frames(30)
	expect(app:has("#panel-bot-tab")).to_be(false)
	-- (The same way a bot's did, on a chat that is not a bot's: the shell is
	-- asked to shut the panel, so the guard above is not a fixture that never
	-- asks.)
	app:set_state("settings_close_panel_with_last_tab", true)
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	expect(#panel_tabs(app, "s2")).to_be(1)
	app:click('#panel-strip >> role:tab "Bot threads"')
	app:key("cmd+w")
	app:frames(40)
	expect(#panel_tabs(app, "s2")).to_be(0)
	expect(last_closed(app)).to_be("s2")
	expect(app:error()).to_be(nil)
end)

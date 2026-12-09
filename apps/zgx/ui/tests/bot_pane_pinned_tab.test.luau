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

-- The strip's "+" in a bot's pane opens the panel's new-tab page — the list
-- of what can open here, centred (issue #476) — and never the bot's own
-- surface, which is what "no tab in front" otherwise means there (ADR 0016)
-- and what the pinned tab already shows.
test("the + in a bot's pane opens the panel's new-tab page, not the bot's detail", function()
	local app = open()
	-- (The bot's surface first, as a bot's pane shows it with no tab open.)
	expect(app:has("#panel-bot-info")).to_be(true)
	expect(app:has("#panel-empty")).to_be(false)
	-- ("+" stands at the strip's end: after the tab opened here, as it does
	-- with none — a bot's pane is never a bare strip.)
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	expect(app:has('#panel-strip >> role:button "New Tab"')).to_be(true)
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(40)
	-- The page an ordinary chat's "+" opens: the list of what can open here.
	expect(app:has("#panel-empty")).to_be(true)
	expect(app:has("#panel-home-open")).to_be(true)
	expect(app:has("#panel-open-browser")).to_be(true)
	expect(app:has("#panel-open-terminal")).to_be(true)
	-- And not the bot's detail standing in its place.
	expect(app:has("#panel-bot-info")).to_be(false)
	-- The tab it stepped aside from is still open, not closed.
	expect(#panel_tabs(app, "z1")).to_be(1)
	expect(app:error()).to_be(nil)
end)

-- The page is live in a bot's pane, not a picture of one: a letter it has
-- no row for is passed on to plugins' rows, as an ordinary chat's page does
-- (`panel_home_key`). (A letter it does have would open a tab, and this
-- fixture has no terminal host to open one with.)
test("the new-tab page's letters are heard in a bot's pane, as an ordinary chat's", function()
	local app = open()
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(40)
	expect(app:has("#panel-empty")).to_be(true)
	local before = (app:state("panel_home_key") :: any) or { n = 0 }
	app:key("c")
	app:frames(5)
	local passed = app:state("panel_home_key") :: any
	expect(passed.key).to_be("C")
	expect(passed.n).to_be(before.n + 1)
	expect(app:error()).to_be(nil)
end)

-- The pinned tab is still the way back to the bot: its click comes off the
-- new-tab page to the bot's own surface (ADR 0076, issue #439), and the page
-- does not come back on its own.
test("the pinned tab comes back from the new-tab page to the bot's surface", function()
	local app = open()
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(40)
	expect(app:has("#panel-empty")).to_be(true)
	app:click("#panel-bot-tab")
	app:frames(40)
	expect(app:has("#panel-bot-info")).to_be(true)
	expect(app:has("#panel-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- An ordinary chat's "+" still opens the same page, and its strip has no
-- pinned tab: the change above is a bot's pane alone.
test("an ordinary chat's + opens the same new-tab page, with no pinned tab", function()
	local app = open()
	app:command("test.bot_pane_s2")
	app:frames(30)
	expect(app:has("#panel-bot-tab")).to_be(false)
	app:command("test.bot_pane_open_tab")
	app:frames(30)
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(40)
	expect(app:has("#panel-empty")).to_be(true)
	expect(app:has("#panel-home-open")).to_be(true)
	expect(app:has("#panel-bot-info")).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- A bot's pane is never a bare strip: with no ordinary tab open, "+" stands
-- after the pinned tab, so the panel's new-tab page is one press away (not
-- only by opening a tab first).
test("a bot's pane keeps the + with no ordinary tab open", function()
	local app = open()
	expect(#panel_tabs(app, "z1")).to_be(0)
	expect(app:has('#panel-strip >> role:button "New Tab"')).to_be(true)
	app:click('#panel-strip >> role:button "New Tab"')
	app:frames(40)
	expect(app:has("#panel-empty")).to_be(true)
	expect(app:has("#panel-bot-info")).to_be(false)
	expect(app:error()).to_be(nil)
end)

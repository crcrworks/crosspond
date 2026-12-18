-- The sidebar's chat rows show no relative date or time at their right
-- (issue #761: no "now", "5m", "1h", "2d", "1w" for when a chat last moved),
-- on ordinary rows and a bot's chats alike. What stands there instead is
-- state: a working row keeps its spinner's label, an unseen done its check,
-- and a chat asleep its countdown to when it wakes (covered by
-- sidebar_activity and bot_chat_parity). On the shell in
-- ui/shell_fixture.luau: "Write the docs" moved an hour ago, "Tidy the
-- tests" two, "Fix the build" is working.

local CLOCK = "ds/status.luau::ds_status_clock"
local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function row(app: any, title: string): string
	return app:tree(`{SIDE} >> role:button "{title}"`)
end

local function no_time(app: any, title: string)
	local tree = row(app, title)
	for _, said in { '"now"', 'text "1m"', 'text "5m"', 'text "1h"', 'text "2h"', 'text "1d"', 'text "1w"' } do
		expect(tree:find(said, 1, true) == nil).to_be(true)
	end
end

test("sidebar rows show no relative time, idle or working", function()
	local app = open()
	-- Idle rows: nothing in the corner for when they last moved.
	no_time(app, "Write the docs")
	no_time(app, "Tidy the tests")
	-- A working row keeps its state in the corner, and no time beside it.
	local working = row(app, "Fix the build")
	expect(working:find("Working", 1, true) ~= nil).to_be(true)
	expect(working:find('text "1m"', 1, true) == nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("a bot chat row shows no relative time in its corner either", function()
	local app = open()
	app:command("fixture.bot_chats")
	app:frames(30)
	no_time(app, "Wiki articles")
	expect(app:error()).to_be_nil()
end)

test("the clock moving on brings no relative time back to the sidebar", function()
	local app = open()
	-- Two hours on: where the corners once read "3h" and "4h", nothing.
	app:set_state(CLOCK, os.time() + 2 * 3600)
	app:frames(5)
	local sidebar = app:tree(SIDE)
	for _, said in { 'text "1h"', 'text "2h"', 'text "3h"', 'text "4h"', '"now"' } do
		expect(sidebar:find(said, 1, true) == nil).to_be(true)
	end
	expect(app:error()).to_be_nil()
end)

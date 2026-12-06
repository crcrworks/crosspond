-- A thread that finished reports backstage (issue #57), and its row's action
-- is the thread itself: `Open thread` opens that thread's child chat in the
-- sidepane, as a thread chip's click does — never a long inline body of what
-- the bot was given to read. A row with nothing to open (an automation, a
-- result with no chat, a run of them) keeps its own fold.
--
-- On ui/chat_fixture.luau: s2's notice (`notice_ran`) is a finished thread
-- whose result block names `k1`, as `chat.rs` reads it.

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1100, 900)
	app:command("go_s2")
	app:frames(30)
	app:command("notice_ran")
	app:frames(30)
	return app
end

test("a finished thread's row says Open thread, not Show details", function()
	local app = open()
	expect(app:has('.message-backstage >> role:button "Open thread"')).to_be(true)
	expect(app:has('.message-backstage >> role:button "Show details"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Open thread opens the thread in the sidepane, and unfolds nothing", function()
	local app = open()
	-- (What the bot was given to read is the thread's, not a body under the
	-- row: nothing of the result block is on the page.)
	expect(app:has('~"No unsafe paths left."')).to_be(false)
	app:click('.message-backstage >> role:button "Open thread"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k1")
	-- (Still folded: the click opened a pane, it did not expand the row.)
	expect(app:has('~"No unsafe paths left."')).to_be(false)
	expect(app:error()).to_be(nil)
end)

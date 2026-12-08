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

test("a finished thread's row says Open thread, not Show details or Reply", function()
	local app = open()
	expect(app:has('.message-backstage >> role:button "Open thread"')).to_be(true)
	expect(app:has('.message-backstage >> role:button "Show details"')).to_be(false)
	-- The thread's result is already finished: its row opens that thread and
	-- must not also render the generic message Reply action beside it.
	app:hover('~"The parser audit finished"')
	app:frames(10)
	-- Counted over the whole page: mechanical() places its overlay beside (not
	-- inside) the backstage row, so a descendant search would miss it.
	expect(app:count(".message-reply-action")).to_be(0)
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

-- A run of one thread's results is coalesced into one row (`chat.rs`
-- `coalesce_backstage`), and that row is a history, not one thread to open:
-- it keeps Show details and its fold, and no event's chat is opened in its
-- place. The run guard tests the row's own `events`, never the newest
-- event's.
test("a run of a thread's results keeps Show details, not Open thread", function()
	local app = mount("chat_fixture.luau")
	app:resize(1100, 900)
	app:command("go_s2")
	app:frames(30)
	app:command("notice_ran_twice")
	app:frames(30)
	-- (The run's own row: its newest words, its count, and its fold.)
	expect(app:has('.message-backstage >> ~"The parser audit finished"')).to_be(true)
	expect(app:has('.message-backstage >> ~"1 more event"')).to_be(true)
	expect(app:has('.message-backstage >> role:button "Show details"')).to_be(true)
	expect(app:has('.message-backstage >> role:button "Open thread"')).to_be(false)
	-- (Unfolded, every event of the run is readable.)
	expect(app:has('~"First pass clean."')).to_be(false)
	app:click(".backstage-toggle[1]")
	app:frames(30)
	expect(app:has('~"First pass clean."')).to_be(true)
	expect(app:has('~"No unsafe paths left."')).to_be(true)
	-- (Nothing was opened in the sidepane: the row is not one thread.)
	expect(app:state("calls")).never.to_contain("open_lane:s2:subagent:k1")
	expect(app:state("calls")).never.to_contain("open_lane:s2:subagent:k2")
	expect(app:error()).to_be(nil)
end)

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
-- it opens no thread and no fold, because what sat under each result is
-- Crosspond's prompt to the bot (issue #434). Its own line says how many came
-- back and which was newest. The run guard tests the row's own `events`, never
-- the newest event's.
test("a run of a thread's results opens neither a thread nor a prompt", function()
	local app = mount("chat_fixture.luau")
	app:resize(1100, 900)
	app:command("go_s2")
	app:frames(30)
	app:command("notice_ran_twice")
	app:frames(30)
	-- (The run's own row: its newest words, its count, and no fold.)
	expect(app:has('.message-backstage >> ~"The parser audit finished"')).to_be(true)
	expect(app:has('.message-backstage >> ~"1 more event"')).to_be(true)
	expect(app:has('.message-backstage >> role:button "Open thread"')).to_be(false)
	expect(app:has('.message-backstage >> role:button "Show details"')).to_be(false)
	expect(app:has('.message-backstage >> role:button "Hide details"')).to_be(false)
	expect(app:has('.message-backstage >> .backstage-toggle')).to_be(false)
	-- (No event's prompt is on the page.)
	expect(app:has('~"First pass clean."')).to_be(false)
	expect(app:has('~"No unsafe paths left."')).to_be(false)
	expect(app:has('~"A thread you started finished"')).to_be(false)
	-- (Nothing was opened in the sidepane: the row is not one thread.)
	expect(app:state("calls")).never.to_contain("open_lane:s2:subagent:k1")
	expect(app:state("calls")).never.to_contain("open_lane:s2:subagent:k2")
	expect(app:error()).to_be(nil)
end)

-- Issue #434: a thread that failed arrives open (it needs the person), and it
-- used to expand what Crosspond handed the bot — its own prompt around the
-- child's result, unreadable to a person — whether the row was open or not.
-- The row says what it wants; the thread itself is what is read.
test("a failed thread's row needs the person without unfolding the prompt", function()
	local app = mount("bot_conversation_fixture.luau")
	app:resize(1000, 4000)
	app:frames(30)
	expect(app:has('.message-backstage >> ~"the migration finished"')).to_be(true)
	expect(app:has('.message-backstage >> ~"Needs you"')).to_be(true)
	-- (No body and no fold: the prompt the bot was given is not a person's.)
	expect(app:has('~"The schema dump timed out."')).to_be(false)
	expect(app:has('~"A thread you started failed"')).to_be(false)
	expect(app:has('.message-backstage >> role:button "Show details"')).to_be(false)
	expect(app:has('.message-backstage >> role:button "Hide details"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- A thread title can be as long as the chat that named it. The row keeps to
-- the transcript's measure: the title shortens (or wraps) instead of pushing
-- the metadata and the row's own action out past the container's edge.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
	expect(x ~= nil).to_be(true)
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a long thread title keeps the row's metadata and action inside its container", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:command("go_s2")
	app:frames(30)
	app:command("notice_ran_long")
	app:frames(30)
	local rx, _, rw = bounds(app, ".message-backstage")
	local right = rx + rw
	local tqx, _, tqw = bounds(app, '.message-backstage >> ~"Development workflow"')
	local mqx, _, mqw = bounds(app, '.message-backstage >> ~"Dec 22, 8:36 PM"')
	local bqx, _, bqw = bounds(app, '.message-backstage >> role:button "Open thread"')
	expect(tqx >= rx).to_be(true)
	expect(tqx + tqw <= right).to_be(true)
	expect(mqx + mqw <= right).to_be(true)
	expect(bqx + bqw <= right).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- Collaboration threads in the bot sidepane (issue #253): a shared thread a
-- bot's conversation hosts is not one the bot started — it has its own ledger
-- (issue #159), and a closed one's chat is archived — so the pane's Running
-- list and its All threads archive never showed it. They read it here beside
-- the threads, marked with their bots' glyph and how many are in them.
--
-- Seeded as the engine's `ListCollaborations` would list them
-- (ui/bot_pane_fixture.luau).

test("a collaboration is a row of the pane, marked with its bots", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	-- (The pane mounts with nothing running, as another part's test needs it:
	-- this command adds Ada's seeded collaboration threads.)
	app:command("test.bot_pane_collaborations")
	app:frames(30)
	-- The open one stands in Running, as the open threads do.
	expect(app:has("#bot-info-thread-collaboration-1")).to_be(true)
	expect(app:has('~"Settle the parser\'s error codes"')).to_be(true)
	-- How many bots are in it, where a thread names the bot that started it.
	expect(app:tree()).to_contain("3 bots")
	-- The closed one is the archive's, not the Running card's.
	expect(app:has('~"Audit the docs\' examples"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a collaboration's row opens its own chat", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	-- (The pane mounts with nothing running, as another part's test needs it:
	-- this command adds Ada's seeded collaboration threads.)
	app:command("test.bot_pane_collaborations")
	app:frames(30)
	app:click("#bot-info-thread-collaboration-1")
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("open_lane:k12")
	expect(app:error()).to_be(nil)
end)

test("the archive keeps a closed collaboration beside the threads", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	-- (The pane mounts with nothing running, as another part's test needs it:
	-- this command adds Ada's seeded collaboration threads.)
	app:command("test.bot_pane_collaborations")
	app:frames(30)
	app:click("#panel-bot-info-archive")
	app:frames(30)
	-- Closed with the threads' settled rows, not dropped with its chat.
	expect(app:has("#bot-thread-collaboration-2")).to_be(true)
	expect(app:has('~"Audit the docs\' examples"')).to_be(true)
	expect(app:has("#bot-thread-collaboration-1")).to_be(true)
	-- And it keeps its way in.
	app:click("#bot-thread-collaboration-2")
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("open_lane:k13")
	expect(app:error()).to_be(nil)
end)

test("a collaboration whose turn was stopped settles its row", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:command("test.bot_pane_collaboration_stopped")
	app:frames(30)
	-- The person's Stop is the turn's end (issue #269): the row is not running.
	expect(app:has("#bot-info-thread-collaboration-3")).to_be(false)
	-- It is still a thread of the archive, and it says so in the person's words.
	app:click("#panel-bot-info-archive")
	app:frames(30)
	expect(app:has("#bot-thread-collaboration-3")).to_be(true)
	expect(app:tree()).to_contain("Stopped")
	expect(app:error()).to_be(nil)
end)

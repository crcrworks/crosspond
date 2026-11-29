-- A bot's child threads, as the conversation shows them (ADR 0009): the
-- strip over its composer holds what is still open — a chip each, folding
-- open to show what the thread is about — and the right sidebar's archive
-- keeps every thread, settled ones too, newest first. A chip opens the
-- child's chat.
--
-- The threads are the store's (`account/bot_threads`), seeded here as the
-- engine's `ListBotThreads` would list them (ui/chat_fixture.luau).

test("the strip shows the open threads, the settled one only in the archive", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:frames(30)
	-- Two open threads: their chips, with how each stands.
	expect(app:has('~"Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:has('~"Check the release notes"')).to_be(true)
	-- The settled one is gone from the strip (its result is in the chat).
	expect(app:has('~"Measure the transcript\'s layout"')).to_be(false)
	-- The fold says how many are there, and opens them.
	expect(app:has('role:button "Show what 2 threads are doing"')).to_be(true)
	app:click('role:button "Show what 2 threads are doing"')
	app:frames(30)
	-- Opened: what one of them is about, its first line.
	expect(app:has('~"Add a fuzz target for the parser"')).to_be(true)
	expect(app:has('role:button "Fold the threads"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a chip opens the child's chat", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:frames(30)
	app:click('role:button "Open Audit the parser\'s fuzz targets"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:side_chat:k9")
	expect(app:error()).to_be(nil)
end)

test("the archive lists every thread, settled ones included", function()
	local app = mount("panel_bot_threads_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- (Three threads of one bot's conversation, the settled one oldest.)
	expect(app:has('~"Measure the transcript\'s layout"')).to_be(true)
	expect(app:has('~"Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:has('~"Check the release notes"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

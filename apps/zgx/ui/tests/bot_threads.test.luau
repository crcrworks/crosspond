-- A bot's child threads, as the conversation shows them (ADR 0009): the
-- engine makes each as an ordinary child chat of the conversation with the
-- bot's id and `child_kind` "subagent", so what is still open is the
-- composer's own Subagents tray (its count and, opened, a row each) — there
-- is no strip of the shell's own (ADR 0015). A row opens the child's chat.
-- The right sidebar's archive keeps every thread, settled ones too.
--
-- The threads are the store's (`account/bot_threads`), seeded here as the
-- engine's `ListBotThreads` would list them, with the child chats the shell
-- lists for the conversation (ui/chat_fixture.luau).

test("the open threads are the Subagents tray's rows, the settled one only in the archive", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:frames(30)
	-- Both open threads are running work: the pill is there.
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	app:click('role:button "Open Subagents"')
	app:frames(30)
	-- A row each, by the child chat's title.
	expect(app:has('~"Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:has('~"Check the release notes"')).to_be(true)
	-- The settled one is gone from the tray (its result is in the chat).
	expect(app:has('~"Measure the transcript\'s layout"')).to_be(false)
	-- And no strip of the shell's own stands over the pill.
	expect(app:has('#chat-child-strip')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a row opens the child's chat", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:frames(30)
	app:click('role:button "Open Subagents"')
	app:frames(30)
	app:click('role:button "Open Audit the parser\'s fuzz targets"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k9")
	expect(app:error()).to_be(nil)
end)

test("a thread the engine has queued is a row of the tray too", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_z1")
	app:frames(30)
	-- (The child chat has no status of its own yet: the thread's row says
	-- queued, and the strip this change removes listed it.)
	app:command("bot_threads_queued")
	app:frames(30)
	-- (z1 is a bot's own conversation: the tray says Threads.)
	expect(app:has('role:button "Open Threads"')).to_be(true)
	app:click('role:button "Open Threads"')
	app:frames(30)
	app:click('role:button "Open Sweep the flaky tests"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:z1:subagent:k13")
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

-- A thread list names the subbot that ran a thread, while a thread that names
-- no subbot keeps the parent bot (issues #717, #639).
test("archive rows name the subbot a thread ran as, and the parent bot when it names none", function()
	local app = mount("panel_bot_threads_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	expect(app:has('#bot-thread-bt1 >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#bot-thread-bt2 >> ~"Ada"')).to_be(true)
	expect(app:has('#bot-thread-bt2 >> ~"Ada\'s reviewer"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("tray rows name the subbot a thread ran as, and the parent bot when it names none", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:frames(30)
	app:click('role:button "Open Subagents"')
	app:frames(30)
	expect(app:has('role:button "Open Audit the parser\'s fuzz targets" >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('role:button "Open Check the release notes" >> ~"Ada"')).to_be(true)
	expect(app:has('role:button "Open Check the release notes" >> ~"Ada\'s reviewer"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

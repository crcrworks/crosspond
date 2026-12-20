-- A thread's words carry the subbot that wrote them (issue #385): the
-- implementer's, the reviewer's, or the `worker`'s — the identity ADR 0046
-- gives the thread — never only the parent bot's. The bot's own conversation
-- (and a side chat) is still the bot speaking, and says so.
--
-- On ui/chat_fixture.luau: `z1` is Ada's conversation, `z2` a thread Ada
-- started that runs no other subbot (Ada's `worker`, `<botId>:worker` as the
-- host spells it), `z3` a reviewer subbot's thread (`s11`,
-- `Ada's reviewer`, seeded in the fixture's subbot rows).

test("a thread running as a subbot names it over its words", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:command("go_z3")
	app:frames(30)
	expect(app:has('.message-bot-speech >> "Ada\'s reviewer"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"The import reads every line"')).to_be(true)
	-- (The parent bot's name is not what its words are called.)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(false)
	expect(app:tree()).never.to_contain("A bot")
	expect(app:error()).to_be(nil)
end)

test("a thread that names no subbot is the bot itself (issue #639)", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:command("go_z2")
	app:frames(30)
	-- A thread that names no subbot runs as the bot itself, so its words read
	-- as the bot — never as a synthetic `worker` identity.
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(true)
	expect(app:tree()).never.to_contain('>> "worker"')
	expect(app:tree()).never.to_contain("A bot")
	expect(app:error()).to_be(nil)
end)

test("the bot's own conversation is the bot speaking, not a subbot", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	-- (Ada's conversation, whose words are Ada's own: it is no thread of a
	-- subbot, and its card says her name.)
	app:command("go_z1")
	app:frames(30)
	app:command("bot_threads_bot")
	app:frames(30)
	expect(app:tree()).never.to_contain("Ada's reviewer")
	expect(app:tree()).never.to_contain(">> \"worker\"")
	expect(app:error()).to_be(nil)
end)

-- (Issue #884: the chip names no bot at all — neither the subbot the
-- thread runs as nor the parent bot. The speaker is named over the
-- thread's own words, as the tests above hold.)
test("a thread chip names neither the subbot it runs as nor the parent bot", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:frames(30)
	expect(app:has('#thread-chip-bt1 >> ~"Ada\'s reviewer"')).to_be(false)
	expect(app:has('#thread-chip-bt1 >> ~"Ada"')).to_be(false)
	expect(app:has('#thread-chip-bt2 >> ~"Ada"')).to_be(false)
	expect(app:has('#thread-chip-bt2 >> ~"Ada\'s reviewer"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Bot info thread rows name the subbot a thread runs as, and the parent bot otherwise", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	expect(app:has('#bot-info-thread-bt1 >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#bot-info-thread-bt2 >> ~"Ada"')).to_be(true)
	expect(app:has('#bot-info-thread-bt2 >> ~"Ada\'s reviewer"')).to_be(false)
	app:click("#panel-bot-info-archive")
	app:frames(30)
	expect(app:has('#bot-thread-bt1 >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#bot-thread-bt2 >> ~"Ada"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a thread's speaker renames itself when the subbot catalog lands after the row was built", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	-- (The catalog is empty as the thread opens: its row starts on the parent
	-- bot.)
	app:command("forget_subbots")
	app:command("go_z3")
	app:frames(30)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Ada\'s reviewer"')).to_be(false)
	-- (The catalog arrives: the same row, renamed in place.)
	app:command("learn_subbots")
	app:frames(30)
	expect(app:has('.message-bot-speech >> "Ada\'s reviewer"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

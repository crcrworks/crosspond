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

test("a thread that names no subbot says worker: the bot's implicit one", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:command("go_z2")
	app:frames(30)
	-- Every bot has a `worker` (ADR 0046 §2), so the thread that names no
	-- other subbot says `worker` — never the bot's name, which would read as
	-- the bot itself speaking in a thread it handed out.
	expect(app:has('.message-bot-speech >> "worker"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(false)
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

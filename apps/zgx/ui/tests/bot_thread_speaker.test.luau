-- A thread that runs as a subbot says so (issue #385): its words are the
-- implementer's or the reviewer's — the identity ADR 0046 gives it — not the
-- parent bot's. The bot's own conversation is unchanged, and a thread that
-- names no subbot runs the bot's implicit `worker`, which *is* the bot, so its
-- card still says the bot (ADR 0021, issue #55).
--
-- On ui/chat_fixture.luau: `z1` is Ada's conversation, `z2` a thread Ada
-- started that runs no subbot, `z3` a reviewer subbot's thread
-- (`s11`, `Ada's reviewer`, seeded in the fixture's subbot rows).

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

test("a thread that names no subbot keeps the bot's name", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:command("go_z2")
	app:frames(30)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(true)
	expect(app:tree()).never.to_contain("Ada's reviewer")
	expect(app:error()).to_be(nil)
end)

test("the bot's own conversation is the bot speaking, not a subbot", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:command("go_z1")
	app:frames(30)
	expect(app:tree()).never.to_contain("Ada's reviewer")
	expect(app:error()).to_be(nil)
end)

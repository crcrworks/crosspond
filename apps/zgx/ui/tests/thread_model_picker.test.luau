-- A thread a bot started is not the bot's conversation (issue #33): the
-- composer's binding path is the conversation's alone, so a pick made in a
-- thread reads and writes that thread's own config — the bot's binding is
-- never written from there. On ui/chat_fixture.luau, whose `z2` is a thread of
-- Ada's (its chat config pins `opus`) and whose `z1` is Ada's conversation.

test("a thread reads its own model, the conversation its binding's", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	-- Ada's conversation pins no model: the picker says *Agent default (Pi)*
	-- rather than a model the turn would not run.
	app:command("go_z1")
	app:frames(30)
	expect(app:state("chat_model")).to_be(nil)
	-- Her thread pins one, in its own chat config: that is what it shows.
	app:command("go_z2")
	app:frames(30)
	expect(app:state("chat_model")).to_be("opus")
	expect(app:state("chat.session").model).to_be("opus")
	expect(app:error()).to_be(nil)
end)

test("a pick in a thread never writes the bot's binding", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_z2")
	app:frames(30)
	-- Another agent's model, picked: in the bot's own conversation this is a
	-- `SetBotBinding` write at once; in a thread it is the chat's pick, waiting
	-- for a message like any ordinary chat's.
	app:set_state("chat_model", "gpt")
	app:frames(30)
	expect(app:state("chat_model")).to_be("gpt")
	expect(app:state("calls")).never.to_contain("set_bot_binding")
	expect(app:error()).to_be(nil)
end)

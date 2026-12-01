-- A collaboration thread (issue #159, ADR 0034) is a chat more than one bot
-- and the person speak in, opened by the bot that hosts it: where the person
-- finds it — among that chat's child chats — its row says what it is, apart
-- from the chats started for one agent. On ui/chat_fixture.luau
-- (`collaboration_child`).

test("a collaboration thread is listed as one among its host's child chats", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("collaboration_child")
	app:frames(30)
	app:click('role:button "Open Subagents"')
	app:frames(30)
	-- Its name is the thread's, and what it is is not "an agent on a device".
	expect(app:has('role:button "Open Fix the pond parser"')).to_be(true)
	expect(app:has('~"Collaboration thread"')).to_be(true)
	-- (The subagent beside it keeps its harness and device.)
	expect(app:has('role:button "Open audit the parser"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

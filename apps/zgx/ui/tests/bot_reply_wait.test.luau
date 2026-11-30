-- A bot's own conversation says what it is waiting on (issue #79): a strip
-- above the transcript, one row per open reply expectation — who it asked, how
-- long ago, and what it asked. It is coordination state, not a working state:
-- nothing is running, the row is a wait the other bot can still answer or
-- decline, and it goes when the wait does.
--
-- On ui/bot_conversation_fixture.luau.

local function open(): any
	local app = mount("bot_conversation_fixture.luau")
	app:resize(1000, 800)
	app:frames(30)
	return app
end

test("a bot's open question is one quiet row: who, how long, what", function()
	local app = open()
	expect(app:has('.reply-wait >> ~"Waiting for Pond\'s reply"')).to_be(true)
	-- The age is legible, not a spin: minutes since it asked.
	expect(app:has('.reply-wait >> "12m"')).to_be(true)
	-- What it asked, in the same row.
	expect(app:has('.reply-wait >> ~"the fixture needs the new name"')).to_be(true)
	-- One wait, one row.
	expect(app:count(".reply-wait-row")).to_be(1)
end)

test("waiting is not a working state, and it is not speech", function()
	local app = open()
	-- Nothing is running: the working word belongs to a turn, and none is.
	expect(app:count('"Working"')).to_be(0)
	-- Outside every speaker card: a wait is the conversation's state, not
	-- something a bot said.
	expect(app:has('.message-bot-speech >> .reply-wait')).to_be(false)
end)

test("an answered question leaves no strip behind", function()
	local app = open()
	app:set_state("test_bot_card_waits", false)
	app:frames(30)
	expect(app:count(".reply-wait-row")).to_be(0)
	expect(app:count('"Waiting for"')).to_be(0)
	-- The conversation itself is untouched.
	expect(app:has('.message-bot-speech >> ~"The parser fix is in"')).to_be(true)
end)

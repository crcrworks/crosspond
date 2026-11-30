-- A bot's own conversation says what it is waiting on (issue #79): one
-- backstage row per open reply expectation, in the transcript's own column and
-- rhythm (ADR 0026) — who it asked, how long ago, and what it asked, opened to
-- the question itself. It is coordination state, not a working state: nothing
-- is running, the other bot can still answer or decline, and the row goes when
-- the wait does. Its endings are the transcript's own backstage rows: the
-- answer, the decline (`[declined by …]`), the undelivered message, the `[owed]`
-- wake.
--
-- On ui/reply_wait_fixture.luau.

local function open(): any
	local app = mount("reply_wait_fixture.luau")
	app:resize(1000, 900)
	app:frames(30)
	return app
end

test("a bot's open question is one quiet backstage row: who, how long, what", function()
	local app = open()
	-- A backstage row (ds/backstage), not a second kind of card.
	expect(app:count(".reply-wait >> .message-backstage")).to_be(1)
	expect(app:has('.reply-wait >> ~"Waiting for Pond\'s reply"')).to_be(true)
	-- The age is legible, not a spin: minutes since it asked.
	expect(app:has('.reply-wait >> "12m"')).to_be(true)
	-- What it asked, in the row: the preview, not only behind the fold.
	expect(app:has('.reply-wait >> ~"the demo fixture\'s new name"')).to_be(true)
	-- The question itself waits folded, one click down.
	expect(app:has('~"Can you send it before the demo?"')).to_be(false)
	app:click(".reply-wait >> .backstage-toggle[1]")
	app:frames(30)
	expect(app:has('.reply-wait >> ~"Can you send it before the demo?"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("waiting is not a working state, and it is not speech", function()
	local app = open()
	-- Nothing is running: the working word belongs to a turn, and none is.
	expect(app:count('"Working"')).to_be(0)
	-- Outside every speaker card: a wait is the conversation's coordination
	-- state, not something a bot said.
	expect(app:has('.message-bot-speech >> .reply-wait')).to_be(false)
	-- And not a generic busy line either.
	expect(app:count(".working")).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("an answered question leaves no strip behind", function()
	local app = open()
	app:set_state("test_reply_wait_open", false)
	app:frames(30)
	expect(app:count(".message-backstage")).to_be(0)
	expect(app:count('"Waiting for"')).to_be(0)
	-- The conversation itself is untouched.
	expect(app:has('.message-bot-speech >> ~"Asked Pond"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a decline is its own backstage row in the transcript, with the reason", function()
	local app = open()
	app:set_state("test_reply_wait_open", false)
	app:set_state("test_reply_wait_declined", true)
	app:frames(30)
	-- The wait is closed, and how it ended is read where the conversation is.
	expect(app:count(".reply-wait >> .message-backstage")).to_be(0)
	expect(app:has('.message-backstage >> ~"Pond declined to answer"')).to_be(true)
	expect(app:has('~"ask me again on Thursday"')).to_be(false)
	app:click(".backstage-toggle[1]")
	app:frames(30)
	expect(app:has('.message-backstage >> ~"ask me again on Thursday"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- Replies that name what they answer (issue #64): a message's lane offers
-- Reply, the composer pins the target over the draft (who said it, a short
-- excerpt, and the way to call it off), and the message that goes carries the
-- entry's id with a snapshot taken then — the id is the reference, the excerpt
-- is how it reads. A message that answers something wears that reference over
-- its words, and still reads where its target can't be found at all.
--
-- On ui/chat_fixture.luau (s2, the Short chat).

local function open(chat: string): any
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command(`go_{chat}`)
	app:frames(30)
	return app
end

test("a person's message offers Reply, and the draft holds what it answers", function()
	local app = open("s2")
	-- (The lane is under the message, shown on hover, as its time and Copy are.)
	app:hover('~"Hello there"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(true)
	app:click(".message-reply-action")
	app:frames(20)
	-- Pinned over the draft: who it answers, and its words as an excerpt.
	expect(app:has('.composer-reply >> ~"Replying to the person"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Hello there”"')).to_be(true)
	-- Sent, it goes with the message: the entry's id, its role, and the
	-- snapshot the page took of it.
	app:type('role:textbox "Message"', "Why did it break?")
	app:key("Enter")
	app:frames(30)
	expect(app:state("calls")).to_contain("reply:x1|user|-|Hello there")
	-- And the draft answers nothing again.
	expect(app:has(".composer-reply")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a reply's own lane offers Reply, named as the agent", function()
	local app = open("s2")
	app:hover('~"Hi! What shall we work on?"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(true)
	app:click(".message-reply-action")
	app:frames(20)
	expect(app:has('.composer-reply >> ~"Replying to the agent"')).to_be(true)
	-- Called off: the draft stays, it just answers nothing.
	app:type('role:textbox "Message"', "Keep the words")
	app:click('.composer-reply >> role:button "Cancel the reply"')
	app:frames(20)
	expect(app:has(".composer-reply")).to_be(false)
	expect(app:has('#chat-composer >> ~"Keep the words"')).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("calls")).to_contain("send:s2:Keep the words")
	expect(app:state("calls")).never.to_contain("reply:")
	expect(app:error()).to_be(nil)
end)

test("a message that answers one wears its reference, found or not", function()
	local app = open("s2")
	app:command("reply_given")
	app:frames(30)
	-- The answered reply, above the prompt that answers it, the answer that
	-- turn got (the engine stamps it with the prompt it closed), and the one
	-- whose target is gone.
	expect(app:count(".message-reply-ref")).to_be(3)
	expect(app:has('.message-reply-ref >> ~"Replying to the agent"')).to_be(true)
	expect(app:has('.message-reply-ref >> ~"“It did: the label parses in one pass now.”"')).to_be(true)
	-- A target this device never got: the snapshot it was given still reads.
	expect(app:has('.message-reply-ref >> ~"Replying to Ada"')).to_be(true)
	expect(app:has('.message-reply-ref >> ~"“the message this device never got”"')).to_be(true)
	-- A bot's answer names the user reply it came from: the answer after a
	-- reply wears that reply as its reference, and not the plain turn before.
	expect(app:has('.message-reply-ref >> ~"“And the fuzz run?”"')).to_be(true)
	expect(app:has('.message-reply-ref >> ~"“Morning — did the parser fix land?”"')).to_be(false)
	-- Going back to one that is here: the answered entry comes back into view
	-- and is marked a moment (the flash over it), then the mark goes.
	expect(app:count(".message-flash")).to_be(0)
	app:click('.message-reply-ref >> ~"“It did: the label parses in one pass now.”"')
	app:frames(10)
	expect(app:count(".message-flash")).to_be(1)
	app:wait('"never shown, only waited past"', { timeout_ms = 1700 })
	expect(app:count(".message-flash")).to_be(0)
	-- One that isn't stayed where it is, quietly.
	app:click('.message-reply-ref >> ~"the message this device never got"')
	app:frames(30)
	expect(app:error()).to_be(nil)
end)

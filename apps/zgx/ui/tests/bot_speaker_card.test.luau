-- A bot's own conversation draws its speech as a speaker card (issue #55):
-- left-aligned, the conversation's whole measure, its header naming who
-- speaks — not the person's narrow bubble and not free-floating text. Its work
-- and its one working state sit inside the same card, and the machinery that
-- wakes it (a thread finishing, mail from another bot's account) is either a
-- quiet seam of its own or the other bot's card.
--
-- On ui/bot_conversation_fixture.luau.

local function open(): any
	local app = mount("bot_conversation_fixture.luau")
	app:resize(1000, 800)
	app:frames(30)
	return app
end

test("a bot's reply is a speaker card, named by its header", function()
	local app = open()
	-- Its card, under the conversation's bot's name.
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"The parser fix is in"')).to_be(true)
	-- A settled turn: nothing says it is working.
	expect(app:count('"Working"')).to_be(0)
end)

test("its work and its status are inside the card, and it is one working state", function()
	local app = open()
	app:set_state("test_bot_card_streaming", true)
	app:frames(30)
	-- Exactly one working state, and it is inside the card: no floating line
	-- below the activity stream (the work it is doing is in there too).
	expect(app:count('"Working"')).to_be(1)
	expect(app:has('.message-bot-speech >> "Working"')).to_be(true)
	-- One card each (Ada's two replies, Pond's mail): its work isn't a speaker.
	expect(app:count('.message-bot-speech')).to_be(3)
	-- Settled, the status goes with the turn: the card keeps the words only.
	app:set_state("test_bot_card_streaming", false)
	app:frames(30)
	expect(app:count('"Working"')).to_be(0)
	expect(app:has('.message-bot-speech >> ~"The parser fix is in"')).to_be(true)
end)

test("mail from another bot is that bot's card, not the person's bubble", function()
	local app = open()
	-- Pond speaks, in a card of its own, saying which way the mail went.
	expect(app:has('.message-bot-speech >> "Pond"')).to_be(true)
	expect(app:has('.message-bot-speech >> "wrote here"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"the fixture needs the new name"')).to_be(true)
	-- Only the person's own prompt is a bubble.
	expect(app:count('.message-user')).to_be(1)
	-- Each card is one speaker's: Ada's two replies, Pond's mail.
	expect(app:count('.message-bot-speech')).to_be(3)
end)

test("a machine notice is a seam of its own, never a bot's speech", function()
	local app = open()
	expect(app:has('.message-notice >> ~"pond parser finished"')).to_be(true)
	-- Outside every speaker card: a machine event is not a bot saying it.
	expect(app:has('.message-bot-speech >> .message-notice')).to_be(false)
	expect(app:has('.message-user >> .message-notice')).to_be(false)
end)

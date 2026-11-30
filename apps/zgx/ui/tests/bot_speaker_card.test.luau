-- A bot's own conversation draws its speech as a speaker card (issue #55):
-- left-aligned, the conversation's whole measure, its header naming who
-- speaks — not the person's narrow bubble and not free-floating text. Its work
-- and its one working state sit inside the same card, and the machinery that
-- wakes it (a thread finishing, mail from another bot's account) is either a
-- quiet seam of its own or the other bot's card.
--
-- Its rhythm is issue #81's: a card opens a turn at 16, and a card that goes on
-- in a turn already opened keeps a smaller gap (8) above it, so two cards in
-- one turn — mail and the answer it brought — never touch. A mail card's
-- header is all it says about itself: no `wrote here` / `replied here`. The
-- one note a card keeps is the context the header can't give (the handle that
-- named a bot).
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
	-- One card each (Ada's three replies, Pond's two mails, Umi's answer):
	-- its work isn't a speaker.
	expect(app:count('.message-bot-speech')).to_be(6)
	-- Settled, the status goes with the turn: the card keeps the words only.
	app:set_state("test_bot_card_streaming", false)
	app:frames(30)
	expect(app:count('"Working"')).to_be(0)
	expect(app:has('.message-bot-speech >> ~"The parser fix is in"')).to_be(true)
end)

test("mail from another bot is that bot's card, not the person's bubble", function()
	local app = open()
	-- Pond speaks, in a card of its own, saying only whose card it is: the
	-- header's name, never a `wrote here` / `replied here` under it.
	expect(app:has('.message-bot-speech >> "Pond"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"the fixture needs the new name"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"anything else on the parser"')).to_be(true)
	expect(app:has('"wrote here"')).to_be(false)
	expect(app:has('"replied here"')).to_be(false)
	-- Only the person's own prompt is a bubble.
	expect(app:count('.message-user')).to_be(1)
	-- Each card is one speaker's: Ada's three replies, Pond's two mails, Umi's.
	expect(app:count('.message-bot-speech')).to_be(6)
end)

test("the one note left is context the header can't give: the handle that named a bot", function()
	local app = open()
	-- An answer posted back into this chat says what named it; its own card
	-- says the rest.
	expect(app:has('.message-bot-speech >> "Umi"')).to_be(true)
	expect(app:has('.message-bot-speech >> "answering @ada"')).to_be(true)
end)

test("a machine notice is a seam of its own, never a bot's speech", function()
	local app = open()
	expect(app:has('.message-notice >> ~"pond parser finished"')).to_be(true)
	-- Outside every speaker card: a machine event is not a bot saying it.
	expect(app:has('.message-bot-speech >> .message-notice')).to_be(false)
	expect(app:has('.message-user >> .message-notice')).to_be(false)
end)

-- Every speaker card's box, in tree order (top to bottom): x, y, w, h. (The
-- cards come from the tree one at a time, by their class: a card's own root.)
local function cards(app: any): { { x: number, y: number, w: number, h: number } }
	local out = {}
	for i = 1, app:count(".message-bot-speech") do
		local first: string = string.match(app:tree(`.message-bot-speech[{i}]`), "[^\n]+") or ""
		local x, y, w, h = string.match(first, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
		table.insert(out, { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number })
	end
	return out
end

local function near(a: number, b: number): boolean
	return math.abs(a - b) <= 1.5
end

-- Issue #81: cards in one turn are separated by a card's own gap, a card that
-- opens a turn by a turn's, and never by nothing (glued cards).
test("speaker cards keep a rhythm: 16 above a turn's card, 8 above a card in a turn, never 0", function()
	local app = mount("bot_conversation_fixture.luau")
	-- (Tall enough that the list builds every card.)
	app:resize(1000, 3000)
	app:frames(30)
	local all = cards(app)
	expect(#all).to_be(6)
	-- In order: Ada's answer, Pond's mail, Ada's answer to it, Pond's reply
	-- (opening a turn of its own), Ada's answer, Umi's answer posted back.
	local function gap(i: number): number
		return all[i].y - (all[i - 1].y + all[i - 1].h)
	end
	-- Mail and the answer it brought share one turn: a card's gap, not none.
	expect(near(gap(3), 8)).to_be(true)
	expect(near(gap(5), 8)).to_be(true)
	expect(near(gap(6), 8)).to_be(true)
	-- The card that opens the next turn opens wider.
	expect(near(gap(2), 16)).to_be(true)
	expect(near(gap(4), 16)).to_be(true)
	expect(app:error()).to_be(nil)
end)

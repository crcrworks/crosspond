-- A bot's own conversation draws its speech as a speaker card (issue #55):
-- left-aligned, the conversation's whole measure, its header naming who
-- speaks — not the person's narrow bubble and not free-floating text. Its work
-- and its one working state sit inside the same card.
--
-- What the machinery did around it is backstage (issue #57, ds/backstage): a
-- thread's result, mail from another bot, Crosspond's wake of a settled child
-- — each a compact row saying who produced it and when, folded to its summary
-- and opened on a click for what the bot was given to read (for mail, the
-- sender's card whole). What needs the person is never folded away unseen: a
-- failed thread arrives open, in the warning ink, saying so.
--
-- Its rhythm is issue #81's: a row opens a turn at 16, and a reply that goes on
-- in a turn already opened keeps a smaller gap (8) above it.
--
-- On ui/bot_conversation_fixture.luau.

local function open(): any
	local app = mount("bot_conversation_fixture.luau")
	-- (Tall enough that the list builds every row: the failed result and the
	-- wake sit past the fold.)
	app:resize(1000, 4000)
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
	-- The machinery is not a speaker: its rows name no one.
	expect(app:has('.message-backstage >> "Ada"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("its work and its status are inside the card, and it is one working state", function()
	local app = open()
	app:set_state("test_bot_card_streaming", true)
	app:frames(30)
	-- Exactly one working state, and it is inside the card: no floating line
	-- below the activity stream (the work it is doing is in there too).
	expect(app:count('"Working"')).to_be(1)
	expect(app:has('.message-bot-speech >> "Working"')).to_be(true)
	-- One card each (Ada's five replies, Umi's answer posted back): its work
	-- isn't a speaker, and neither is the machinery's traffic.
	expect(app:count('.message-bot-speech')).to_be(6)
	-- Settled, the status goes with the turn: the card keeps the words only.
	app:set_state("test_bot_card_streaming", false)
	app:frames(30)
	expect(app:count('"Working"')).to_be(0)
	expect(app:has('.message-bot-speech >> ~"The parser fix is in"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("mail from another bot is backstage: a row saying who wrote, opened to their card", function()
	local app = open()
	-- One compact row per mail, naming the counterpart: never the person's
	-- bubble and not free-standing text of the other bot's.
	expect(app:count('.message-backstage')).to_be(5)
	expect(app:has('.message-backstage >> "Pond wrote here"')).to_be(true)
	expect(app:has('.message-backstage >> "Pond replied here"')).to_be(true)
	expect(app:count('.message-user')).to_be(1)
	-- Folded, its words are not on the page; opened, the sender speaks in its
	-- own card (issue #55's card, as mail drew it before it folded).
	expect(app:has('~"the fixture needs the new name"')).to_be(false)
	app:click(".backstage-toggle[2]")
	app:frames(30)
	expect(app:has('.message-bot-speech >> "Pond"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"the fixture needs the new name"')).to_be(true)
	expect(app:count('.message-bot-speech')).to_be(7)
	-- Its header is all the card says about itself: no `wrote here` under it.
	expect(app:has('.message-bot-speech >> "wrote here"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the one note left is context the header can't give: the handle that named a bot", function()
	local app = open()
	-- An answer posted back into this chat says what named it; its own card
	-- says the rest.
	expect(app:has('.message-bot-speech >> "Umi"')).to_be(true)
	expect(app:has('.message-bot-speech >> "answering @ada"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a machine notice is a backstage row of its own, never a bot's speech", function()
	local app = open()
	expect(app:has('.message-backstage >> ~"pond parser finished"')).to_be(true)
	-- Outside every speaker card: a machine event is not a bot saying it.
	expect(app:has('.message-bot-speech >> .message-backstage')).to_be(false)
	expect(app:has('.message-user >> .message-backstage')).to_be(false)
	-- Its body — what the bot was given to read — waits folded.
	expect(app:has('~"All green: the parser reads brackets"')).to_be(false)
	app:click(".backstage-toggle[1]")
	app:frames(30)
	expect(app:has('.message-backstage >> ~"All green: the parser reads brackets"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("what needs the person is open as it arrives: a failed thread says so in the warning ink", function()
	local app = open()
	-- The failed result is the fifth backstage row: open by itself, its body
	-- on the page, its row saying what it wants.
	expect(app:has('.message-backstage >> ~"the migration finished"')).to_be(true)
	expect(app:has('.message-backstage >> ~"Needs you"')).to_be(true)
	expect(app:has('~"The schema dump timed out."')).to_be(true)
	-- The routine ones say nothing of the kind.
	expect(app:count('"Needs you"')).to_be(1)
	-- A wake of a settled child names the task that came back.
	expect(app:has('.message-backstage >> ~"the notes sweep finished"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- Every card's and backstage row's box, in reading order (top to bottom):
-- x, y, w, h. (Each comes from the tree by its class: a card's or a row's own
-- root.)
local function boxes(app: any): { { x: number, y: number, w: number, h: number } }
	local out = {}
	for _, class in { ".message-bot-speech", ".message-backstage" } do
		for i = 1, app:count(class) do
			local first: string = string.match(app:tree(`{class}[{i}]`), "[^\n]+") or ""
			local x, y, w, h = string.match(first, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
			table.insert(out, { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number })
		end
	end
	table.sort(out, function(a, b): boolean
		return a.y < b.y
	end)
	return out
end

local function near(a: number, b: number): boolean
	return math.abs(a - b) <= 1.5
end

-- Issue #81's rhythm, kept through issue #57's folding: a row opens a turn at
-- 16, a reply that goes on in a turn already opened keeps 8 above it, and
-- nothing is glued to what it follows.
test("backstage rows keep the cards' rhythm: 16 above a turn's row, 8 inside a turn, never 0", function()
	local app = mount("bot_conversation_fixture.luau")
	-- (Tall enough that the list builds every row.)
	app:resize(1000, 4000)
	app:frames(30)
	local all = boxes(app)
	-- In order: the result (opens a turn), Ada's answer, Pond's mail (opens
	-- a turn), Ada's answer, Pond's reply (opens one), Ada's answer, Umi's
	-- answer, the wake (opens one), Ada's answer, the failed result (opens
	-- one), Ada's answer.
	expect(#all).to_be(11)
	local gaps = {}
	for i = 2, #all do
		table.insert(gaps, all[i].y - (all[i - 1].y + all[i - 1].h))
	end
	local want = { 8, 16, 8, 16, 8, 8, 16, 8, 16, 8 }
	for i, gap in want do
		expect(near(gaps[i], gap)).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

-- A bot's own conversation draws its speech as a speaker card (issue #55):
-- left-aligned, the conversation's whole measure, its header naming who
-- speaks — not the person's narrow bubble and not free-floating text. Its work
-- and its one working state sit inside the same card.
--
-- What the machinery did around it is backstage (issue #57, ds/backstage): a
-- thread's result and Crosspond's wake of a settled child — each a compact row
-- saying who produced it and when, folded to its summary and opened on a click
-- for what the bot was given to read. What needs the person is never folded
-- away unseen: a failed thread arrives open, in the warning ink, saying so.
--
-- Mail from another bot is not backstage (issue #112): `[message from Pond]`
-- and `[reply from Pond]` are Pond's own speaker cards, on the page by default,
-- attributed to Pond by the header — no disclosure to click.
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

test("a card's time sits beside the name only on hover, with no bottom Copy button", function()
	local app = open()
	local function at(text: string, needle: string): (number?, number?)
		for line in string.gmatch(text, "[^\n]+") do
			if string.find(line, needle, 1, true) then
				local x, y = line:match(" (%-?[%d%.]+),(%-?[%d%.]+) %d+x%d+")
				return tonumber(x), tonumber(y)
			end
		end
		return nil, nil
	end
	-- The card's time is hidden at rest, and the prompt's too.
	expect(app:has('#transcript >> "9:05 AM"')).to_be(false)
	expect(app:has('#transcript >> "9:02 AM"')).to_be(false)
	-- Hovering the card shows its time, right of the name and above the words.
	app:hover('~"The parser fix is in"')
	app:frames(10)
	local tree: string = app:tree(".message-bot-speech[1]")
	local stamp_x, stamp = at(tree, '"9:05 AM"')
	local name_x, name = at(tree, '"Ada"')
	local _, body = at(tree, '"The parser fix is in')
	expect(stamp ~= nil and name ~= nil and body ~= nil).to_be(true)
	expect((stamp :: number) >= (name :: number)).to_be(true)
	expect((stamp_x :: number) > (name_x :: number)).to_be(true)
	expect((stamp :: number) < (body :: number)).to_be(true)
	expect(app:count('role:button "Copy message"')).to_be(0)
	-- The action row keeps its class for plugins, in the header band.
	expect(app:has('.message-bot-speech >> .message-actions')).to_be(true)
	-- The person's prompt has its time above its bubble on hover.
	app:hover('~"Morning, Ada"')
	app:frames(10)
	expect(app:has('#transcript >> "9:02 AM"')).to_be(true)
	local prompt_tree: string = app:tree("#transcript")
	local _, prompt = at(prompt_tree, '"Morning, Ada')
	local _, prompt_stamp = at(prompt_tree, '"9:02 AM"')
	expect(prompt ~= nil and prompt_stamp ~= nil and prompt_stamp < prompt).to_be(true)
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
	-- It sits under the work at the card's foot, not beside the name.
	local card: string = app:tree(".message-bot-speech[1]")
	local function y_of(text: string, needle: string): number?
		for line in string.gmatch(text, "[^\n]+") do
			if string.find(line, needle, 1, true) then
				local _, y = line:match(" (%-?[%d%.]+),(%-?[%d%.]+) %d+x%d+")
				return tonumber(y)
			end
		end
		return nil
	end
	local name_y = y_of(card, '"Ada"')
	local work_y = y_of(card, '"Thought process"')
	local working_y = y_of(card, '"Working"')
	expect(name_y ~= nil and work_y ~= nil and working_y ~= nil).to_be(true)
	expect((working_y :: number) > (work_y :: number)).to_be(true)
	expect((working_y :: number) > (name_y :: number)).to_be(true)
	-- One card each (Ada's five replies, Umi's answer posted back, and Pond's two
	-- mails): its work isn't a speaker, and neither is the machinery's traffic.
	expect(app:count('.message-bot-speech')).to_be(9)
	-- Settled, the status goes with the turn: the card keeps the words only.
	app:set_state("test_bot_card_streaming", false)
	app:frames(30)
	expect(app:count('"Working"')).to_be(0)
	expect(app:has('.message-bot-speech >> ~"The parser fix is in"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a card's working lane goes with its turn: settled, it matches a card opened from history", function()
	local app = open()
	local last = app:count(".message-bot-speech")
	local function last_card_height(): number
		local first: string = string.match(app:tree(`.message-bot-speech[{last}]`), "[^\n]+") or ""
		local _, _, _, h = string.match(first, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
		return tonumber(h) :: number
	end
	local history = last_card_height()
	app:set_state("test_bot_card_last_streaming", true)
	app:frames(30)
	expect(app:has(`.message-bot-speech[{last}] >> "Working"`)).to_be(true)
	app:set_state("test_bot_card_last_streaming", false)
	app:frames(30)
	expect(app:count('"Working"')).to_be(0)
	expect(last_card_height()).to_be(history)
	expect(app:error()).to_be(nil)
end)

test("mail from another bot is its sender's card, on the page with no disclosure", function()
	local app = open()
	-- Pond's message and reply, each drawn where it stands: never the person's
	-- bubble, and no backstage row to open first (issue #112). The header names
	-- the sender on the card itself.
	expect(app:has('.message-bot-speech >> "Pond"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"the fixture needs the new name"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"anything else on the parser"')).to_be(true)
	expect(app:count('.message-bot-speech')).to_be(9)
	expect(app:count('.message-user')).to_be(1)
	expect(app:has('.message-backstage >> "wrote here"')).to_be(false)
	expect(app:has('.message-backstage >> "replied here"')).to_be(false)
	-- Only the machinery folds: three rows (a result, a wake, a failed result).
	expect(app:count('.message-backstage')).to_be(3)
	expect(app:error()).to_be(nil)
end)

test("mail the bot sent is its own card, saying where it went, and opens that chat", function()
	local app = open()
	-- (Issue #580: the outbound half of #112. Ada's card, by default — no
	-- disclosure — with the words it actually sent, the bot it sent them to,
	-- and a way into the chat they landed in.)
	expect(app:has('.message-bot-speech >> ~"Did the rename reach the notes?"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"sent to Pond"')).to_be(true)
	expect(app:has('role:button "Open Pond notes"')).to_be(true)
	-- It reads as the question before Pond's answer, in that order.
	expect(app:count('.message-bot-speech')).to_be(9)
	local question_y: number? = nil
	local answer_y: number? = nil
	for i = 1, app:count(".message-bot-speech") do
		local card: string = app:tree(`.message-bot-speech[{i}]`)
		local first = string.match(card, "[^\n]+") or ""
		local _, y = string.match(first, " (%-?[%d.]+),(%-?[%d.]+)")
		if string.find(card, "Did the rename reach the notes?", 1, true) then
			question_y = tonumber(y)
		end
		if string.find(card, "anything else on the parser", 1, true) then
			answer_y = tonumber(y)
		end
	end
	expect(question_y ~= nil and answer_y ~= nil).to_be(true)
	expect((question_y :: number) < (answer_y :: number)).to_be(true)
	app:click('role:button "Open Pond notes"')
	app:frames(10)
	expect(app:state("test_bot_open_chat")).to_be("bot-pond-notes|Pond notes")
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
	-- What the bot was given to read is Crosspond's prompt around the child's
	-- result (issue #434): not a person's prose, so the row has nothing to
	-- unfold and never paints it — the thread is read in its own chat.
	expect(app:has('.message-backstage >> role:button "Show details"')).to_be(false)
	expect(app:has('.message-backstage >> role:button "Hide details"')).to_be(false)
	expect(app:has('~"All green: the parser reads brackets"')).to_be(false)
	expect(app:has('~"A thread you started finished"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("what needs the person says so as it arrives, without unfolding the prompt", function()
	local app = open()
	-- The failed result is the fifth backstage row: it says what it wants in the
	-- warning ink, and it does not expand itself to the prompt the bot read
	-- (issue #434) — its thread is opened instead.
	expect(app:has('.message-backstage >> ~"the migration finished"')).to_be(true)
	expect(app:has('.message-backstage >> ~"Needs you"')).to_be(true)
	expect(app:count('"Needs you"')).to_be(1)
	expect(app:has('~"The schema dump timed out."')).to_be(false)
	expect(app:has('~"A thread you started failed"')).to_be(false)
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
	-- a turn), Ada's answer, Ada's sent mail (opens one, issue #580), Pond's
	-- reply (opens one), Ada's answer, Umi's answer, the wake (opens one),
	-- Ada's answer, the failed result (opens one), Ada's answer.
	expect(#all).to_be(12)
	local gaps = {}
	for i = 2, #all do
		table.insert(gaps, all[i].y - (all[i - 1].y + all[i - 1].h))
	end
	local want = { 8, 16, 8, 16, 16, 8, 8, 16, 8, 16, 8 }
	for i, gap in want do
		expect(near(gaps[i], gap)).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

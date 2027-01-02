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

-- The message menu opens a moment later; its choice acts and closes.
local function menu(app: any, target: string, pick: string)
	app:right_click(target)
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
	app:click(`role:menuitem "{pick}"`)
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
end

test("a person's message offers Reply, and the draft holds what it answers", function()
	local app = open("s2")
	-- (The lane is under the message on hover; Reply is in its right-click menu.)
	app:hover('~"Hello there"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(false)
	menu(app, '~"Hello there"', "Reply")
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
	menu(app, '~"Hi! What shall we work on?"', "Reply")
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

-- The pinned preview's box, and the pill's, from the test tree's first line
-- under a target: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

-- The curves the preview's top corners are made of (ds/tokens: the pill's
-- corner is 26, its edge 1, the chip inset beside and above 16, and a chip's
-- corner the pill's less both, 9).
local PILL_RADIUS, BORDER, CHIP_INSET, STRIP_RADIUS = 26, 1, 16, 9

-- Whether the strip's top corners sit inside the pill's: each corner circle
-- (its centre and radius) must lie within the pill's own, so the pill's
-- rounded clip cuts neither. (A half point of slack for the tree's rounding.)
local function corners_whole(sx: number, sy: number, sw: number, px: number, py: number, pw: number): boolean
	local r, R = STRIP_RADIUS, PILL_RADIUS
	local function inside(cx: number, cy: number, px0: number, py0: number): boolean
		local dx, dy = cx - px0, cy - py0
		return math.sqrt(dx * dx + dy * dy) + r <= R + 0.5
	end
	return inside(sx + r, sy + r, px + R, py + R) and inside(sx + sw - r, sy + r, px + pw - R, py + R)
end

-- The preview is a chip inset in the composer's surface (its sides and its
-- top), as the chips over the draft are: at the pill's minimum, normal and
-- wide widths its top corners keep their whole curve. (Flush to the pill's
-- top edge, as it was, the pill's own rounded clip cut both of them off.)
test("a pinned reply sits inset in the composer, its top corners whole at every width", function()
	for _, w in { 560, 900, 1400 } do
		local app = mount("chat_fixture.luau")
		app:resize(w, 700)
		app:command("go_s2")
		app:frames(30)
		menu(app, '~"Hello there"', "Reply")
		app:frames(20)
		local px, py, pw = bounds(app, "#composer-pill")
		local sx, sy, sw, sh = bounds(app, ".composer-reply")
		expect(sw > 0 and sh > 0).to_be(true)
		-- In from the shell on all three sides it meets.
		expect(sx - px).to_be(BORDER + CHIP_INSET)
		expect((px + pw) - (sx + sw)).to_be(BORDER + CHIP_INSET)
		expect(sy - py).to_be(BORDER + CHIP_INSET)
		-- Its corners are the pill's less its edge and that inset: the two
		-- curves run concentric, so neither cuts the other.
		expect(corners_whole(sx, sy, sw, px, py, pw)).to_be(true)
		expect(app:error()).to_be(nil)
	end
end)

-- A long excerpt gives way to the strip's width rather than growing it: the
-- words truncate, the cancel keeps its whole box inside the strip (so a press
-- lands), and calling it off leaves the draft.
test("a long pinned excerpt truncates inside the strip, its cancel in reach", function()
	local app = open("s2")
	app:set_state("chat.composer.reply", {
		id = "x9",
		role = "assistant",
		excerpt = "the label parses in one pass now, and the fuzz run came back clean on every target it reached before the second pass landed",
		createdAt = 1700000000000,
	})
	app:frames(30)
	local px, py, pw = bounds(app, "#composer-pill")
	local sx, sy, sw, sh = bounds(app, ".composer-reply")
	local cx, cy, cw, ch = bounds(app, '.composer-reply >> role:button "Cancel the reply"')
	local ex, _, ew = bounds(app, '.composer-reply >> ~"the label parses"')
	-- The strip stays the pill's less its edge and the chip inset on each
	-- side, and the cancel sits whole in it.
	expect(sw).to_be(pw - BORDER * 2 - CHIP_INSET * 2)
	expect(cx >= sx and cx + cw <= sx + sw).to_be(true)
	expect(cy >= sy and cy + ch <= sy + sh).to_be(true)
	-- The excerpt ends where the cancel begins: truncated, never run past it.
	expect(ex >= sx and ex + ew <= cx).to_be(true)
	app:click('.composer-reply >> role:button "Cancel the reply"')
	app:frames(20)
	expect(app:has(".composer-reply")).to_be(false)
	expect(app:error()).to_be(nil)
end)


-- Where the reference sits (issue #111): inside the person's own bubble, over
-- the words, so the reference and the answer read as one message box — never
-- over the row at the transcript's left edge. A bot's card keeps its strip
-- over the card, and a prompt that answers nothing keeps its bubble as it was.

-- The prompt rows that answer something (x3, x5) carry the strip in their
-- bubble; the answer a turn got (x4, a bot's card) keeps its own over the
-- card. (A bubble is found by its class, not an id: the tree prints no line
-- for a plain box, and an id on it would name it to the reader.)
--
-- The strip is stretched between the bubble's inside edges, so the bubble's
-- box is the strip's, less the bubble's air on each side: 16 beside, 10 above
-- (ds/user_message's padding), and its words beginning below it.
test("a prompt that answers one wears its reference inside its own bubble", function()
	local app = open("s2")
	app:command("reply_given")
	app:frames(30)
	expect(app:count(".message-reply-ref")).to_be(3)
	expect(app:count(".message-bubble >> .message-reply-ref")).to_be(2)
	-- (The reader hears the same words as before: the strip keeps its label.)
	expect(app:has('#x3 >> .message-bubble >> role:button "Answering the agent: It did: the label parses in one pass now."')).to_be(true)
	local rx, ry, rw, rh = bounds(app, '#x3 >> .message-bubble >> .message-reply-ref')
	local tx, ty, tw = bounds(app, '#x3 >> .message-bubble >> ~"And the fuzz run?"')
	-- The words start in the bubble's own air, under the strip and its air:
	-- the message reads as one box, not a strip beside a card.
	expect(rx).to_be(tx)
	expect(ty - (ry + rh)).to_be(6)
	local px, py, pw = bounds(app, "#x3")
	app:hover('#x3 >> ~"And the fuzz run?"')
	app:frames(10)
	local _, sy, _, sh = bounds(app, '#x3 >> "9:07 AM"')
	expect(sy - py).to_be(0)
	expect(ry - (sy + sh)).to_be(18)
	expect(tx + tw < rx + rw).to_be(true)
	-- The bubble still stops inside the transcript's four fifths, held by the
	-- row's right edge — the strip widens it no further.
	expect(rw + 32 <= pw * 0.8).to_be(true)
	expect(rx + rw + 16 <= px + pw).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- A prompt that answers nothing is what it was: its bubble hugs its words,
-- with only the bubble's own air above them.
test("a prompt that answers nothing keeps its bubble as it was", function()
	local app = open("s2")
	expect(app:has("#x1 >> .message-bubble >> .message-reply-ref")).to_be(false)
	local px, py, pw = bounds(app, "#x1")
	local tx, ty, tw = bounds(app, '#x1 >> .message-bubble >> ~"Hello there"')
	app:hover('#x1 >> ~"Hello there"')
	app:frames(10)
	local _, sy, _, sh = bounds(app, '#x1 >> "9:02 AM"')
	-- Its time sits above its bubble; the bubble hugs its words: 16 either
	-- side, 10 over them.
	expect(sy - py).to_be(0)
	expect(ty - (sy + sh)).to_be(18)
	expect(tx + tw + 16).to_be(px + pw)
	expect(app:error()).to_be(nil)
end)

-- Narrow and wide alike: the strip stays attached to the bubble and gives way
-- to its width — the excerpt truncates inside it rather than running past it
-- or widening the bubble out of its four fifths.
test("narrow and wide transcripts keep the reference in the bubble, its excerpt inside", function()
	for _, w in { 560, 1400 } do
		local app = mount("chat_fixture.luau")
		app:resize(w, 700)
		app:command("go_s2")
		app:frames(30)
		app:command("reply_given")
		app:frames(30)
		local rx, ry, rw, rh = bounds(app, '#x5 >> .message-bubble >> .message-reply-ref')
		local ex, _, ew = bounds(app, '#x5 >> .message-bubble >> ~"the message this device never got"')
		local px, py, pw = bounds(app, "#x5")
		app:hover('#x5 >> .message-bubble >> ~"the message this device never got"')
		app:frames(10)
		local _, sy, _, sh = bounds(app, '#x5 >> "9:09 AM"')
		-- The excerpt inside the strip, the strip inside the bubble (its air
		-- either side), the bubble inside the row and its four fifths.
		expect(ex >= rx and ex + ew <= rx + rw).to_be(true)
		expect(sy - py).to_be(0)
		expect(ry - (sy + sh)).to_be(18)
		expect(rw + 32 <= pw * 0.8).to_be(true)
		expect(rx >= px + 16 and rx + rw + 16 <= px + pw).to_be(true)
		expect(app:error()).to_be(nil)
	end
end)

-- Taken from inside the bubble, the strip still goes back to what it answers
-- and marks it a moment.
test("a click on the reference in a bubble goes back to what it answers", function()
	local app = open("s2")
	app:command("reply_given")
	app:frames(30)
	expect(app:count(".message-flash")).to_be(0)
	app:click('#x3 >> .message-bubble >> .message-reply-ref')
	app:frames(10)
	expect(app:count(".message-flash")).to_be(1)
	expect(app:error()).to_be(nil)
end)

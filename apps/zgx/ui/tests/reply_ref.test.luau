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
		app:hover('~"Hello there"')
		app:frames(10)
		app:click(".message-reply-action")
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


-- The message rail (ds/message_rail): a tick per prompt along the
-- transcript's trailing edge, inboard of the scrollbar; hovering a tick
-- shows its prompt and reply opening to the left; clicking it jumps there;
-- it stays away below 768 px and for a chat with fewer than two exchanges.

local function settle(app: any)
	app:frames(12)
end

local function open(app: any, id: string)
	app:command(`go_{id}`)
	settle(app)
end

-- A box from the test tree's first line under `target`: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

-- The y, w, h of the row with `id` in the transcript, or nil.
local function row_box(app: any, id: string): (number?, number?, number?)
	for line in app:tree("#transcript"):gmatch("[^\n]+") do
		if line:find(`#{id} article`, 1, true) then
			local y, w, h = line:match(" %-?%d+,(%-?%d+) (%d+)x(%d+)")
			return tonumber(y), tonumber(w), tonumber(h)
		end
	end
	return nil, nil, nil
end

test("a chat's prompts make a message rail inboard of its scrollbar", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	open(app, "s1")
	expect(app:wait('~"Question number 30"', { timeout_ms = 2000 })).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#message-rail")
	local sx, sy, sw, sh = bounds(app, "#transcript-rail")
	expect(rw).to_be(32)
	expect(rh > 0).to_be(true)
	-- Along the transcript's band, inboard of the floating scrollbar.
	expect(rx + rw <= sx).to_be(true)
	expect(ry >= sy).to_be(true)
	expect(ry + rh <= sy + sh).to_be(true)
	expect(app:has("#message-rail-band")).to_be(false)
	expect(app:has("#message-rail-card")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("hovering the rail opens a preview card to its left, inside the band", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	open(app, "s1")
	expect(app:wait('~"Question number 30"', { timeout_ms = 2000 })).to_be(true)
	app:hover("#message-rail")
	app:frames(8)
	expect(app:has("#message-rail-card")).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#message-rail")
	local cx, cy, cw, ch = bounds(app, "#message-rail-card")
	expect(cw).to_be(280)
	expect(cx + cw <= rx).to_be(true)
	-- Clear of the titlebar above and the composer's foot below.
	expect(cy >= ry and cy + ch <= ry + rh).to_be(true)
	local tree = app:tree("#message-rail-card")
	expect(tree).to_contain("Question number 16: how does part 16 work?")
	expect(tree).to_contain("Part 16 works like this.")
	-- Leaving the rail puts the card away.
	app:hover("#transcript")
	app:frames(8)
	expect(app:has("#message-rail-card")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("clicking a tick jumps the transcript to that prompt", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	open(app, "s1")
	expect(app:wait('~"Question number 30"', { timeout_ms = 2000 })).to_be(true)
	-- It opens at the end, so the early prompt is off screen.
	expect(app:has("#u16")).to_be(false)
	app:hover("#message-rail")
	app:frames(8)
	local n = tonumber(app:tree("#message-rail-card"):match("Question number (%d+)"))
	expect(n).never.to_be_nil()
	local id = `u{n :: number}`
	app:click("#message-rail")
	settle(app)
	local y, w, h = row_box(app, id)
	expect(y).never.to_be_nil()
	expect(y ~= nil and y >= 38 and y + (h or 0) <= 711).to_be(true)
	expect(w ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the message rail hides below 768 px and for one exchange", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	open(app, "s1")
	expect(app:wait('~"Question number 30"', { timeout_ms = 2000 })).to_be(true)
	expect(app:has("#message-rail")).to_be(true)
	-- The 48rem floor: narrower than 768 px, no rail.
	app:resize(700, 800)
	app:frames(10)
	expect(app:has("#message-rail")).to_be(false)
	app:resize(1000, 800)
	app:frames(10)
	expect(app:has("#message-rail")).to_be(true)
	-- s2 holds one exchange: one tick is no map.
	open(app, "s2")
	expect(app:wait('~"Hi! What shall we work on?"', { timeout_ms = 2000 })).to_be(true)
	expect(app:has("#message-rail")).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- A draft waiting in the chat a bot row's `+` would open (issue #800): the
-- `+` reuses the bot's empty chat (issue #212, `bot_sections.empty_chat`),
-- and a composer draft put away in that chat — or out in it now — shows as
-- a small round dot over the `+`'s top-right corner, out of the flow, so
-- the `+` itself never moves for it. On ui/shell_fixture.luau
-- (`fixture.bot_empty_chat`: Umi's empty chat `bot-umi-empty`, beside
-- `fixture.bot_chats`' Umi; the draft fixtures drive screens/chat/shared's
-- `show`, as a person leaving the chat would).

local SIDE = "#shell-sidebar"
local PLUS = "#bot-new-chat-umi"
local DOT = "#bot-new-chat-draft-umi"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_empty_chat")
	app:frames(30)
	return app
end

-- A box from the test tree's first line under `target`: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a bot row's `+` has no draft dot while the chat it opens has no draft", function()
	local app = open()
	expect(app:has(PLUS)).to_be(true)
	expect(app:has(DOT)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a draft put away in the chat `+` opens puts a dot over the `+`'s top-right corner", function()
	local app = open()
	local px, py, pw, ph = bounds(app, PLUS)
	app:command("fixture.bot_empty_chat_draft")
	app:frames(30)
	expect(app:has(DOT)).to_be(true)
	-- (Small and round, in the `+`'s top-right: inside its box's right edge
	-- and upper half, six points across.)
	local dx, dy, dw, dh = bounds(app, DOT)
	expect(dw).to_be(6)
	expect(dh).to_be(6)
	expect(dx + dw <= px + pw).to_be(true)
	expect(dy < py + ph / 2).to_be(true)
	-- (Out of the flow: the `+` stands where it stood without the dot.)
	local qx, _, qw, _ = bounds(app, PLUS)
	expect(qx).to_be(px)
	expect(qw).to_be(pw)
	expect(app:error()).to_be(nil)
end)

test("a draft still out in the chat `+` opens puts the dot there too", function()
	local app = open()
	app:command("fixture.bot_empty_chat_draft_showing")
	app:frames(30)
	expect(app:has(DOT)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("clearing the draft takes the `+`'s dot away", function()
	local app = open()
	app:command("fixture.bot_empty_chat_draft")
	app:frames(30)
	expect(app:has(DOT)).to_be(true)
	app:command("fixture.bot_empty_chat_draft_clear")
	app:frames(30)
	expect(app:has(DOT)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("no dot on another bot's `+` for Umi's draft", function()
	local app = open()
	app:command("fixture.bot_empty_chat_draft")
	app:frames(30)
	expect(app:has(DOT)).to_be(true)
	expect(app:has("#bot-new-chat-draft-sora")).to_be(false)
	expect(app:error()).to_be(nil)
end)

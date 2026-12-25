-- A message's right-click menu (issue #709): Reply, Copy, Fork and Mark unread, and
-- no Reply drawn directly on its lane. Copy copies the message's words; Mark
-- unread marks the chat unread from that message and draws the transcript's
-- unread separator above it.
--
-- On ui/chat_fixture.luau (s2, the Short chat).

local function open(chat: string): any
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command(`go_{chat}`)
	app:frames(30)
	return app
end

-- The menu's rows drawn now (a closed menu's rows say `hidden`).
local function names(app: any): { string }
	local out: { string } = {}
	local text = app:tree()
	for line in string.gmatch(text, "[^\n]+") do
		local name = line:match('menuitem "([^"]*)"')
		if name and not string.find(line, "hidden", 1, true) then
			table.insert(out, name)
		end
	end
	return out
end

local function menu(app: any, target: string)
	app:right_click(target)
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
end

local function pick(app: any, name: string)
	app:click("role:menuitem \"" .. name .. "\"")
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
end

test("a message's right-click menu has Reply, Copy, Fork and Mark unread, in that order", function()
	local app = open("s2")
	menu(app, '~"Hi! What shall we work on?"')
	expect(table.concat(names(app), " | ")).to_be("Reply | Copy message | Fork | Mark unread")
	pick(app, "Reply")
	app:frames(20)
	expect(app:has('.composer-reply >> ~"Replying to the agent"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Hi! What shall we work on?”"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Copy in the message menu copies the message's words", function()
	local app = open("s2")
	menu(app, '~"Hi! What shall we work on?"')
	pick(app, "Copy message")
	expect(app:clipboard()).to_be("Hi! What shall we work on?")
	expect(app:has('role:button "Copy message"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Mark unread marks the chat from the message and draws the unread separator there", function()
	local app = open("s2")
	expect(app:count(".message-unread-separator")).to_be(0)
	menu(app, '~"Hi! What shall we work on?"')
	pick(app, "Mark unread")
	app:frames(20)
	expect(app:state("calls")).to_contain("mark_unread:s2:x2")
	expect(app:count(".message-unread-separator")).to_be(1)
	expect(app:has('#transcript >> .message-unread-separator >> ~"Unread"')).to_be(true)
	-- (Between the message before it and the message marked unread.)
	local function box(target: string): { x: number, y: number, w: number, h: number }
		local line = string.match(app:tree(target), "[^\n]+") or ""
		local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
		return { x = tonumber(x) or 0, y = tonumber(y) or 0, w = tonumber(w) or 0, h = tonumber(h) or 0 }
	end
	local sep, said = box(".message-unread-separator"), box('#transcript >> ~"Hi! What shall we work on?"')
	expect(sep.y < said.y).to_be(true)
	expect(sep.y > box('#transcript >> ~"Hello there"').y).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a person's settled message offers Delete in its menu", function()
	local app = open("s2")
	menu(app, '~"Hello there"')
	expect(table.concat(names(app), " | ")).to_be("Reply | Copy message | Fork | Mark unread | Delete message")
	pick(app, "Delete message")
	app:frames(20)
	expect(app:has('~"Delete this message?"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

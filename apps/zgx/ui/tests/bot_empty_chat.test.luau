-- A new bot chat's empty screen (no messages yet): its bot's face (48pt) and
-- name (20pt) stacked at the page's centre, with no description or hint
-- chips (mock A). Only a bot's own chat shows it: a plain chat, a thread, a
-- loading chat and a chat with messages show nothing of the sort. On
-- ui/shell_fixture.luau (`fixture.bot_chats`: Umi's row with "Wiki articles"
-- under it, beside the person's own chats).

local SIDE = "#shell-sidebar"
local BOT_CHAT = "#bot-chat-bot-umi-2"

local function bot_session(id: string, opts: any?): any
	local o = opts or {}
	return {
		session = {
			id = id,
			state = o.state or "ready",
			title = "Wiki articles",
			project = "atlas",
			device = "mac",
			bot = if o.bot then o.bot else "umi",
			bot_thread = o.bot_thread,
			harness = "claude-code",
			model = "claude-code/opus-4.5",
			effort = "high",
			access = "full",
		},
		messages = o.messages or {},
	}
end

local function open(chats: any, with_bots: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	if with_bots ~= false then
		app:command("fixture.bot_chats")
		app:frames(30)
	end
	app:set_state("fixture.chats", chats or {})
	app:frames(30)
	return app
end

-- A node's box, from its tree's first line: x, y, w, h.
local function box(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = string.match(line, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
	expect(x ~= nil).to_be(true)
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a new bot chat shows its bot's avatar and name centred on the empty page", function()
	local app = open({ ["bot-umi-2"] = bot_session("bot-umi-2") })
	app:click(BOT_CHAT)
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2")
	expect(app:has("#chat-bot-empty")).to_be(true)
	expect(app:has('#chat-bot-empty >> ~"Umi"')).to_be(true)
	-- The face is 48pt across; the name stands under it, 16pt below.
	local ax, ay, aw, ah = box(app, "#chat-bot-empty-avatar")
	expect(aw).to_be(48)
	expect(ah).to_be(48)
	local nx, ny, nw, nh = box(app, "#chat-bot-empty-name")
	expect(ny >= ay + ah).to_be(true)
	expect(math.abs(ny - (ay + ah) - 16) <= 1).to_be(true)
	-- Centred in the page: horizontally on its middle, vertically near it.
	local px, py, pw, ph = box(app, "#shell-page")
	local left = math.min(ax, nx)
	local right = math.max(ax + aw, nx + nw)
	expect(math.abs((left + right) / 2 - (px + pw / 2)) <= 2).to_be(true)
	local cy = (ay + ny + nh) / 2
	expect(math.abs(cy - (py + ph / 2)) <= 40).to_be(true)
	-- No description and no hint chips: the name is the only word, and there
	-- is nothing to press inside the lockup.
	expect(app:has("#chat-bot-empty >> role:button")).to_be(false)
	local words = app:tree("#chat-bot-empty")
	expect(words).to_contain("Umi")
	expect(words).never.to_contain("新しいチャット")
	expect(app:error()).to_be(nil)
end)

test("a plain chat's empty screen shows no bot lockup", function()
	local app = open({
		a2 = {
			session = { id = "a2", state = "ready", title = "Write the docs", project = "atlas", device = "mac" },
			messages = {},
		},
	}, false)
	app:click(`{SIDE} >> role:button "Write the docs"`)
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("a2")
	expect(app:has("#chat-bot-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a bot chat with messages shows no bot lockup", function()
	local app = open({
		["bot-umi-2"] = bot_session("bot-umi-2", {
			messages = { { id = "m1", role = "user", text = "Hello Umi" } },
		}),
	})
	app:click(BOT_CHAT)
	app:frames(30)
	expect(app:has('#chat-session >> ~"Hello Umi"')).to_be(true)
	expect(app:has("#chat-bot-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a loading bot chat shows no bot lockup", function()
	local app = open({
		["bot-umi-2"] = bot_session("bot-umi-2", { state = "loading" }),
	})
	app:click(BOT_CHAT)
	app:frames(60)
	expect(app:has("#chat-bot-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a bot thread's empty screen shows no bot lockup", function()
	local app = open({
		["bot-umi-2"] = bot_session("bot-umi-2", { bot_thread = true }),
	})
	app:click(BOT_CHAT)
	app:frames(30)
	expect(app:has("#chat-bot-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

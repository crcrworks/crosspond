-- A bot's chats under its row, as a tree (issue #180): the bot's own row, its
-- main conversation first, any chat made under it next, and each chat's
-- threads nested under the chat that started them — not flattened into the
-- person's list of chats. The `+` on a bot's row makes one more chat and opens
-- it. On the shell in ui/shell_fixture.luau, whose `fixture.bot_chats` gives
-- Umi a second chat with a thread of its own.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:frames(30)
	return app
end

-- The sidebar's rows top to bottom, each with where its own first glyph or
-- letter stands (its level's indent) and its y.
type Row = { label: string, y: number, lead: number }
local function rows(app: any): { Row }
	local out: { Row } = {}
	local cur: Row? = nil
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		local label = line:match(' button "([^"]+)"')
		if label then
			cur = nil
			local y = tonumber(line:match(" %-?%d+,(%-?%d+) ") :: string)
			if y then
				cur = { label = label, y = y, lead = -1 }
				table.insert(out, cur :: Row)
			end
		elseif cur and (cur :: Row).lead < 0 then
			local x = line:match(" (%-?%d+),%-?%d+ %d+x%d+")
			if x and (line:find(" img ", 1, true) or line:find(' text "', 1, true)) then
				(cur :: Row).lead = tonumber(x) :: number
			end
		end
	end
	table.sort(out, function(a, b)
		return a.y < b.y
	end)
	return out
end

local function row(app: any, label: string): Row?
	for _, r in rows(app) do
		if r.label == label then
			return r
		end
	end
	return nil
end

local function labels(app: any): string
	local out = {}
	for _, r in rows(app) do
		table.insert(out, r.label)
	end
	return table.concat(out, ",")
end

-- A node's box, from its tree line: x, y, w, h.
local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end
-- Where a row's own glyph stands: the first image inside it (a chat's icon).
local function glyph_x(app: any, row: string): number
	return tonumber(app:tree(row):match(" img ([%-%d.]+),") :: string) :: number
end

test("a bot's row carries its chats, its main conversation first, and each chat's threads under it", function()
	local app = open()
	-- (The bot's row, its main conversation, the thread its conversation
	-- started, then the next bot's row and the same again under it: the
	-- second chat and its own thread. Each under the one that made it, in the
	-- list's order — never a chat of the person's beside them.)
	expect(labels(app)).to_contain("Sora,New chat with this bot,Sora's conversation,Audit the parser,Umi,New chat with this bot,Umi's conversation,Wiki articles,Ingest the wiki")
	-- (Its chat's thread hangs under the chat, not under the bot: both rows
	-- are there, in that order. How far each level stands in is the
	-- screenshot's to say — a row's own box starts at the sidebar's inset at
	-- every level, so the tree's lines are what a person reads.)
	expect(row(app, "Umi's conversation") ~= nil).to_be(true)
	expect(row(app, "Wiki articles") ~= nil).to_be(true)
	expect(row(app, "Ingest the wiki") ~= nil).to_be(true)
	-- (A chat and a thread of a bot's are not rows of the person's own list
	-- beside the bot: each is written once.)
	expect(app:count('~"Wiki articles"')).to_be(1)
	expect(app:count('~"Ingest the wiki"')).to_be(1)
	-- (Each of the bot's chats says what it is: the bot's own row, the chat's
	-- conversation, and nothing of another bot's.)
	expect(app:has("#bot-chat-bot-umi-2")).to_be(true)
	expect(app:has("#bot-thread-bot-umi-2-t1")).to_be(true)
	expect(app:has("#bot-new-chat-umi")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a chat of a bot opens that chat, and a thread of it opens the thread", function()
	local app = open()
	app:click("#bot-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2")
	-- (Opening a chat of the bot is opening a session like any other: its row
	-- is the one picked out, not only the main conversation's.)
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	app:click("#bot-thread-bot-umi-2-t1")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2-t1")
	expect(app:state("shell_selected")).to_be("bot-umi-2-t1")
	expect(app:error()).to_be(nil)
end)

test("the `+` on a bot's row makes one more chat of it, and opens it", function()
	local app = open()
	-- (The chat it makes is the bot's: a conversation of its own, listed under
	-- the bot as soon as the engine has it.)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(app:state("calls")).to_contain("new_bot_chat:umi")
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a row's branch in a bot's tree ends at the row's own mark, at every depth", function()
	local app = open()
	-- (The arm off the trunk stops where the row starts — at a chat's glyph,
	-- and at a thread's words, which lead with no glyph — so no line is drawn
	-- across the glyph and no tip stands under the words. The line is the
	-- row's own height, from its top: the connector, the mark and the row are
	-- one, whatever the depth.)
	local function one_row(row: string, line: string, mark: number)
		local r, l = box(app, row), box(app, line)
		expect(l.x + l.w).to_be(mark)
		expect(l.y).to_be(r.y)
		expect(l.h).to_be(r.h)
	end
	-- (A bot's main conversation, the chat made under it, and that chat's
	-- thread a level further in.)
	one_row("#bot-chat-bot-umi", "#bot-chat-bot-umi-line", glyph_x(app, "#bot-chat-bot-umi"))
	one_row("#bot-chat-bot-umi-2", "#bot-chat-bot-umi-2-line", glyph_x(app, "#bot-chat-bot-umi-2"))
	one_row("#bot-thread-bot-umi-2-t1", "#bot-thread-bot-umi-2-t1-line", box(app, "#bot-thread-bot-umi-2-t1-words").x)
	expect(app:error()).to_be(nil)
end)

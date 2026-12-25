-- A bot's chats under its row, as a tree (issues #180, #425): the bot's own
-- row and every chat the person talks to it in — chats only, never a thread
-- of theirs (issue #211: a thread is an execution internal, read in the chat
-- that started it). Since Phase 3 no chat is "the main one": the row is
-- the bot and a click on it opens its Dashboard, and all the person's chats
-- with it hang under the row. The `+` on a bot's row makes one more chat and
-- opens it, or opens a chat that already has nothing said in it (issue #212:
-- `+` cannot be spammed into empty chats). On the shell in
-- ui/shell_fixture.luau, whose `fixture.bot_chats` gives Umi two chats and
-- seeds threads under both bots, and whose `fixture.bot_tree_shapes` gives a
-- bot with no chat this device has, one with a single chat and one with
-- several (issue #212), and whose `fixture.bot_chat_order` gives a bot chats
-- in the order the engine lists them, tied moves and all (issue #259).
-- `fixture.bot_many_chats` gives Umi forty additional chats to fill a narrow
-- sidebar's scroll viewport.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:frames(30)
	return app
end

-- The same, with a bot of each chat count (issue #212): none, one, several.
local function shapes(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_tree_shapes")
	app:frames(30)
	return app
end

-- The same, with a bot's chats listed as the engine lists them (issue #259).
local function ordered(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chat_order")
	app:frames(30)
	return app
end

local function collapsed_many_bot_chats(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 560)
	app:frames(30)
	app:command("fixture.bot_many_chats")
	app:frames(30)
	return app
end

local function many_bot_chats(): any
	local app = collapsed_many_bot_chats()
	-- (Its first five show, the rest fold under "Show 36 more" (issue #797):
	-- opened here for the scroll tests, which need the whole tall tree.)
	app:scroll("#sidebar-bots-scroll", 10000)
	app:frames(10)
	app:click("#bot-more-umi")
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
			-- (A bot's tree line is a fold control beside its rows, not one
			-- of the rows this list reads, issue #1086.)
			local band = string.match(label, "^Collapse .* conversations$") ~= nil
			cur = nil
			local y = tonumber(line:match(" %-?%d+,(%-?%d+) ") :: string)
			if y and not band then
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

local function tab(app: any, name: string)
	app:click(`#sidebar-tabs >> role:radio "{name}"`)
	app:frames(30)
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
-- Where an image of a given size stands vertically inside a node: a row's
-- glyph, the state beside its words, or its unread badge.
local function image_y(app: any, target: string, size: number): number?
	for line in app:tree(target):gmatch("[^\n]+") do
		local y = line:match(" img %-?%d+,(%-?%d+) " .. size .. "x" .. size .. "$")
		if y then
			return tonumber(y)
		end
	end
	return nil
end
-- How many times a word stands in the fixture's calls.
local function times(calls: string, word: string): number
	local n, at = 0, 1
	while true do
		local found = calls:find(word, at, true)
		if not found then
			return n
		end
		n += 1
		at = found + #word
	end
end

test("a bot's row carries its chats, and no thread is a row of the tree", function()
	local app = open()
	-- (The bot's row and the chats under it — every one the person talks to
	-- the bot in, with no "main" among them (issue #425's Phase 3); never a
	-- thread of either. Threads are execution internals (issue #211), so
	-- neither the ones the fixture seeds under these chats nor the person's
	-- list holds a row of one.)
	expect(labels(app)).to_contain(
		"Sora,New chat with this bot,Sora's conversation,Umi,New chat with this bot,Umi's conversation,Wiki articles"
	)
	expect(row(app, "Umi's conversation") ~= nil).to_be(true)
	expect(row(app, "Sora's conversation") ~= nil).to_be(true)
	expect(row(app, "Background")).to_be(nil)
	expect(app:has("#bot-chat-bot-inbox-umi")).to_be(false)
	expect(row(app, "Wiki articles") ~= nil).to_be(true)
	-- (A chat of a bot's is not a row of the person's own list beside the bot:
	-- written once, under the bot.)
	expect(app:count('~"Wiki articles"')).to_be(1)
	-- (Its threads are under no row, neither title nor a row of the shape.)
	expect(app:has('~"Audit the parser"')).to_be(false)
	expect(app:has('~"Ingest the wiki"')).to_be(false)
	expect(app:has(".bot-thread-row")).to_be(false)
	-- (Each of the bot's chats says what it is: the bot's own row, the chat's
	-- conversation, and nothing of another bot's.)
	expect(app:has("#bot-chat-bot-umi-2")).to_be(true)
	expect(app:has("#bot-thread-bot-umi-2-t1")).to_be(false)
	expect(app:has("#bot-thread-bot-sora-t1")).to_be(false)
	expect(app:has("#bot-new-chat-umi")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's chats fold after five, with Show N more, Show less and the keyboard step in step", function()
	local app = collapsed_many_bot_chats()
	app:resize(1200, 1000)
	app:frames(30)
	-- (The newest five (issue #797): the rest folded under the pager.)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-4")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-5")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 36 more"')).to_be(true)
	-- (The folded chats are not in the ⌃Tab step or the Shift-click picks.)
	local folded = table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")
	expect(folded:find("bot-umi-4", 1, true) ~= nil).to_be(true)
	expect(folded:find("bot-umi-5", 1, true)).to_be(nil)
	-- (Shown: all of them, with Show less and the fold remembered.)
	app:click("#bot-more-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(true)
	expect(app:has('#bot-more-umi >> "Show less"')).to_be(true)
	expect(((app:state("shell_sidebar_expanded") :: any) or {})["bot:umi"]).to_be(true)
	local opened = table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")
	expect(opened:find("bot-umi-40", 1, true) ~= nil).to_be(true)
	-- (Folded again: the first five and the pager return.)
	app:scroll("#sidebar-bots-scroll", 10000)
	app:frames(10)
	app:click("#bot-more-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 36 more"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's chat row wash starts past the tree line, so selecting or hovering never covers it", function()
	local app = open()
	local GUTTER = 21
	local branch = box(app, "#bot-branch-umi")
	local row = box(app, "#bot-chat-bot-umi-2")
	local line = box(app, "#bot-chat-bot-umi-2-line")
	-- (The row's wash begins after the 21-point gutter the trunk stands in;
	-- the line runs through that gutter, 6 points left of the wash, and is
	-- never under it, issue #1086.)
	expect(row.x).to_be(branch.x + GUTTER)
	expect(row.x > branch.x + 15).to_be(true)
	expect(line.x).to_be(branch.x)
	expect(line.y).to_be(row.y)
	expect(line.h).to_be(row.h)
	-- (Selected, the wash still starts at the same place, leaving the line
	-- clear; the opened chat is the one marked.)
	app:click("#bot-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	expect(box(app, "#bot-chat-bot-umi-2").x).to_be(branch.x + GUTTER)
	expect(box(app, "#bot-chat-bot-umi-2-line").x).to_be(branch.x)
	-- (Hovered, the row's own wash still stops at the gutter: its archive
	-- corner shows while the line's band keeps the pointer out of the row.)
	app:hover("#bot-chat-bot-umi-2")
	app:frames(10)
	expect(app:has('#bot-chat-bot-umi-2 >> role:button "Archive"')).to_be(true)
	expect(box(app, "#bot-chat-bot-umi-2").x).to_be(branch.x + GUTTER)
	expect(app:error()).to_be(nil)
end)

test("a bot's tree line is a wide fold band; hovering highlights it and clicking folds every chat; an arrow at the row's left reopens", function()
	local app = open()
	local branch = box(app, "#bot-branch-umi")
	local avatar = box(app, "#bot-avatar-umi")
	local first = box(app, "#bot-chat-bot-umi")
	local last = box(app, "#bot-chat-bot-umi-2")
	local band = box(app, "#bot-tree-umi")
	-- (The bot's avatar is a 22-point circle, its row's fixed leading face.)
	expect(avatar.w).to_be(22)
	expect(avatar.h).to_be(22)
	-- (The hit band is the whole 21-point gutter around the one-point trunk,
	-- from the first chat to the last chat, not the line alone: a wide target
	-- that is easy to land on (issue #1086).)
	expect(band.x).to_be(branch.x)
	expect(band.w).to_be(21)
	expect(band.y).to_be(first.y)
	expect(band.h).to_be(last.y + last.h - first.y)
	-- (Resting on the band lights the line's band, not the chat rows: no
	-- chat's archive corner comes up under it.)
	app:hover("#bot-tree-umi")
	app:frames(10)
	expect(app:has('#bot-chat-bot-umi >> role:button "Archive"')).to_be(false)
	expect(app:has('#bot-chat-bot-umi-2 >> role:button "Archive"')).to_be(false)
	-- (A click folds all of Umi's chats away — and only Umi's — without
	-- opening the bot's Dashboard or a chat.)
	app:click("#bot-tree-umi")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has("#bot-chat-bot-umi")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-2")).to_be(false)
	expect(app:has("#bot-tree-umi")).to_be(false)
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	expect(box(app, "#bot-branch-umi").h).to_be(30)
	local chats = table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")
	expect(chats:find("bot-umi-2", 1, true)).to_be(nil)
	-- (Folded, the arrow sits at the Bot row's very left — where the row
	-- starts — and clicking it opens the chats again without opening the
	-- Dashboard.)
	local arrow = box(app, "#bot-expand-umi")
	expect(arrow.x).to_be(branch.x)
	expect(arrow.x + arrow.w < box(app, "#bot-new-chat-umi").x).to_be(true)
	expect(app:has('#bot-expand-umi >> role:img')).to_be(true)
	-- (Its glyph is the pager chevron's quiet 12 points, not the 14-point
	-- default: it fits beside the row instead of standing out from it.)
	local glyph = box(app, '#bot-expand-umi >> role:img')
	expect(glyph.w).to_be(12)
	expect(glyph.h).to_be(12)
	-- (Folding leaves the bot's own avatar the same size it had open.)
	local folded_avatar = box(app, "#bot-avatar-umi")
	expect(folded_avatar.w).to_be(avatar.w)
	expect(folded_avatar.h).to_be(avatar.h)
	app:click("#bot-expand-umi")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has("#bot-expand-umi")).to_be(false)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-2")).to_be(true)
	expect(app:has("#bot-tree-umi")).to_be(true)
	local reopened = table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")
	expect(reopened:find("bot-umi-2", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("folding a bot is separate from Show N more, and reopening restores the same displayed count", function()
	local app = collapsed_many_bot_chats()
	app:resize(1200, 1000)
	app:frames(30)
	local function expanded_state(): any
		return (app:state("shell_sidebar_expanded") :: any) or {}
	end
	-- (Five chats and the pager, its Show N more state unset.)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-4")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-5")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 36 more"')).to_be(true)
	-- (The pager's chevron is 12 points: the collapsed bot arrow matches it.)
	local pager_chevron = box(app, '#bot-more-umi >> role:img')
	expect(pager_chevron.w).to_be(12)
	expect(pager_chevron.h).to_be(12)
	expect(expanded_state()["bot:umi"]).to_be(nil)
	-- (Folded: every chat and the pager are gone, and the pager's state was
	-- not touched.)
	app:click("#bot-tree-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-4")).to_be(false)
	expect(app:has("#bot-more-umi")).to_be(false)
	expect(expanded_state()["bot:umi"]).to_be(nil)
	-- (Reopened: the same five chats and the same Show N more pager return —
	-- the fold did not turn it into showing everything.)
	app:click("#bot-expand-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-4")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-5")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 36 more"')).to_be(true)
	expect(expanded_state()["bot:umi"]).to_be(nil)
	-- (Opened whole, then folded: the pager's state stays open through the
	-- fold, and reopening brings all the chats back, Show less and all.)
	app:scroll("#sidebar-bots-scroll", 10000)
	app:frames(10)
	app:click("#bot-more-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(true)
	expect(app:has('#bot-more-umi >> "Show less"')).to_be(true)
	expect(expanded_state()["bot:umi"]).to_be(true)
	app:scroll("#sidebar-bots-scroll", -10000)
	app:frames(10)
	app:click("#bot-tree-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(false)
	expect(app:has("#bot-more-umi")).to_be(false)
	expect(expanded_state()["bot:umi"]).to_be(true)
	app:click("#bot-expand-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(true)
	expect(app:has('#bot-more-umi >> "Show less"')).to_be(true)
	expect(expanded_state()["bot:umi"]).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's unread and running-thread chats stay past the folded five", function()
	local app = collapsed_many_bot_chats()
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_many_chats_flagged")
	app:frames(30)
	-- (The first five plus Umi chat 7 (unread) and Umi chat 9 (a running
	-- thread), in their own order — not moved to the top — while the rest
	-- still fold under the pager.)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-4")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-7")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-9")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-5")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-8")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 34 more"')).to_be(true)
	expect(row(app, "Umi chat 4").y < row(app, "Umi chat 7").y).to_be(true)
	expect(row(app, "Umi chat 7").y < row(app, "Umi chat 9").y).to_be(true)
	expect(row(app, "Umi chat 9").y < row(app, "Show 34 more").y).to_be(true)
	-- (The kept chats are in the ⌃Tab step and Shift-click picks; the folded
	-- ones are not.)
	local step = table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")
	expect(step:find("bot-umi-7", 1, true) ~= nil).to_be(true)
	expect(step:find("bot-umi-9", 1, true) ~= nil).to_be(true)
	expect(step:find("bot-umi-5", 1, true)).to_be(nil)
	-- (Shown whole, then folded again: the same kept chats remain.)
	app:click("#bot-more-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-5")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-40")).to_be(true)
	expect(app:has('#bot-more-umi >> "Show less"')).to_be(true)
	app:scroll("#sidebar-bots-scroll", 10000)
	app:frames(10)
	app:click("#bot-more-umi")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-7")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-9")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-5")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 34 more"')).to_be(true)
	-- (Read and settled, they fold back with the rest.)
	app:command("fixture.bot_many_chats_unflagged")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-7")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-9")).to_be(false)
	expect(app:has('#bot-more-umi >> "Show 36 more"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a tall bot tree scrolls to its last chat without displacing Chats", function()
	local app = many_bot_chats()
	local scroll = box(app, "#sidebar-bots-scroll")
	local foot = box(app, "#sidebar-foot")
	local last = box(app, "#bot-chat-bot-umi-40")
	expect(scroll.h > 0).to_be(true)
	-- (Bots owns the height between the tabs and the foot: Chats is hidden,
	-- not stacked beneath it.)
	expect((string.match(app:tree("#sidebar"), "^[^\n]+") or ""):find(" hidden", 1, true) ~= nil).to_be(true)
	expect(scroll.y + scroll.h <= foot.y).to_be(true)
	expect(last.y + last.h > scroll.y + scroll.h).to_be(true)
	-- Scrolling the actual viewport reaches the bottom row; the foot stays put.
	app:scroll("#sidebar-bots-scroll", 10000)
	app:frames(30)
	local scrolled = box(app, "#bot-chat-bot-umi-40")
	expect(scrolled.y + scrolled.h <= scroll.y + scroll.h).to_be(true)
	expect(scrolled.y >= scroll.y).to_be(true)
	expect(scrolled.y < last.y).to_be(true)
	expect(box(app, "#sidebar-foot").y).to_be(foot.y)
	-- (Chats, one click away, has the same full height for its own list.)
	tab(app, "Chats")
	expect(app:has('#sidebar-content >> role:button "Fix the build"')).to_be(true)
	expect(box(app, "#sidebar").h > 300).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a tall bot tree expands past half the sidebar", function()
	local app = many_bot_chats()
	app:resize(1200, 900)
	app:frames(30)
	local scroll = box(app, "#sidebar-bots-scroll")
	-- (Issue #748: Bots owns the full height, past the old half or 45% cap.)
	expect(scroll.h > 450).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's chats stand newest first, wherever they sit in the engine's list", function()
	local app = ordered()
	-- (The engine lists a bot's chats as they were made — Q&A 2, Q&A 3, Q&A 6 —
	-- and kept as they came, the newest sat at the bottom of the branch, under
	-- everything the person had read past. The tree reads them newest first:
	-- what moved last is what the person reaches for (issue #259), the id as
	-- the tiebreak, the rule the phone's bot rows sort the same branch by
	-- (#227). Q&A 3 and Q&A 9 moved together, so the tie goes to the id;
	-- Q&A 9's place in the list is after Q&A 6 — neither the list's order nor
	-- a chat's place in it is read as when it moved.)
	local function branch(app: any): string
		local out = {}
		for _, r in rows(app) do
			if r.label == "Q&A 2" or r.label == "Q&A 3" or r.label == "Q&A 6" or r.label == "Q&A 9" then
				table.insert(out, r.label)
			end
		end
		return table.concat(out, ",")
	end
	expect(branch(app)).to_be("Q&A 6,Q&A 3,Q&A 9,Q&A 2")
	-- (Reordering is the list's own, not a new chat's: an existing chat that
	-- moves takes the top, its neighbours moving down under it.)
	app:command("fixture.bot_chat_order_moved")
	app:frames(30)
	expect(branch(app)).to_be("Q&A 2,Q&A 6,Q&A 3,Q&A 9")
	-- (The tree's line still ends at the bottom row: the branch's last row is
	-- read from the same ordered list, so the chat drawn last is where the
	-- branch stops. The bottom here is the engine's fourth chat, and the one
	-- above it its second — drawn in the order the two moved, not the order
	-- the engine lists them in.)
	local bottom, line = box(app, "#bot-chat-bot-umi-4"), box(app, "#bot-chat-bot-umi-4-line")
	expect(line.y).to_be(bottom.y)
	expect(line.h).to_be(bottom.h)
	expect(box(app, "#bot-chat-bot-umi-2").y < bottom.y).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- The engine names a bot's additional chat from its first turn (issue #225);
-- its row shows that title as it lands, as any chat's row does.
test("a bot's additional chat row reads the title the engine gave it", function()
	local app = open()
	app:command("fixture.bot_chat_titled")
	app:frames(30)
	expect(row(app, "Sort the invoices by client") ~= nil).to_be(true)
	expect(row(app, "Umi 2")).to_be(nil)
	expect(app:error()).to_be(nil)
end)

test("every chat the person has with a bot hangs under it, and the bot's row opens its Dashboard", function()
	local app = open()
	-- (Issue #425's Phase 3 removes the role that kept one chat on the row
	-- itself: the row is the bot, its Dashboard is what a click opens, and all
	-- the chats the person talks to it in are rows under it — with no "main"
	-- one singled out.)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-line")).to_be(true)
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	app:click(SIDE .. ' >> role:button "Umi"')
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	expect(app:state("fixture_open_chat")).to_be("")
	expect(app:state("shell_selected")).to_be(nil)
	-- (And there is no main-conversation link to reach: the Dashboard lists
	-- the same chats, each opened from its own row.)
	expect(app:has("#bot-dashboard-main-chat")).to_be(false)
	app:click("#bot-dashboard-kpi-chats")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi")
	expect(app:state("shell_selected")).to_be("bot-umi")
	expect(app:error()).to_be(nil)
end)

test("a chat of a bot opens that chat", function()
	local app = open()
	app:click("#bot-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2")
	-- (Opening a chat of the bot is opening a session like any other: its row
	-- is the one picked out, not only the main conversation's.)
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	expect(app:error()).to_be(nil)
end)

test("the `+` on a bot's row makes one more chat, opens it, and it joins the tree once messaged", function()
	local app = open()
	-- (The chat it makes is the bot's: a conversation of its own. It opens
	-- at once, but takes no row while it is still empty — the next message
	-- gives it one (issue #672).)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(app:state("calls")).to_contain("new_bot_chat:umi")
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(false)
	-- (A message sent: the host's row is no longer empty, and the chat joins
	-- the tree under its bot.)
	app:command("fixture.bot_chat_used")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a row's branch in a bot's tree ends at the row's own mark", function()
	local app = open()
	-- (The arm off the trunk stops where the row starts — at a chat's glyph —
	-- so no line is drawn across the glyph and no tip stands under the words.
	-- The line is the row's own height, from its top: the connector, the mark
	-- and the row are one, at either depth a chat hangs at.)
	local function one_row(row: string, line: string, mark: number)
		local r, l = box(app, row), box(app, line)
		expect(l.x + l.w).to_be(mark)
		expect(l.y).to_be(r.y)
		expect(l.h).to_be(r.h)
	end
	-- (A read chat under the bot, at its glyph: an unread chat's leading
	-- slot holds its badge instead (issue #728), read in the test below.)
	one_row("#bot-chat-bot-umi", "#bot-chat-bot-umi-line", glyph_x(app, "#bot-chat-bot-umi"))
	expect(app:error()).to_be(nil)
end)

test("a bot's chats stand on the tree's one indent grid, where a project's sessions stand", function()
	local app = shapes()
	-- (One step in from the bot's row: a chat's glyph and words stand at the
	-- same offsets a session row's under a project do, at every depth the
	-- tree is read at (issue #212) — bots with no chat this device has, one
	-- chat and several (issue #425's Phase 3).)
	tab(app, "Chats")
	local session = row(app, "Fix the build")
	expect(session ~= nil).to_be(true)
	local want = (session :: Row).lead
	tab(app, "Bots")
	-- (A read chat's first mark is its glyph, on the session's lead; the
	-- unread chat's first mark is now its badge's numeral (issue #728),
	-- asserted below, so only the read chat is read here.)
	for _, label in { "Changelog draft" } do
		local r = row(app, label)
		expect(r ~= nil).to_be(true)
		expect((r :: Row).lead).to_be(want)
	end
	-- (Its title stands on the same offset from its row's edge either way.)
	local wiki_row = box(app, "#bot-chat-bot-umi-2")
	local change_row = box(app, "#bot-chat-bot-umi-3")
	expect(box(app, '#bot-chat-bot-umi-2 >> ~"Wiki articles"').x - wiki_row.x).to_be(box(app, '#bot-chat-bot-umi-3 >> ~"Changelog draft"').x - change_row.x)
	-- (And the step is the row's own: a read chat's glyph 29 points in from
	-- the branch's edge — the 21-point gutter off the bot's trunk and the
	-- 8 to the glyph — however many chats hang there. The row itself starts
	-- past that gutter so its wash never covers the tree line (issue #1086),
	-- leaving the glyph 8 points in from the row's own edge.)
	local branch_x = box(app, "#bot-branch-umi").x
	expect(glyph_x(app, "#bot-chat-bot-umi-3") - branch_x).to_be(29)
	expect(box(app, "#bot-chat-bot-umi-3").x - branch_x).to_be(21)
	expect(glyph_x(app, "#bot-chat-bot-umi-3") - box(app, "#bot-chat-bot-umi-3").x).to_be(8)
	-- (An unread chat's badge stands in that same leading slot, centred on
	-- the slot (the row's first 30 points), in place of the glyph (issue
	-- #728).)
	local unread_row = box(app, "#bot-chat-bot-umi-2")
	local badge = box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"')
	expect(badge.x + badge.w / 2).to_be(unread_row.x + 15)
	expect(app:error()).to_be(nil)
end)

test("a row's words and marks cross its middle, so no row's text sits above another's", function()
	local app = shapes()
	-- (A chat's glyph (14 points), its state (14, in the row's 16-point corner
	-- slot) and its unread count (16) all centre on the row's own middle, as
	-- the bot's words do above them: no row's text jitters off the baseline of
	-- the row beside it (issue #212).)
	local function centred(target: string, size: number)
		local r = box(app, target)
		local y = image_y(app, target, size)
		expect(y ~= nil).to_be(true)
		expect((y :: number) + size / 2).to_be(r.y + r.h / 2)
	end
	-- (A read chat's glyph centres on its row; an unread chat has no glyph
	-- there — its badge stands in the slot instead (issue #728).)
	centred("#bot-chat-bot-umi-3", 14)
	expect(image_y(app, "#bot-chat-bot-umi-2", 14)).to_be(nil)
	-- (The unread count is a badge, not an image: its box centres on the row
	-- too, and the numeral rides it.)
	local badge = box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"')
	expect(badge.y + badge.h / 2).to_be(box(app, "#bot-chat-bot-umi-2").y + 15)
	-- (And the bot's own words ride its row's middle: its name, which is its
	-- whole identity — its row says no `@handle` beside it (issue #349).)
	local branch = box(app, "#bot-branch-nova")
	expect(app:has('#bot-branch-nova >> ~"@nova"')).to_be(false)
	local name_ = box(app, '#bot-branch-nova >> ~"Nova"')
	expect(name_.y + name_.h / 2).to_be(branch.y + 15)
	expect(app:error()).to_be(nil)
end)

test("an unread bot chat wears its unread badge in its leading slot, in place of its chat icon", function()
	local app = open()
	-- (Issue #728: the badge stands where the chat icon stood — centred in
	-- the leading slot (the row's first 30 points, past the tree's gutter),
	-- on the row's middle — and the trailing edge keeps only the thread
	-- count and the corner, so the title keeps their old width.)
	local row_box = box(app, "#bot-chat-bot-umi-2")
	local badge = box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"')
	expect(badge.x + badge.w / 2).to_be(row_box.x + 15)
	expect(badge.y + badge.h / 2).to_be(row_box.y + row_box.h / 2)
	expect(image_y(app, "#bot-chat-bot-umi-2", 14)).to_be(nil)
	-- (All read: the badge goes and the chat icon takes the slot back, the
	-- done check in the corner beside it.)
	app:command("fixture.umi_chat_all_read")
	app:frames(30)
	expect(app:has('#bot-chat-bot-umi-2 >> ~"unread messages"')).to_be(false)
	expect(image_y(app, "#bot-chat-bot-umi-2", 14) ~= nil).to_be(true)
	expect(app:has('#bot-chat-bot-umi-2 >> role:group "Completed"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a working chat's spinner takes the row's corner, and the unread count beside it does not move", function()
	local app = shapes()
	-- (Umi's wiki chat at rest: its unread count stands in its leading slot
	-- (issue #728), and the row's trailing inset is the slot a working spinner takes — the
	-- 16 points a session row's corner keeps at the line's 8-point `pr`.)
	local row = box(app, "#bot-chat-bot-umi-2")
	local badge = box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"')
	expect(app:has('#bot-chat-bot-umi-2 >> role:group "Working"')).to_be(false)
	app:command("fixture.umi_chat_working")
	app:frames(30)
	-- (Working, its spinner stands in that corner — the same mark the person's
	-- own working row wears, its edge at the row's trailing inset, never on
	-- the row's rounded edge — and its centre is the row's middle (issue #222).)
	local corner = box(app, '#bot-chat-bot-umi-2 >> role:group "Working"')
	expect(corner.w).to_be(16)
	expect(corner.h).to_be(16)
	expect(corner.x + corner.w).to_be(row.x + row.w - 8)
	expect(corner.y + corner.h / 2).to_be(row.y + row.h / 2)
	-- (And that inset is the one the bot's `+` above ends at: a chat's state
	-- and a bot's `+` share the row's trailing edge (issue #222).)
	local plus = box(app, "#bot-new-chat-umi")
	expect(corner.x + corner.w).to_be(plus.x + plus.w)
	-- (The unread count and the row's words keep their place: the spinner's
	-- slot is held when it is not working, so nothing shifts as it appears.)
	expect(box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"').x).to_be(badge.x)
	expect(box(app, "#bot-chat-bot-umi-2").x).to_be(row.x)
	-- (The person's own working row keeps its corner on the same inset: one
	-- trailing edge for every row of the tree, seen on the Chats tab.)
	tab(app, "Chats")
	local own = box(app, '.session-row >> ~"Fix the build"')
	local own_corner = box(app, '.session-row >> ~"Working"')
	expect(own_corner.x + own_corner.w).to_be(own.x + own.w - 8)
	tab(app, "Bots")
	-- (Back at rest, it is gone again and nothing has moved.)
	app:command("fixture.umi_chat_resting")
	app:frames(30)
	expect(app:has('#bot-chat-bot-umi-2 >> role:group "Working"')).to_be(false)
	expect(box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"').x).to_be(badge.x)
	expect(app:error()).to_be(nil)
end)

test("a done check steps aside where the unread count already says it", function()
	local app = shapes()
	-- (Umi's wiki chat at rest: its two unread messages stand in its leading
	-- slot (issue #728), and its corner's 16-point slot is empty. Its turn ending unseen
	-- would draw the done check beside the count that already says the same
	-- thing (issue #226).)
	local chat = box(app, "#bot-chat-bot-umi-2")
	local badge = box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"')
	expect(app:has('#bot-chat-bot-umi-2 >> role:group "Completed"')).to_be(false)
	app:command("fixture.umi_chat_done")
	app:frames(30)
	-- (The check is not drawn, and neither the count nor the row moves for the
	-- mark that is not there.)
	expect(app:has('#bot-chat-bot-umi-2 >> role:group "Completed"')).to_be(false)
	expect(box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"').x).to_be(badge.x)
	expect(box(app, "#bot-chat-bot-umi-2").x).to_be(chat.x)
	-- (Its slot is still held: under the pointer its archive takes the same
	-- corner a spinner does, at the row's trailing inset, and the count beside
	-- it stays put (issues #222, #223 and #226).)
	app:hover("#bot-chat-bot-umi-2")
	app:frames(10)
	local archive = box(app, '#bot-chat-bot-umi-2 >> role:button "Archive"')
	expect(archive.x + archive.w).to_be(chat.x + chat.w - 8 + 3)
	expect(box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"').x).to_be(badge.x)
	app:hover("#bot-branch-umi")
	app:frames(10)
	-- (All read, nothing else says it: the check is drawn, in that same slot,
	-- 16 points ending at the row's trailing inset.)
	app:command("fixture.umi_chat_all_read")
	app:frames(30)
	expect(app:has('#bot-chat-bot-umi-2 >> ~"2 unread messages"')).to_be(false)
	local done = box(app, '#bot-chat-bot-umi-2 >> role:group "Completed"')
	expect(done.w).to_be(16)
	local whole = box(app, "#bot-chat-bot-umi-2")
	expect(done.x + done.w).to_be(whole.x + whole.w - 8)
	-- (The bot's row itself says none of it now (issue #575): the same rule
	-- is the chat row's. Its conversation done with unread messages is the
	-- same news twice, so that chat's corner's check steps aside and the bot
	-- row's `+` does not move.)
	local row = box(app, '#bot-branch-umi >> role:button "Umi"')
	local plus = box(app, "#bot-new-chat-umi")
	app:command("fixture.umi_main_done_unread")
	app:frames(30)
	expect(app:has("#bot-corner-umi")).to_be(false)
	expect(app:has('#bot-branch-umi >> role:button "Umi" >> ~"2 unread messages"')).to_be(false)
	local chat = "#bot-chat-bot-umi"
	expect(app:has(chat .. ' >> ~"2 unread messages"')).to_be(true)
	expect(app:has(chat .. ' >> role:group "Completed"')).to_be(false)
	local held = box(app, "#bot-new-chat-umi")
	expect(held.x).to_be(plus.x)
	expect(held.x + held.w).to_be(row.x + row.w - 8)
	-- (Read, the chat's check is the only mark that says the turn ended
	-- unseen.)
	app:command("fixture.umi_main_done_read")
	app:frames(30)
	expect(app:has(chat .. ' >> ~"2 unread messages"')).to_be(false)
	expect(app:has(chat .. ' >> role:group "Completed"')).to_be(true)
	expect(box(app, "#bot-new-chat-umi").x).to_be(plus.x)
	expect(app:error()).to_be(nil)
end)

test("a bot's row keeps no state corner, and its `+` ends at the trailing pad", function()
	local app = shapes()
	-- (Issues #545, #575: Umi's state is its chat rows', never the bot row's.
	-- The bot row is its name and its `+`, and the `+` ends at the line's
	-- trailing pad whether a chat is at rest, working or unseen.)
	local row = box(app, "#bot-branch-umi >> role:button \"Umi\"")
	local plus = box(app, "#bot-new-chat-umi")
	app:command("fixture.umi_main_resting")
	app:frames(30)
	expect(app:has("#bot-corner-umi")).to_be(false)
	expect(app:has('#bot-branch-umi >> role:button "Umi" >> ~"unread messages"')).to_be(false)
	expect(plus.x + plus.w).to_be(row.x + row.w - 8)
	-- (Working, the chat under it says so at its own corner; the bot's row
	-- gains no mark and its `+` stays put.)
	app:command("fixture.umi_main_working")
	app:frames(30)
	expect(app:has("#bot-corner-umi")).to_be(false)
	expect(app:has('#bot-chat-bot-umi >> role:group "Working"')).to_be(true)
	local working_plus = box(app, "#bot-new-chat-umi")
	expect(working_plus.x).to_be(plus.x)
	expect(working_plus.x + working_plus.w).to_be(row.x + row.w - 8)
	expect(app:error()).to_be(nil)
end)

-- A bot's row counts no threads of its own (issue #545): every chat of the
-- bot is a row under it since #425's Phase 3, and the count belongs to the
-- conversation that runs them — drawn on both, the same mark and the same
-- number stood a few points apart and read as two pieces of work. The chat's
-- row keeps the count, and the bot's `+` still ends at the line's trailing
-- pad, at rest and at work.
test("a bot's row counts no threads; the chat row that runs them does", function()
	local app = open()
	local row = box(app, '#bot-branch-sora >> role:button "Sora"')
	local bot_count = '#bot-branch-sora >> role:button "Sora" >> "3 subagents running"'
	-- (Sora at work, three threads running in the chat under it: the bot's own
	-- row says nothing of them.)
	app:command("fixture.sora_threads")
	app:frames(30)
	expect(app:has(bot_count)).to_be(false)
	local plus = box(app, "#bot-new-chat-sora")
	expect(plus.x + plus.w).to_be(row.x + row.w - 8)
	-- (The chat that runs them says the count, inside its own row.)
	local chat = "#bot-chat-bot-sora"
	local count = box(app, `{chat} >> "3 subagents running"`)
	local whole = box(app, chat)
	expect(count.x + count.w <= whole.x + whole.w - 8).to_be(true)
	-- (At rest the bot's row is the same: no count, and its `+` has not moved.)
	app:command("fixture.sora_resting_threads")
	app:frames(30)
	expect(app:has(bot_count)).to_be(false)
	expect(box(app, "#bot-new-chat-sora").x).to_be(plus.x)
	expect(app:has("#bot-corner-sora")).to_be(false)
	-- (Its unread count is the chat row's mark too: the bot's row carries
	-- neither, and its `+` does not move.)
	app:command("fixture.umi_main_done_unread")
	app:frames(30)
	expect(app:has('#bot-branch-umi >> role:button "Umi" >> ~"2 unread messages"')).to_be(false)
	expect(app:has('#bot-chat-bot-umi >> ~"2 unread messages"')).to_be(true)
	expect(box(app, "#bot-new-chat-umi").x).to_be(plus.x)
	expect(app:error()).to_be(nil)
end)

-- A chat waiting on the work under it wears the background's mark (its
-- layered glyph, in the background hue), never the working ring it borrows
-- nothing from (issue #233): the mark says work runs underneath, and the
-- running thread's count reads beside it, not as a second working ring. The
-- count stands on the chat's own row — the bot's row above carries none
-- (issue #545).
test("a chat waiting on its background work wears the background mark, not the ring", function()
	local app = open()
	-- (Working: the ring is a shader, so no picture stands in the chat
	-- row's corner.)
	expect(app:has('#bot-chat-bot-sora >> role:group "Working" >> role:img')).to_be(false)
	app:command("fixture.sora_waiting")
	app:frames(30)
	-- (Waiting on its thread: the background's glyph, and its name, which a
	-- reader hears where the picture says nothing. The bot's row above says
	-- neither (issue #575).)
	expect(app:has("#bot-corner-sora")).to_be(false)
	expect(app:has('#bot-chat-bot-sora >> role:group "Waiting" >> role:img')).to_be(true)
	expect(app:tree('#bot-chat-bot-sora >> role:group "Waiting"'):find('Waiting', 1, true) ~= nil).to_be(true)
	-- (The thread its chat runs is the mark's count: a glyph and its numeral,
	-- on the chat row — the bot's row carries no count of its own, issue
	-- #545.)
	local chat = "#bot-chat-bot-sora"
	expect(app:has(`{chat} >> "1 subagent running" >> role:img`)).to_be(true)
	expect(app:has(`{chat} >> "1 subagent running" >> "1"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- A bot's child chat runs a thread: the count stands on that chat's own row,
-- beside its corner, as a session row says it (issue
-- #233). It is the background mark and its numeral, not a working ring.
test("a bot child chat counts its running thread beside the background mark", function()
	local app = open()
	app:command("fixture.umi_chat_threads")
	app:frames(30)
	local row = "#bot-chat-bot-umi-2"
	local mark = `{row} >> "1 subagent running"`
	expect(app:has(mark)).to_be(true)
	expect(app:has(`{mark} >> role:img`)).to_be(true)
	expect(app:has(`{mark} >> "1"`)).to_be(true)
	-- (The row's order: its unread badge in the leading slot (issue #728),
	-- then the count, then the corner's state.)
	local badge = box(app, `{row} >> ~"2 unread messages"`)
	local count = box(app, mark)
	local corner = box(app, `{row} >> role:group "Working"`)
	expect(badge.x < count.x).to_be(true)
	expect(count.x < corner.x).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- The bot's row says no state of its own (issues #545, #575): every chat is a
-- row under it, and each chat's corner is the one mark that says whether that
-- conversation works, waits or asks. What the bot's row keeps at its end is
-- its `+`, the last mark always.
test("a bot's row says no state of its own; its chats' corners do", function()
	local app = open()
	-- (Sora is at work; Umi asks. Neither bot row wears a corner: the chat
	-- rows under them do, in their own 16-point slots.)
	expect(app:has("#bot-corner-sora")).to_be(false)
	expect(app:has("#bot-corner-umi")).to_be(false)
	expect(app:has('#bot-chat-bot-sora >> role:group "Working"')).to_be(true)
	expect(app:has('#bot-chat-bot-umi >> role:group "Awaiting Input"')).to_be(true)
	-- (The `+` is the bot row's last mark, ending at the line's trailing pad,
	-- whatever its chats say.)
	local function ends_at_pad(bot: string, name: string): number
		local row = box(app, '#bot-branch-' .. bot .. ' >> role:button "' .. name .. '"')
		local plus = box(app, "#bot-new-chat-" .. bot)
		expect(plus.x + plus.w).to_be(row.x + row.w - 8)
		return plus.x
	end
	local at_work = ends_at_pad("sora", "Sora")
	local asking = ends_at_pad("umi", "Umi")
	-- (At work, the chat's corner changes with its state; the bot's `+` is
	-- where it was.)
	app:command("fixture.umi_main_working")
	app:frames(30)
	expect(app:has('#bot-chat-bot-umi >> role:group "Working"')).to_be(true)
	expect(ends_at_pad("umi", "Umi")).to_be(asking)
	-- (Done and read, the chat's check is the mark that says the turn ended
	-- unseen; the bot's `+` still ends its row where it did.)
	app:command("fixture.umi_main_done_read")
	app:frames(30)
	expect(app:has('#bot-chat-bot-umi >> role:group "Completed"')).to_be(true)
	expect(ends_at_pad("umi", "Umi")).to_be(asking)
	-- (Done with messages unseen, the chat's count speaks and its check steps
	-- aside; the bot's row gains neither.)
	app:command("fixture.umi_main_done_unread")
	app:frames(30)
	expect(app:has("#bot-corner-umi")).to_be(false)
	expect(app:has('#bot-branch-umi >> role:button "Umi" >> ~"2 unread messages"')).to_be(false)
	expect(app:has('#bot-chat-bot-umi >> ~"2 unread messages"')).to_be(true)
	expect(app:has('#bot-chat-bot-umi >> role:group "Completed"')).to_be(false)
	expect(ends_at_pad("umi", "Umi")).to_be(asking)
	-- (At rest, the chat's corner is empty; the bot's `+` has not moved.)
	app:command("fixture.umi_main_resting")
	app:frames(30)
	expect(app:has("#bot-corner-umi")).to_be(false)
	expect(app:has('#bot-chat-bot-umi >> role:group "Idle"')).to_be(false)
	expect(ends_at_pad("umi", "Umi")).to_be(asking)
	-- (The working chat beside it has not moved for any of this.)
	expect(ends_at_pad("sora", "Sora")).to_be(at_work)
	expect(app:error()).to_be(nil)
end)

test("a bot with no chat is its row alone: no branch under it and no empty state", function()
	local app = shapes()
	-- (Nova's conversation is on another device and has not arrived: the
	-- sidebar has its row — one row tall, its `+` beside it — and nothing
	-- under it, neither a chat row nor a line where one would hang, nor an
	-- empty state standing for the chats it has not got. Sora has one chat,
	-- and it hangs under its row like any other (issue #425's Phase 3).)
	expect(box(app, "#bot-branch-nova").h).to_be(30)
	expect(app:count("#bot-branch-nova >> .bot-chat-row")).to_be(0)
	expect(app:has("#bot-chat-bot-nova")).to_be(false)
	expect(app:has("#bot-chat-bot-nova-line")).to_be(false)
	expect(app:has("#bot-new-chat-nova")).to_be(true)
	expect(box(app, "#bot-branch-sora").h).to_be(60)
	expect(app:count("#bot-branch-sora >> .bot-chat-row")).to_be(1)
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	-- (The bot beside it, with chats of its own, draws them: the empty branch
	-- is not a closed one.)
	expect(app:count("#bot-branch-umi >> .bot-chat-row")).to_be(3)
	expect(app:error()).to_be(nil)
end)

test("pressing `+` again opens the bot's empty chat instead of making another", function()
	local app = open()
	-- (None of Umi's chats is empty, so `+` makes a fresh one rather than
	-- reusing any of them (issue #212).)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	-- (The chat the first press made has nothing said in it yet: the second
	-- press opens it rather than making a second — one empty chat, however
	-- often `+` is pressed. It stays out of the tree meanwhile (issue #672).)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(times(app:state("calls"), "new_bot_chat:umi")).to_be(1)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-new-2")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("an empty chat a bot opened takes a row in the tree, a person's empty one does not (issue #894)", function()
	local app = open()
	-- (A bot opened this one (`new_bot_conversation`, `created_by_chat`
	-- stamped): the bot told the person about it, so it is findable in the
	-- tree even with nothing said in it yet.)
	app:command("fixture.bot_opened_empty_chat")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-opened")).to_be(true)
	-- (The person's own empty chat — made by `+`, no opener — still takes
	-- no row until its first message (issue #672).)
	app:command("fixture.bot_empty_chat")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-empty")).to_be(false)
	expect(app:has("#bot-chat-bot-umi-opened")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("an empty chat keeps its draft when `+` returns to it from another place (issue #672)", function()
	local app = open()
	local BOX = "#chat-composer >> role:textbox"
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(false)
	-- (A draft while the chat is still empty. Pressing `+` on it again keeps
	-- the words rather than clearing them.)
	app:type(BOX, "Half-written thought")
	app:frames(10)
	app:click("#bot-new-chat-umi")
	app:frames(20)
	expect(times(app:state("calls"), "new_bot_chat:umi")).to_be(1)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:text(BOX)).to_be("Half-written thought")
	-- (Leave for the bot's Dashboard, then press `+`: the same empty chat is
	-- opened, still out of the tree, with its draft back in the composer.)
	app:click('#shell-sidebar >> role:button "Umi"')
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(times(app:state("calls"), "new_bot_chat:umi")).to_be(1)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(false)
	expect(app:text(BOX)).to_be("Half-written thought")
	-- (Once messaged, it takes its row like any other chat.)
	app:command("fixture.bot_chat_used")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a `+` does not reuse this device's archived empty chat, and makes a fresh one (issue #863)", function()
	local app = open()
	-- (An empty chat put away in the archive is not one `+` reopens: pressing
	-- `+` makes a new chat on this device rather than pulling the archived
	-- one back up — otherwise it is reused forever and no new chat is made.)
	app:command("fixture.bot_own_archived_empty_chat")
	app:frames(30)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(times(app:state("calls"), "new_bot_chat:umi")).to_be(1)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:error()).to_be(nil)
end)

test("a chat with a message counts as used: `+` then makes a fresh one", function()
	local app = open()
	app:click("#bot-new-chat-umi")
	app:frames(20)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	-- (A message in it: it is a chat the person has used, so the next `+` must
	-- make another rather than reopen this one (issue #212). The used one is
	-- now in the tree; the fresh empty one still is not (issue #672).)
	app:command("fixture.bot_chat_used")
	app:frames(20)
	expect(app:has("#bot-chat-bot-umi-new-1")).to_be(true)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(times(app:state("calls"), "new_bot_chat:umi")).to_be(2)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-2")
	expect(app:has("#bot-chat-bot-umi-new-2")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a chat of a bot archives from its corner under the pointer, as a chat's own row does", function()
	local app = open()
	-- (At rest the tree offers no archive: the chat's corner is its state.)
	expect(app:has('#bot-chat-bot-umi-2 >> role:button "Archive"')).to_be(false)
	-- (Rested on, its corner is its archive, as a session row's is.)
	app:hover("#bot-chat-bot-umi-2")
	app:frames(10)
	local chat = box(app, "#bot-chat-bot-umi-2")
	local archive = box(app, '#bot-chat-bot-umi-2 >> role:button "Archive"')
	local inset = chat.x + chat.w - (archive.x + archive.w)
	-- (The same trailing inset a row of the Chat section keeps under the
	-- pointer: one archive corner for every row of the sidebar, issue #223.)
	tab(app, "Chats")
	app:hover(`{SIDE} >> role:button "Fix the build"`)
	app:frames(10)
	local own = box(app, '.session-row >> role:button "Archive"')
	local own_row = box(app, '.session-row >> ~"Fix the build"')
	expect(own_row.x + own_row.w - (own.x + own.w)).to_be(inset)
	tab(app, "Bots")
	-- (Its spinner's slot is the corner's own 16 points, and the unread count
	-- in its leading slot stays put as the archive comes: the action stands where the
	-- state stood, so nothing of the row shifts (issues #222 and #223).)
	app:command("fixture.umi_chat_working")
	app:frames(30)
	local badge = box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"')
	local slot = box(app, '#bot-chat-bot-umi-2 >> role:group "Working"')
	app:hover("#bot-chat-bot-umi-2")
	app:frames(10)
	expect(box(app, '#bot-chat-bot-umi-2 >> role:group "Working"').x).to_be(slot.x)
	expect(box(app, '#bot-chat-bot-umi-2 >> role:group "Working"').w).to_be(16)
	expect(box(app, '#bot-chat-bot-umi-2 >> ~"2 unread messages"').x).to_be(badge.x)
	-- (Archived: the host told, the row gone from the tree.)
	app:click('#bot-chat-bot-umi-2 >> role:button "Archive"')
	app:frames(30)
	expect(app:state("calls")).to_contain("archive:bot-umi-2")
	expect(app:has("#bot-chat-bot-umi-2")).to_be(false)
	-- (And found where archived plain chats are found.)
	app:command("shell.settings")
	app:frames(10)
	app:click('#settings-nav >> "Archived"')
	app:frames(20)
	expect(app:has('#settings-page >> "Wiki articles"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("archiving the chat a bot tree has open moves off it, as archiving any session does", function()
	local app = open()
	app:click("#bot-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	app:hover("#bot-chat-bot-umi-2")
	app:frames(10)
	app:click('#bot-chat-bot-umi-2 >> role:button "Archive"')
	app:frames(30)
	expect(app:state("calls")).to_contain("archive:bot-umi-2")
	-- (The chat open archived: the app moves to a new chat, as ⌘⇧A and a
	-- session row's archive do, rather than standing on a row that is gone.)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has("#bot-chat-bot-umi-2")).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- The bots' rows in their visual top-to-bottom order (issue #697).
local function bot_order(app: any): string
	local names = { "Sora", "Umi" }
	local at = {}
	for _, name in names do
		at[name] = box(app, `#shell-sidebar >> #sidebar-bots >> role:button "{name}"`).y
	end
	table.sort(names, function(a: string, b: string): boolean
		return at[a] < at[b]
	end)
	return table.concat(names, ",")
end

local function persisted_bots(app: any): string
	return table.concat((app:state("shell_sidebar_bot_order") :: any) or {}, ",")
end

test("bots reorder by drag and keep their order on relaunch", function()
	local app = open()
	expect(bot_order(app)).to_be("Sora,Umi")
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	-- (Umi dragged above Sora: the trees hide while the row is held, then come
	-- back once it is dropped.)
	app:drag(
		'#shell-sidebar >> #sidebar-bots >> role:button "Umi"',
		'#shell-sidebar >> #sidebar-bots >> role:button "Sora"'
	)
	app:frames(40)
	expect(bot_order(app)).to_be("Umi,Sora")
	expect(persisted_bots(app)).to_be("umi,sora")
	-- (The same order goes to the shared sidebar places preference, so the
	-- engine and the phone see the desktop's drag (issue #798).)
	local shared_places = (app:state("shell_places") :: any) or {}
	expect(table.concat(shared_places.bots or {}, ",")).to_be("umi,sora")
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-2")).to_be(true)
	-- (The next launch mounts the shell anew and finds the order kept.)
	local again = open()
	expect(bot_order(again)).to_be("Umi,Sora")
	expect(again:has("#bot-chat-bot-sora")).to_be(true)
	local again_places = (again:state("shell_places") :: any) or {}
	expect(table.concat(again_places.bots or {}, ",")).to_be("umi,sora")
	expect(again:error()).to_be(nil)
end)

test("an old local order is not uploaded before the places watch arrives", function()
	local app = open()
	app:drag(
		'#shell-sidebar >> #sidebar-bots >> role:button "Umi"',
		'#shell-sidebar >> #sidebar-bots >> role:button "Sora"'
	)
	app:frames(40)
	expect(persisted_bots(app)).to_be("umi,sora")

	-- (Another launch whose local mirror is stale: start with the places watch
	-- delayed, so chats become ready while places_ready is still false, then
	-- deliver the engine's shared order "sora,umi".)
	app:set_state("fixture_places_delayed", true)
	local again = open()
	again:command("fixture.places_arrive")
	again:frames(40)
	local shared = (again:state("shell_places") :: any) or {}
	expect(table.concat(shared.bots or {}, ",")).to_be("sora,umi")
	expect(again:error()).to_be(nil)
end)

test("a bot drag dropped away from the bots restores the tree and keeps the order", function()
	local app = open()
	expect(bot_order(app)).to_be("Sora,Umi")
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	-- (Let go over the person's sessions: no bot drop target accepts it, so the
	-- drag is cancelled and the chat trees come back where they were.)
	app:drag(
		'#shell-sidebar >> #sidebar-bots >> role:button "Sora"',
		`{SIDE} >> #sidebar-foot`
	)
	app:frames(40)
	expect(bot_order(app)).to_be("Sora,Umi")
	expect(persisted_bots(app)).to_be("")
	expect(app:has("#bot-chat-bot-sora")).to_be(true)
	expect(app:has("#bot-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-chat-bot-umi-2")).to_be(true)
	expect(app:error()).to_be(nil)
end)

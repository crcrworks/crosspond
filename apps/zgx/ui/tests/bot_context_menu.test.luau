-- A right click in the bots tree (issue #224): a chat's row under a bot opens
-- the Chat section's own menu — one implementation, by the session's id, so
-- the two can never drift — and a bot's own row opens the subset of it that
-- means something for a bot (Rename… its own name, Copy of its main
-- conversation, and what a session's menu offers while it waits), never Pin,
-- Move to or Delete, which a bot row has no place for. Archive joined it in
-- issue #666: the same `SetBotArchived` write Settings → Bots makes, except
-- on the built-in Settings bot, whose row offers none.
-- On ui/shell_fixture.luau (`fixture.bot_chats`: Umi's row with "Wiki
-- articles" under it, beside the person's own chats), whose host answers
-- `RenameBot` and the archive as the engine does.

local SIDE = "#shell-sidebar"
-- (A session row's menu, its own label; the window's submenus are menus too.)
local ACTIONS = `role:menu "Session actions"`
-- (The shell sidebar's dialogs, kept as its module's states.)
local RENAME_OPEN = "screens/shell/sidebar.luau::shell_rename_open"
local BOT_RENAME_OPEN = "screens/shell/sidebar.luau::shell_bot_rename_open"
local BOT_CHAT = "#bot-chat-bot-umi-2"
local BOT = `{SIDE} >> role:button "Umi"`
local PLAIN_CHAT = `{SIDE} >> role:button "Write the docs"`
local DIALOG = `role:dialog "Rename session"`

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:frames(30)
	return app
end

-- The menu opens a moment later, and its choices blink before they close:
-- real time, a frame's wait at a time.
local function settle(app: any)
	app:wait("#never-shown", { timeout_ms = 300 })
	app:frames(5)
end

-- The menu's rows drawn now (a closed menu's are listed `hidden`, and a
-- submenu's before it opens).
local function shows(app: any, top: string, name: string): boolean
	for line in app:tree(top):gmatch("[^\n]+") do
		if string.find(line, `menuitem "{name}"`, 1, true) and not string.find(line, "hidden", 1, true) then
			return true
		end
	end
	return false
end

-- The menu's rows' names drawn now, in order.
local function names(app: any, top: string): { string }
	local out: { string } = {}
	for line in app:tree(top):gmatch("[^\n]+") do
		local name = line:match('menuitem "([^"]*)"')
		if name and not string.find(line, "hidden", 1, true) then
			table.insert(out, name)
		end
	end
	return out
end

local function menu(app: any, target: string)
	app:right_click(target)
	settle(app)
end

local function said(app: any): string
	return (app:state("calls") :: any) or ""
end

-- A node's box, from its tree line: x, y, w, h.
local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

test("bot menu: a chat in a bot's tree opens the Chat section's own menu, item for item", function()
	local app = open()
	menu(app, BOT_CHAT)
	expect(table.concat(names(app, ACTIONS), " | ")).to_be("Rename | Pin | Copy | Move to | Archive | Delete…")
	-- (The Copy of a session's menu: the marks a plain chat's Copy offers, and
	-- this chat's own — not a Codex thread's, which this one is not.)
	app:hover('role:menuitem "Copy"')
	settle(app)
	expect(shows(app, ACTIONS, "Path")).to_be(true)
	expect(shows(app, ACTIONS, "Crosspond conversation link")).to_be(true)
	expect(shows(app, ACTIONS, "Session ID")).to_be(true)
	expect(shows(app, ACTIONS, "Codex conversation link")).to_be(false)
	app:key("Escape")
	settle(app)
	expect(shows(app, ACTIONS, "Rename")).to_be(false)
	-- (The Chat section's row beside it, on the Chats tab, the same list: one
	-- menu, not a copy of it.)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(30)
	menu(app, PLAIN_CHAT)
	for _, item in { "Rename", "Pin", "Copy", "Move to", "Archive", "Delete…" } do
		expect(shows(app, ACTIONS, item)).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

test("bot menu: it opens where the pointer asked: at the row, not at the window's corner", function()
	local app = open()
	local row = box(app, BOT_CHAT)
	menu(app, BOT_CHAT)
	local panel = box(app, ACTIONS)
	-- (Its top at the pointer's row: within the row's own band, at its left
	-- beside the pointer, as every session row's menu opens.)
	expect(panel.y >= row.y - 1 and panel.y <= row.y + row.h + 1).to_be(true)
	expect(panel.x >= row.x and panel.x <= row.x + row.w + 240).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("bot menu: its items act on the chat in the tree, as they do on a plain chat's row", function()
	local app = open()
	-- (Renamed from the row's menu: the session's own rename, its dialog since
	-- a bot's chat is not one of the list's rows.)
	menu(app, BOT_CHAT)
	app:click('role:menuitem "Rename"')
	settle(app)
	expect(app:state(RENAME_OPEN)).to_be(true)
	expect(app:text(`{DIALOG} >> role:textbox`)).to_be("Wiki articles")
	app:fill(`{DIALOG} >> role:textbox`, "  Wiki notes  ")
	app:frames(5)
	app:click(`{DIALOG} >> role:button "Rename"`)
	settle(app)
	expect(said(app)).to_contain("rename:bot-umi-2:Wiki notes")
	expect(app:state(RENAME_OPEN)).to_be(false)
	expect(app:has(`{SIDE} >> role:button "Wiki notes"`)).to_be(true)
	-- (Archived from the row's menu: the host told, the chat gone from the
	-- tree, as its corner's archive does — issue #223.)
	menu(app, BOT_CHAT)
	app:click('role:menuitem "Archive"')
	settle(app)
	expect(said(app)).to_contain("archive:bot-umi-2")
	expect(app:has(BOT_CHAT)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("bot menu: a bot's own row opens the items that mean something for a bot, and no dead ones", function()
	local app = open()
	menu(app, BOT)
	local BOT_ACTIONS = `role:menu "Bot actions"`
	expect(shows(app, BOT_ACTIONS, "Rename…")).to_be(true)
	expect(shows(app, BOT_ACTIONS, "Copy")).to_be(true)
	-- (Archive, as Settings → Bots offers it (issue #666); but no place of
	-- its own in the list and no delete the app has for a bot: those are not
	-- offered.)
	expect(shows(app, BOT_ACTIONS, "Archive")).to_be(true)
	expect(shows(app, BOT_ACTIONS, "Pin")).to_be(false)
	expect(shows(app, BOT_ACTIONS, "Move to")).to_be(false)
	expect(shows(app, BOT_ACTIONS, "Delete…")).to_be(false)

	-- (Rename… names the bot: the dialog holds its name, and the host renames
	-- it as its settings' field does.)
	app:click('role:menuitem "Rename…"')
	settle(app)
	local dialog = `role:dialog "Rename bot"`
	expect(app:state(BOT_RENAME_OPEN)).to_be(true)
	expect(app:text(`{dialog} >> role:textbox`)).to_be("Umi")
	app:fill(`{dialog} >> role:textbox`, "  Juno  ")
	app:frames(5)
	app:click(`{dialog} >> role:button "Rename"`)
	settle(app)
	expect(said(app)).to_contain("rename_bot:umi:Juno")
	expect(app:state(BOT_RENAME_OPEN)).to_be(false)
	expect(app:has(`{SIDE} >> role:button "Juno"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- (Issue #666: Archive on the bot's own row writes the bot away as Settings
-- → Bots does: the host is told, and the bot's row — with its chats under
-- it — leaves the tree. Restorable from Settings → Archived.)
test("bot menu: Archive on a bot's own row archives the bot and its row leaves the tree", function()
	local app = open()
	menu(app, BOT)
	app:click('role:menuitem "Archive"')
	settle(app)
	expect(said(app)).to_contain("bot_archive:umi:true")
	expect(app:has(BOT)).to_be(false)
	expect(app:has(BOT_CHAT)).to_be(false)
	-- (The other bot is untouched.)
	expect(app:has(`{SIDE} >> role:button "Sora"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- (Issue #666: archiving the bot whose chat is open steps the screen to a
-- new chat first, as a session's archive does — never left on an archived
-- bot's chat.)
test("bot menu: archiving the bot whose chat is open steps to a new chat first", function()
	local app = open()
	app:click(BOT_CHAT)
	settle(app)
	expect(app:state("shell_route_path")).to_be("/session/bot-umi-2")
	menu(app, BOT)
	app:click('role:menuitem "Archive"')
	settle(app)
	expect(said(app)).to_contain("bot_archive:umi:true")
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has(BOT)).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- (Issue #666: the built-in Settings bot — `settings` on every device — is
-- not a bot a person puts away: its row's menu has Rename and Copy but no
-- Archive.)
test("bot menu: the built-in Settings bot's row offers no Archive", function()
	local app = open()
	app:command("fixture.settings_bot")
	app:frames(30)
	local settings_row = `{SIDE} >> role:button "Settings"`
	expect(app:has(settings_row)).to_be(true)
	menu(app, settings_row)
	local BOT_ACTIONS = `role:menu "Bot actions"`
	expect(shows(app, BOT_ACTIONS, "Rename…")).to_be(true)
	expect(shows(app, BOT_ACTIONS, "Archive")).to_be(false)
	app:key("Escape")
	settle(app)
	-- (Nothing was archived: no Archive was there to pick.)
	expect(string.find(said(app), "bot_archive:settings", 1, true)).to_be(nil)
	expect(app:has(settings_row)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("bot menu: Escape closes it, and the row's corner archive is untouched", function()
	local app = open()
	menu(app, BOT_CHAT)
	expect(shows(app, ACTIONS, "Rename")).to_be(true)
	app:key("Escape")
	settle(app)
	expect(shows(app, ACTIONS, "Rename")).to_be(false)
	expect(app:has(BOT_CHAT)).to_be(true)
	-- (Rested on, its corner is still its archive, as before the menu came:
	-- the pointer's own path is not taken over by the menu.)
	app:hover(BOT_CHAT)
	app:frames(10)
	expect(app:has(`{BOT_CHAT} >> role:button "Archive"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- (Issue #267: an emptied name is no name of its own, so the chat takes back
-- the name the engine generates for it — a bot's chat its bot and number, as
-- the tree shows it, and the same row, the same chat.)
test("bot menu: a chat renamed to empty takes its generated name back", function()
	local app = open()
	menu(app, BOT_CHAT)
	app:click('role:menuitem "Rename"')
	settle(app)
	app:fill(`{DIALOG} >> role:textbox`, "   ")
	app:frames(5)
	app:click(`{DIALOG} >> role:button "Rename"`)
	settle(app)
	expect(said(app)).to_contain("rename:bot-umi-2:")
	expect(app:state(RENAME_OPEN)).to_be(false)
	expect(app:has(`{SIDE} >> role:button "Umi 2"`)).to_be(true)
	expect(app:has(BOT_CHAT)).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- The shell's shortcuts, one list (screens/shell/keys): Crosspond's defaults,
-- each id and each key once, each in a group Settings lists.

local keys = require("../screens/shell/keys")

test("each shortcut is one command's, on one key, in a known group", function()
	local ids: { [string]: boolean } = {}
	local taken: { [string]: string } = {}
	local GROUPS = { Sessions = true, Panels = true, Go = true, App = true }
	for _, k in keys.LIST do
		expect(ids[k.id]).to_be(nil)
		ids[k.id] = true
		-- (Those with none have none to share.)
		if k.key ~= "" then
			expect(`{k.key}: {taken[k.key] or "free"}`).to_be(`{k.key}: free`)
			taken[k.key] = k.id
		end
		expect(GROUPS[k.group]).to_be(true)
		expect(keys.get(k.id)).to_be(k)
	end
end)

test("Crosspond's defaults", function()
	local want = {
		["shell.toggle_sidebar"] = "cmd+b",
		["shell.toggle_files"] = "cmd+r",
		["shell.toggle_files_tab"] = "cmd+e",
		["shell.toggle_terminal"] = "cmd+j",
		["shell.model_picker"] = "cmd+/",
		["shell.archive"] = "cmd+shift+a",
		["shell.next_session"] = "ctrl+tab",
		["shell.previous_session"] = "ctrl+shift+tab",
		["shell.new_chat"] = "cmd+n",
		["shell.palette"] = "cmd+k",
	}
	for id, key in want do
		local k = keys.get(id)
		expect(k).never.to_be_nil()
		expect(`{id} {(k :: any).key}`).to_be(`{id} {key}`)
	end
	for i = 1, 9 do
		expect((keys.get(`shell.session_{i}`) :: any).key).to_be(`cmd+{i}`)
	end
end)

test("a shortcut another screen makes is listed as it makes it", function()
	-- (The browser tab's annotate: its own command, screens/panel/browser.)
	local k = keys.get("panel.annotate") :: any
	expect(k.key).to_be("cmd+shift+i")
	expect(k.group).to_be("Panels")
	expect(k.elsewhere).to_be(true)
end)

test("Reload Crosspond and Reload interface are the app's, with no key of their own", function()
	for _, id in { "shell.reload", "shell.reload_interface" } do
		local k = keys.get(id) :: any
		expect(k).never.to_be_nil()
		expect(k.group).to_be("App")
		expect(k.key).to_be("")
	end
	expect((keys.get("shell.reload") :: any).title).to_be("Reload Crosspond")
end)

-- ⌃Tab and ⌃⇧Tab step every room the sidebar draws, in the order it draws
-- them (issue #479). Issue #917 makes every top-level chat a room — bot-owned
-- ones included — so the step follows the room list's own order, and a group
-- folded past its first five leaves the rest out too. On the shell in
-- ui/shell_fixture.luau, whose `fixture.bot_chats` gives Atlas three rooms
-- beside its own chats (`Tidy the tests` folded under Show 1 more).
local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:frames(30)
	return app
end

local function route(app: any): string
	return tostring(app:state("shell_route_path"))
end

test("⌃Tab steps a bot's room too, and ⌃⇧Tab back, in the sidebar's own order", function()
	local app = open()
	-- (The bot rooms stand in Atlas beside the person's chats, newest first;
	-- `Tidy the tests` is folded under the group's Show 1 more, so the step
	-- leaves it out.)
	local order = { "bot-sora", "bot-umi", "bot-umi-2", "a1", "a2", "b1", "b2" }
	expect(table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")).to_be(table.concat(order, ","))
	app:command("shell.session_1")
	expect(route(app)).to_be("/session/bot-sora")
	for i = 2, #order do
		app:command("shell.next_session")
		app:frames(20)
		expect(route(app)).to_be(`/session/{order[i]}`)
	end
	-- Round to the list's first again.
	app:command("shell.next_session")
	app:frames(20)
	expect(route(app)).to_be("/session/bot-sora")
	-- Back the way it came.
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/b2")
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/b1")
	-- From a new chat, ⌃⇧Tab reaches the list's last.
	app:command("shell.new_chat")
	app:frames(30)
	expect(route(app)).to_be("/")
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/b2")
	expect(app:error()).to_be(nil)
end)

test("⌃Tab steps every room: bots have a directory entry, not a tree", function()
	local app = open()
	-- (No bots tree or tabs: rooms are the one list, and bots are behind the
	-- Bots entry.)
	expect(app:has("#sidebar-bots")).to_be(false)
	expect(app:has("#sidebar-bots-entry")).to_be(true)
	expect(app:has('#shell-sidebar >> role:button "Wiki articles"')).to_be(true)
	expect(table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")).to_be("bot-sora,bot-umi,bot-umi-2,a1,a2,b1,b2")
	app:command("shell.session_5")
	expect(route(app)).to_be("/session/a2")
	expect(table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")).to_be("bot-sora,bot-umi,bot-umi-2,a1,a2,b1,b2")
	expect(app:error()).to_be(nil)
end)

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

-- ⌃Tab and ⌃⇧Tab step every chat the sidebar draws, in the order it draws
-- them: a bot's chats stand above the Chat section's, so the step starts
-- with them (issue #479). Since issue #425's Phase 3 that is *every* chat the
-- person talks to a bot in — Sora's and both of Umi's — because none of them
-- is the bot's row itself any more. Folded, the bots' rows show nowhere and
-- the step leaves them be, as it leaves a folded group's own. On the shell in
-- ui/shell_fixture.luau, whose `fixture.bot_chats` gives Umi two chats under
-- its row and Sora one under its own.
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

test("⌃Tab steps a bot's chat too, and ⌃⇧Tab back, in the sidebar's own order", function()
	local app = open()
	-- (Umi's chat is the sidebar's first chat row: its branch stands under
	-- the Bots section, above the list's.)
	expect(table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")).to_be("bot-sora,bot-umi,bot-umi-2,a1,a2,a3,b1,b2")
	app:command("shell.session_1")
	expect(route(app)).to_be("/session/a1")
	-- Forward, past the list's last, to the bots' chats.
	for _, id in { "a2", "a3", "b1", "b2", "bot-sora", "bot-umi", "bot-umi-2" } do
		app:command("shell.next_session")
		app:frames(20)
		expect(route(app)).to_be(`/session/{id}`)
	end
	-- Round to the list's first again.
	app:command("shell.next_session")
	app:frames(20)
	expect(route(app)).to_be("/session/a1")
	-- Back the way it came.
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/bot-umi-2")
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/bot-umi")
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/bot-sora")
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/b2")
	-- From a new chat, the bots' chat is the first ⌃⇧Tab's.
	app:command("shell.new_chat")
	app:frames(30)
	expect(route(app)).to_be("/")
	app:command("shell.previous_session")
	app:frames(20)
	expect(route(app)).to_be("/session/b2")
	expect(app:error()).to_be_nil()
end)

test("⌃Tab leaves a bot's chats be while the Bots section is folded", function()
	local app = open()
	-- (Folded, its rows show nowhere: the step goes by the list's own, as a
	-- folded group's sessions are not stepped to.)
	app:click('#sidebar-bots >> role:button "Bots"')
	app:frames(40)
	expect(app:has('#shell-sidebar >> role:button "Wiki articles"')).to_be(false)
	expect(table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")).to_be("a1,a2,a3,b1,b2")
	app:command("shell.session_5")
	expect(route(app)).to_be("/session/b2")
	app:command("shell.next_session")
	app:frames(20)
	expect(route(app)).to_be("/session/a1")
	-- Opened again, it is back at the head of the step. (Stepping to an
	-- ordinary chat moved the sidebar to Chats, as opening one does; Bots is
	-- a click back.)
	app:click('#sidebar-tabs >> role:radio "Bots"')
	app:frames(20)
	app:click('#sidebar-bots >> role:button "Bots 2"')
	app:frames(40)
	expect(table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")).to_be("bot-sora,bot-umi,bot-umi-2,a1,a2,a3,b1,b2")
	expect(app:error()).to_be_nil()
end)

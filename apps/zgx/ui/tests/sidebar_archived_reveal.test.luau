-- An archived bot's chat opened from the palette stays under the Bots tab:
-- the bot and that chat stand there temporarily while the chat is open, and
-- leave when the chat is closed or left, with the bot still archived and
-- no restore sent to the host. Sending in that chat restores both the chat
-- and its bot for good (the engine's unarchive-on-send, mirrored here by
-- the fixture's chat store).

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("fixture.archived_bot_chat")
	app:frames(30)
	return app
end

local function chosen(app: any, name: string): boolean
	local tree = app:tree(`#sidebar-tabs >> role:radio "{name}"`)
	return tree ~= "" and string.find(tree, "checked", 1, true) ~= nil and string.find(tree, "unchecked", 1, true) == nil
end

local function pick(app: any, words: string)
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', words)
	app:frames(30)
	app:key("Enter")
	app:frames(30)
end

local function has_id(list: { any }?, id: string): boolean
	for _, row in list or {} do
		if row.id == id then
			return true
		end
	end
	return false
end

test("the sidebar tabs: an archived bot's chat from the palette stays on Bots, temporarily", function()
	local app = open()
	-- (Its archived chat is found by the palette, marked archived.)
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', "Old draft")
	app:frames(30)
	expect(app:has('role:option "Old draft"')).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/bot-old")
	expect(app:state("shell_selected")).to_be("bot-old")
	-- (The Bots side, not Chats: the archived bot and its open chat are there.)
	expect(chosen(app, "Bots")).to_be(true)
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Old bot"`)).to_be(true)
	expect(app:has("#bot-chat-bot-old")).to_be(true)
	-- (The live bot is still there beside it.)
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Umi"`)).to_be(true)
	-- (Nothing restored the bot: no archive call, just the open chat.)
	expect(app:state("calls")).never.to_contain("bot_archive:oldbot:false")
	expect(app:state("calls")).never.to_contain("unarchive:bot-old")
	-- (Leaving the chat removes the temporary row; the bot stays archived.)
	app:command("shell.new_chat")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Old bot"`)).to_be(false)
	expect(app:has("#bot-chat-bot-old")).to_be(false)
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Umi"`)).to_be(true)
	expect(app:state("calls")).never.to_contain("bot_archive:oldbot:false")
	-- (Choosing it from another chat brings Bots forward; choosing another
	-- chat afterwards brings Chats back.)
	app:click(`{SIDE} >> #sidebar-bots >> role:button "Umi"`)
	app:frames(30)
	app:click('#sidebar-tabs >> role:radio "Chats"')
	app:frames(30)
	app:click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(30)
	expect(chosen(app, "Chats")).to_be(true)
	pick(app, "Old draft")
	expect(chosen(app, "Bots")).to_be(true)
	expect(app:has("#bot-chat-bot-old")).to_be(true)
	pick(app, "Fix the build")
	expect(chosen(app, "Chats")).to_be(true)
	expect(app:has("#bot-chat-bot-old")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sending in an archived bot's chat restores the bot and chat permanently", function()
	local app = open()
	pick(app, "Old draft")
	expect(app:state("shell_route_path")).to_be("/session/bot-old")
	expect(app:has("#bot-chat-bot-old")).to_be(true)
	-- (Nothing restored yet, and the UI writes no archive call itself.)
	local before = app:state("sessions") or {}
	expect(has_id(before.archived_bots, "oldbot")).to_be(true)
	expect(has_id(before.archived, "bot-old")).to_be(true)
	app:type('role:textbox "Message"', "Back again")
	app:key("Enter")
	app:frames(40)
	local sent = app:state("fixture_sent") or {}
	expect(#sent).to_be(1)
	expect(sent[1].session).to_be("bot-old")
	expect(sent[1].text).to_be("Back again")
	expect(app:state("calls")).never.to_contain("unarchive:bot-old")
	expect(app:state("calls")).never.to_contain("bot_archive:oldbot:false")
	-- (The host's unarchive-on-send mirrored: both are live now.)
	local now = app:state("sessions") or {}
	expect(has_id(now.bots, "oldbot")).to_be(true)
	expect(has_id(now.archived_bots, "oldbot")).to_be(false)
	expect(has_id(now.chats, "bot-old")).to_be(true)
	expect(has_id(now.archived, "bot-old")).to_be(false)
	-- (Leaving the chat keeps the restored bot and chat in the normal list.)
	app:command("shell.new_chat")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has(`{SIDE} >> #sidebar-bots >> role:button "Old bot"`)).to_be(true)
	expect(app:has("#bot-chat-bot-old")).to_be(true)
	expect(app:error()).to_be(nil)
end)

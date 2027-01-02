-- Shared Bot v2 (PR 3): multiple shared rooms on the Dashboard's
-- shared_members widget. The room switcher filters the shared log by room,
-- posts carry the selected room id, and only the owner device can create,
-- rename, archive, or restore rooms.
--
-- Member: `fixture.shared_log` (rooms shared + design, one message in design).
-- Owner: `fixture.shared_members` (one default shared room).

local SIDE = "#shell-sidebar"
local COMPOSER = 'role:textbox "Message to share"'

local function open_owner(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1500)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_members")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	app:scroll("#bot-dashboard-widget-shared-members-scroll", 280)
	app:frames(10)
	return app
end

local function open_member(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1500)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_log")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

test("Shared Bot rooms: the switcher shows only the selected room's messages", function()
	local app = open_member()
	expect(app:has("#shared-bot-rooms")).to_be(true)
	expect(app:has("#shared-bot-room-switcher")).to_be(true)
	expect(app:has("#shared-bot-room-tab-shared")).to_be(true)
	expect(app:has("#shared-bot-room-tab-design")).to_be(true)
	-- (Members read every room but never get the owner's room controls.)
	expect(app:has("#shared-bot-room-management")).to_be(false)
	expect(app:has("#shared-bot-log-shared-message-1")).to_be(true)
	expect(app:has("#shared-bot-log-shared-message-2")).to_be(true)
	expect(app:has("#shared-bot-log-shared-message-3")).to_be(false)
	app:click("#shared-bot-room-tab-design")
	app:frames(20)
	expect(app:has("#shared-bot-log-shared-message-1")).to_be(false)
	expect(app:has("#shared-bot-log-shared-message-2")).to_be(false)
	expect(app:has("#shared-bot-log-shared-message-3")).to_be(true)
	local design = app:tree("#shared-bot-log-shared-message-3")
	expect(design:find("Design room note.", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot rooms: a confirmed post lands in the selected room, not the default", function()
	local app = open_member()
	app:click("#shared-bot-room-tab-design")
	app:frames(20)
	app:type(COMPOSER, "Design follow-up")
	app:frames(5)
	app:click("#shared-bot-post")
	app:frames(20)
	app:click('role:button "Share"')
	app:frames(30)
	expect(asked(app, "settings.engine:EnqueueSharedOutboxItem")).to_be(true)
	expect(asked(app, "settings.engine:FlushSharedOutbox")).to_be(true)
	local design_log = app:tree("#shared-bot-log")
	expect(design_log:find("Design follow-up", 1, true) ~= nil).to_be(true)
	-- (The pending row for the shared room flushed too, but it stays out of
	-- the design room's log.)
	expect(design_log:find("Still waiting to send this note.", 1, true)).to_be(nil)
	app:click("#shared-bot-room-tab-shared")
	app:frames(20)
	local shared_log = app:tree("#shared-bot-log")
	expect(shared_log:find("Design follow-up", 1, true)).to_be(nil)
	expect(shared_log:find("Still waiting to send this note.", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-log-shared-message-3")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot rooms: the owner creates, renames, archives, and restores a room", function()
	local app = open_owner()
	expect(app:has("#shared-bot-room-management")).to_be(true)
	expect(app:has("#shared-bot-room-archive")).to_be(true)
	expect(app:has("#shared-bot-room-restore")).to_be(false)
	app:type("#shared-bot-room-new-id", "ops")
	app:type("#shared-bot-room-new-title", "Ops")
	app:frames(5)
	app:click("#shared-bot-room-create")
	app:frames(30)
	expect(asked(app, "settings.engine:CreateSharedRoom")).to_be(true)
	expect(app:has("#shared-bot-room-tab-ops")).to_be(true)
	expect(app:tree("#shared-bot-room-tab-ops"):find("Ops", 1, true) ~= nil).to_be(true)
	app:fill("#shared-bot-room-rename-title", "Operations")
	app:frames(5)
	app:click("#shared-bot-room-rename")
	app:frames(30)
	expect(asked(app, "settings.engine:UpdateSharedRoom")).to_be(true)
	expect(app:tree("#shared-bot-room-tab-ops"):find("Operations", 1, true) ~= nil).to_be(true)
	app:click("#shared-bot-room-archive")
	app:frames(30)
	expect(asked(app, "settings.engine:SetSharedRoomArchived")).to_be(true)
	expect(app:has("#shared-bot-room-archive")).to_be(false)
	expect(app:has("#shared-bot-room-restore")).to_be(true)
	expect(app:has("#shared-bot-room-archived-note")).to_be(true)
	local archived_tab = app:tree("#shared-bot-room-tab-ops")
	expect(archived_tab:find("archived", 1, true) ~= nil).to_be(true)
	-- (An archived room cannot be posted to from the composer.)
	app:type(COMPOSER, "Should not send")
	app:frames(5)
	app:click("#shared-bot-post")
	app:frames(20)
	expect(asked(app, "settings.engine:PreviewSharedMessage")).to_be(false)
	app:click("#shared-bot-room-restore")
	app:frames(30)
	expect(app:has("#shared-bot-room-archived-note")).to_be(false)
	expect(app:has("#shared-bot-room-archive")).to_be(true)
	expect(app:tree("#shared-bot-room-tab-ops"):find("Operations", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

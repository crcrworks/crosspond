-- Shared Bot v1 (PR 5): the append-only shared log, explicit post/confirm
-- with the engine's redaction preview, the device-local outbox, and
-- SharedBotLink, all on the Dashboard's shared_members widget.
--
-- On ui/shell_fixture.luau (`fixture.shared_log`): a member replica linked to
-- Umi with two fetched shared-log rows, one pending outbox row, and one
-- existing local bot link.

local SIDE = "#shell-sidebar"
local COMPOSER = 'role:textbox "Message to share"'

local function open(offline: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_log")
	if offline then
		app:command("settings_stub.shared_offline")
	end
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

local function post(app: any, text: string)
	app:type(COMPOSER, text)
	app:frames(5)
	app:click("#shared-bot-post")
	app:frames(20)
end

test("Shared Bot room: the append-only log shows the fetched rows and their senders", function()
	local app = open()
	expect(app:has("#shared-bot-log")).to_be(true)
	expect(app:has("#shared-bot-log-shared-message-1")).to_be(true)
	expect(app:has("#shared-bot-log-shared-message-2")).to_be(true)
	local first = app:tree("#shared-bot-log-shared-message-1")
	expect(first:find("Mina", 1, true) ~= nil).to_be(true)
	expect(first:find("Welcome to the shared room.", 1, true) ~= nil).to_be(true)
	local second = app:tree("#shared-bot-log-shared-message-2")
	expect(second:find("Bot final", 1, true) ~= nil).to_be(true)
	-- (Quoted URLs and commands stay literal text: nothing is fetched or run
	-- by rendering the log.)
	expect(second:find("https://example.com", 1, true) ~= nil).to_be(true)
	expect(second:find("run ls", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: posting previews redaction, confirms explicitly, and flushes once", function()
	local app = open()
	post(app, "Hello shared room")
	expect(asked(app, "settings.engine:PreviewSharedMessage")).to_be(true)
	expect(app:has("#shared-bot-preview-text")).to_be(true)
	local preview = app:tree("#shared-bot-preview-text")
	expect(preview:find("Hello shared room", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-preview-notice")).to_be(true)
	expect(asked(app, "settings.engine:EnqueueSharedOutboxItem")).to_be(false)
	app:click('role:button "Share"')
	app:frames(30)
	expect(asked(app, "settings.engine:EnqueueSharedOutboxItem")).to_be(true)
	expect(asked(app, "settings.engine:FlushSharedOutbox")).to_be(true)
	expect(app:has("#shared-bot-log")).to_be(true)
	local log = app:tree("#shared-bot-log")
	expect(log:find("Hello shared room", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-outbox")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: the preview shows what redaction removed before sharing", function()
	local app = open()
	post(app, "my key sk-secret-123")
	local preview = app:tree("#shared-bot-preview-text")
	expect(preview:find("[redacted]", 1, true) ~= nil).to_be(true)
	expect(preview:find("sk-secret-123", 1, true)).to_be(nil)
	expect(app:has("#shared-bot-preview-redacted")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: a blocked redaction cannot be shared and queues nothing", function()
	local app = open()
	app:command("settings_stub.shared_block_next")
	post(app, "This must not leave the device")
	expect(app:has("#shared-bot-preview-blocked")).to_be(true)
	local blocked = app:tree("#shared-bot-preview-blocked")
	expect(blocked:find("could not", 1, true) ~= nil).to_be(true)
	app:click('role:button "Share"')
	app:frames(20)
	expect(asked(app, "settings.engine:EnqueueSharedOutboxItem")).to_be(false)
	expect(asked(app, "settings.engine:SubmitSharedMessage")).to_be(false)
	local log = app:tree("#shared-bot-log")
	expect(log:find("This must not leave the device", 1, true)).to_be(nil)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: an offline owner keeps the confirmed post pending in the outbox until flushed", function()
	local app = open(true)
	expect(app:has("#shared-bot-outbox")).to_be(true)
	expect(app:has("#shared-bot-outbox-key-pending-1")).to_be(true)
	post(app, "Offline note")
	app:click('role:button "Share"')
	app:frames(30)
	expect(asked(app, "settings.engine:EnqueueSharedOutboxItem")).to_be(true)
	expect(asked(app, "settings.engine:FlushSharedOutbox")).to_be(true)
	local outbox = app:tree("#shared-bot-outbox")
	expect(outbox:find("Offline note", 1, true) ~= nil).to_be(true)
	expect(outbox:find("Still waiting to send this note.", 1, true) ~= nil).to_be(true)
	-- (A retry while still offline leaves both rows pending, with no duplicate
	-- shared-log rows.)
	app:click("#shared-bot-outbox-flush")
	app:frames(20)
	expect(app:tree("#shared-bot-outbox"):find("Offline note", 1, true) ~= nil).to_be(true)
	local log = app:tree("#shared-bot-log")
	expect(log:find("Offline note", 1, true)).to_be(nil)
	-- (The owner comes back: one flush accepts both rows and the outbox
	-- empties.)
	app:command("settings_stub.shared_online")
	app:click("#shared-bot-outbox-flush")
	app:frames(30)
	expect(app:has("#shared-bot-outbox")).to_be(false)
	local after = app:tree("#shared-bot-log")
	expect(after:find("Offline note", 1, true) ~= nil).to_be(true)
	expect(after:find("Still waiting to send this note.", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: a pending outbox row can be discarded before it is sent", function()
	local app = open(true)
	app:click("#shared-bot-outbox-discard-key-pending-1")
	app:frames(20)
	expect(asked(app, "settings.engine:DiscardSharedOutboxItem")).to_be(true)
	expect(app:has("#shared-bot-outbox")).to_be(false)
	expect(app:has("#shared-bot-outbox-key-pending-1")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: the local bot link can be unlinked and linked again", function()
	local app = open()
	app:scroll("#bot-dashboard-widget-shared-members-scroll", 1200)
	app:frames(10)
	expect(app:has("#shared-bot-link-umi")).to_be(true)
	expect(app:tree("#shared-bot-link-umi"):find("Umi", 1, true) ~= nil).to_be(true)
	app:click("#shared-bot-unlink-umi")
	app:frames(20)
	expect(asked(app, "settings.engine:UnlinkSharedBot")).to_be(true)
	expect(app:has("#shared-bot-links-empty")).to_be(true)
	app:click("#shared-bot-link-open")
	app:frames(20)
	expect(app:has("#shared-bot-link-choices")).to_be(true)
	expect(app:has("#shared-bot-link-choice-umi")).to_be(true)
	app:click("#shared-bot-link-choice-umi")
	app:frames(20)
	expect(asked(app, "settings.engine:LinkSharedBot")).to_be(true)
	expect(app:has("#shared-bot-link-umi")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot room: using a shared message passes it to the local bot explicitly", function()
	local app = open()
	expect(app:has("#shared-bot-use-shared-message-2")).to_be(true)
	app:click("#shared-bot-use-shared-message-2")
	app:frames(30)
	expect(asked(app, "settings.engine:SendSharedMessageToLocalBot")).to_be(true)
	expect(app:error()).to_be(nil)
end)

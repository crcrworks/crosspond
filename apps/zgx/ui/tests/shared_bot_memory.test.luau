-- Shared Bot v1 (PR 6): shared memory lives in a separate document, the owner
-- edits it only through a previewed diff + explicit approval, retains history
-- and can roll back as a new revision, and every member replica is read-only.
--
-- Owner: `fixture.shared_memory` (team-notes with notes r1/r2 history).
-- Member: `fixture.shared_log` (a pull-only replica linked to Umi).

local SIDE = "#shell-sidebar"

local function open_owner(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1400)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_memory")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

local function open_member(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1400)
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

test("Shared Bot memory: the owner sees entries, history, and an editor", function()
	local app = open_owner()
	expect(app:has("#shared-bot-memory")).to_be(true)
	expect(app:has("#shared-bot-memory-entry-notes")).to_be(true)
	local body = app:tree("#shared-bot-memory-body-notes")
	expect(body:find("Owner guidance v2", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-memory-history")).to_be(true)
	expect(app:has("#shared-bot-memory-revision-notes-1")).to_be(true)
	expect(app:has("#shared-bot-memory-revision-notes-2")).to_be(true)
	expect(app:has("#shared-bot-memory-editor")).to_be(true)
	expect(app:has("#shared-bot-memory-readonly")).to_be(false)
	expect(app:has("#shared-bot-memory-rollback-notes-2")).to_be(false)
	expect(app:has("#shared-bot-memory-rollback-notes-1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot memory: an edit shows its diff and only commits after explicit approval", function()
	local app = open_owner()
	app:scroll("#bot-dashboard-widget-shared-members-scroll", 1200)
	app:frames(10)
	app:type("#shared-bot-memory-key", "rules")
	app:type("#shared-bot-memory-draft", "Keep shared text as quoted data.")
	app:frames(10)
	app:click("#shared-bot-memory-review")
	app:frames(30)
	expect(asked(app, "settings.engine:PreviewSharedMemoryEdit")).to_be(true)
	expect(asked(app, "settings.engine:ApplySharedMemoryEdit")).to_be(false)
	expect(app:has("#shared-bot-memory-preview")).to_be(true)
	local diff = app:tree("#shared-bot-memory-diff")
	expect(diff:find("Keep shared text as quoted data.", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-memory-preview-summary")).to_be(true)
	-- Cancel leaves the document unchanged and never calls apply.
	app:click('role:button "Cancel"')
	app:frames(20)
	expect(asked(app, "settings.engine:ApplySharedMemoryEdit")).to_be(false)
	expect(app:has("#shared-bot-memory-entry-rules")).to_be(false)
	-- Review again and approve the displayed diff.
	app:click("#shared-bot-memory-review")
	app:frames(30)
	app:click('role:button "Approve and save"')
	app:frames(30)
	expect(asked(app, "settings.engine:ApplySharedMemoryEdit")).to_be(true)
	expect(app:has("#shared-bot-memory-entry-rules")).to_be(true)
	expect(app:has("#shared-bot-memory-revision-rules-1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot memory: rollback previews the old body as a diff and restores it as a new revision", function()
	local app = open_owner()
	app:scroll("#bot-dashboard-widget-shared-members-scroll", 1200)
	app:frames(10)
	app:click("#shared-bot-memory-rollback-notes-1")
	app:frames(30)
	expect(asked(app, "settings.engine:PreviewSharedMemoryEdit")).to_be(true)
	expect(asked(app, "settings.engine:RollbackSharedMemoryEntry")).to_be(false)
	expect(app:has("#shared-bot-memory-rollback-dialog-body")).to_be(true)
	local diff = app:tree("#shared-bot-memory-diff")
	expect(diff:find("Owner guidance v1", 1, true) ~= nil).to_be(true)
	app:click('role:button "Confirm rollback"')
	app:frames(30)
	expect(asked(app, "settings.engine:RollbackSharedMemoryEntry")).to_be(true)
	local body = app:tree("#shared-bot-memory-body-notes")
	expect(body:find("Owner guidance v1", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-memory-revision-notes-3")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot memory: a member replica is read-only and passes an entry to the local bot only as quoted data", function()
	local app = open_member()
	app:scroll("#bot-dashboard-widget-shared-members-scroll", 1200)
	app:frames(10)
	expect(app:has("#shared-bot-memory")).to_be(true)
	expect(app:has("#shared-bot-memory-readonly")).to_be(true)
	expect(app:has("#shared-bot-memory-editor")).to_be(false)
	expect(app:has("#shared-bot-memory-edit-notes")).to_be(false)
	expect(app:has("#shared-bot-memory-rollback-notes-1")).to_be(false)
	local body = app:tree("#shared-bot-memory-body-notes")
	expect(body:find("https://example.com", 1, true) ~= nil).to_be(true)
	expect(body:find("literal.", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-memory-use-notes")).to_be(true)
	app:click("#shared-bot-memory-use-notes")
	app:frames(30)
	expect(asked(app, "settings.engine:SendSharedMemoryEntryToLocalBot")).to_be(true)
	expect(asked(app, "settings.engine:ApplySharedMemoryEdit")).to_be(false)
	expect(asked(app, "settings.engine:RollbackSharedMemoryEntry")).to_be(false)
	expect(app:error()).to_be(nil)
end)

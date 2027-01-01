-- Shared Bot v2 (PR 6): the Shared Bot sync summary on the Dashboard's
-- shared_members widget. It names where the last verified copy came from
-- (the owner device or a paired peer device), the verified epoch and
-- generation, when it was verified, and whether that verification is stale;
-- an authoritative owner document has no replica sync state to show, and a
-- replica is read-only while no peer or owner is reachable.
--
-- On ui/shell_fixture.luau (`fixture.shared_log`, a member replica linked to
-- Umi): peer-sourced, epoch 2 generation 7, verified two minutes ago;
-- `fixture.shared_sync_stale` turns the same replica into an owner-sourced
-- copy verified ten days ago.

local SIDE = "#shell-sidebar"

local function open(stale: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1400)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_log")
	if stale then
		app:command("fixture.shared_sync_stale")
	end
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

test("Shared Bot sync: a peer-sourced replica shows the peer, epoch and generation, and fresh verification", function()
	local app = open()
	expect(app:has("#bot-dashboard-shared-sync")).to_be(true)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-source-peer")).to_be(true)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-source-owner")).to_be(false)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-source-unknown")).to_be(false)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-stale")).to_be(false)
	local sync = app:tree("#bot-dashboard-shared-sync")
	expect(sync:find("Synced from peer devbox", 1, true) ~= nil).to_be(true)
	expect(sync:find("Epoch 2 · Generation 7", 1, true) ~= nil).to_be(true)
	expect(app:has('#bot-dashboard-shared-sync-generation >> ~"Epoch 2 · Generation 7"')).to_be(true)
	local verified = app:tree("#bot-dashboard-shared-sync-verified")
	expect(verified:find("Last verified", 1, true) ~= nil).to_be(true)
	expect(verified:find("2 minutes ago", 1, true) ~= nil).to_be(true)
	-- (The member's local replica stays read-only.)
	expect(app:has("#shared-bot-memory-readonly")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot sync: an owner-sourced replica marks an old verification stale", function()
	local app = open(true)
	expect(app:has("#bot-dashboard-shared-sync")).to_be(true)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-source-owner")).to_be(true)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-source-peer")).to_be(false)
	expect(app:has("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-stale")).to_be(true)
	local sync = app:tree("#bot-dashboard-shared-sync")
	expect(sync:find("Synced from owner device", 1, true) ~= nil).to_be(true)
	expect(sync:find("Epoch 1 · Generation 3", 1, true) ~= nil).to_be(true)
	local stale = app:tree("#bot-dashboard-shared-sync >> .bot-dashboard-shared-sync-stale")
	expect(stale:find("Stale", 1, true) ~= nil).to_be(true)
	local verified = app:tree("#bot-dashboard-shared-sync-verified")
	expect(verified:find("Last verified", 1, true) ~= nil).to_be(true)
	expect(verified:find("1 week ago", 1, true) ~= nil).to_be(true)
	expect(app:has("#bot-dashboard-shared-sync-never")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("Shared Bot sync: an authoritative owner document shows no replica sync state", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_members")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	expect(app:has("#bot-dashboard-shared-members-card")).to_be(true)
	expect(app:has("#bot-dashboard-shared-sync")).to_be(false)
	expect(app:error()).to_be(nil)
end)

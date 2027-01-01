-- Shared Bot v1 (PR 4): the Dashboard's built-in `shared_members` widget.
-- It reads `account/shared_bots` (the engine's local Shared Bot document
-- replica), shows the active member count, the owner, each member's display
-- name, model (with harness only when the model name doesn't already say it),
-- and profile update time; a member whose model was never reported reads
-- "Not reported" and is never guessed at; old profiles are marked stale;
-- revoked members stay out of the count and sit in a collapsed area.
--
-- On ui/shell_fixture.luau (`fixture.shared_members`): Umi's Shared Bot with
-- three active members (owner Mina, Mei, and Ren whose model is unreported and
-- profile is ten days old), one invited member, and one revoked member.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_members")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

test("the shared members widget counts active members and shows owner, model and profile time", function()
	local app = open()
	expect(app:has("#bot-dashboard-shared-members-card")).to_be(true)
	expect(app:has("#bot-dashboard-widget-shared-members-scroll")).to_be(true)
	local active = app:tree("#bot-dashboard-shared-members-active")
	expect(active:find("3 active", 1, true) ~= nil).to_be(true)
	expect(app:has('#bot-dashboard-shared-members >> ~"3"')).to_be(true)
	-- (The owner is named and marked, with their model; the model name already
	-- carries the harness, so the harness isn't repeated.)
	expect(app:has('#bot-dashboard-shared-member-owner >> ~"Mina"')).to_be(true)
	expect(app:has('#bot-dashboard-shared-member-owner >> ~"claude-sonnet-4"')).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-owner >> .bot-dashboard-shared-member-owner")).to_be(true)
	expect(app:has('#bot-dashboard-shared-member-owner >> ~"Updated"')).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-owner >> .bot-dashboard-shared-member-stale")).to_be(false)
	-- (A model that doesn't say its harness keeps it, beside the model.)
	expect(app:has('#bot-dashboard-shared-member-mei >> ~"Mei"')).to_be(true)
	expect(app:has('#bot-dashboard-shared-member-mei >> ~"gpt-5.1 · codex"')).to_be(true)
	-- (No reported model: the row says so, never a guessed model.)
	expect(app:has('#bot-dashboard-shared-member-ren >> ~"Ren"')).to_be(true)
	expect(app:has('#bot-dashboard-shared-member-ren >> ~"Not reported"')).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-ren >> .bot-dashboard-shared-member-stale")).to_be(true)
	-- (Invited members are not active, and revoked members are neither active
	-- nor in the main list.)
	expect(app:has("#bot-dashboard-shared-member-newbie")).to_be(false)
	expect(app:has("#bot-dashboard-shared-member-old")).to_be(false)
	-- (Shared profiles carry only the boundary's fields: never local paths or
	-- provider keys.)
	local card = app:tree("#bot-dashboard-shared-members-card")
	expect(card:find("/work", 1, true)).to_be(nil)
	expect(card:find("sk-", 1, true)).to_be(nil)
	expect(app:error()).to_be(nil)
end)

test("revoked members stay out of the active count and open in a collapsed area", function()
	local app = open()
	expect(app:has('#bot-dashboard-shared-members-revoked-toggle >> ~"Revoked (1)"')).to_be(true)
	app:click("#bot-dashboard-shared-members-revoked-toggle")
	app:frames(30)
	expect(app:has('#bot-dashboard-shared-member-old >> ~"Old member"')).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-old")).to_be(true)
	local active = app:tree("#bot-dashboard-shared-members-active")
	expect(active:find("3 active", 1, true) ~= nil).to_be(true)
	app:click("#bot-dashboard-shared-members-revoked-toggle")
	app:frames(30)
	expect(app:has("#bot-dashboard-shared-member-old")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the shared members widget is a built-in catalog widget with its default half-width layout", function()
	local app = open()
	local function box(target: string): any
		local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
		return { x = tonumber(x), y = tonumber(y), w = tonumber(w), h = tonumber(h) }
	end
	local shared = box("#bot-dashboard-widget-shared_members")
	local usage = box("#bot-dashboard-widget-usage")
	expect(math.abs(shared.w - usage.w) < 4).to_be(true)
	-- (It is listed in the Dashboard's add palette as a built-in widget.)
	app:click("#bot-dashboard-edit")
	app:frames(30)
	app:click("#bot-dashboard-widget-add")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-palette")).to_be(true)
	expect(app:has("#bot-dashboard-widget-add-shared_members")).to_be(true)
	expect(app:has('#bot-dashboard-widget-palette-shared_members >> ~"Shared members"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a saved Dashboard layout keeps its hidden shared members widget across relaunch", function()
	local app = open()
	app:click("#bot-dashboard-edit")
	app:frames(30)
	app:click("#bot-dashboard-widget-shared_members-hide")
	app:frames(30)
	app:click("#bot-dashboard-widget-done")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-shared_members")).to_be(false)
	local again = open()
	expect(again:has("#bot-dashboard-widget-shared_members")).to_be(false)
	expect(again:has("#bot-dashboard-kpi-card")).to_be(true)
	expect(again:has("#bot-dashboard-shared-members-card")).to_be(false)
	expect(again:error()).to_be(nil)
end)

test("the owner sees per-device rows and revokes one device without removing the member", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("fixture.shared_members")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	-- (The authoritative owner device is marked and has no revoke control.)
	expect(app:has("#bot-dashboard-shared-member-device-owner-mac")).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-device-owner-mac >> .bot-dashboard-shared-member-device-owner")).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-device-revoke-owner-mac")).to_be(false)
	-- (A second owner device is a read-only replica and is revocable.)
	expect(app:has("#bot-dashboard-shared-member-device-owner-mac-mini >> .bot-dashboard-shared-member-device-replica")).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-device-revoke-owner-mac-mini")).to_be(true)
	-- (The UI states that device revoke and direct-pairing revoke are separate.)
	local note = app:tree("#bot-dashboard-shared-devices-note")
	expect(note:find("Device revoke stops Shared Bot access only", 1, true) ~= nil).to_be(true)
	expect(note:find("direct-pairing", 1, true) ~= nil).to_be(true)
	-- (Revoking one device of a multi-device member keeps the member active.)
	expect(app:has("#bot-dashboard-shared-member-device-revoke-mei-box")).to_be(true)
	app:click("#bot-dashboard-shared-member-device-revoke-mei-box")
	app:frames(30)
	expect(app:has("#bot-dashboard-shared-member-device-mei-box >> .bot-dashboard-shared-member-device-revoked-badge")).to_be(true)
	expect(app:has("#bot-dashboard-shared-member-mei")).to_be(true)
	local active = app:tree("#bot-dashboard-shared-members-active")
	expect(active:find("3 active", 1, true) ~= nil).to_be(true)
	expect(app:has("#bot-dashboard-shared-device-error")).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- Shared Bot v2 (PR 7): the first-class sharing surface in the Bot Dashboard
-- header — a persistent Invite button and compact create/invite/pending cards,
-- plus Settings → Devices' User ID and device-link steps.

local SIDE = "#shell-sidebar"
local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry or string.sub(c, 1, #entry + 1) == entry .. ":" then
			return true
		end
	end
	return false
end

local function open_bot(extra: { string }?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	for _, c in extra or {} do
		app:command(c)
	end
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

test("sharing UI: the header Invite creates sharing with Messages and Memory toggles and keeps a summary", function()
	local app = open_bot()
	expect(app:has("#bot-dashboard-invite")).to_be(true)
	expect(app:has("#bot-dashboard-sharing-summary")).to_be(false)
	app:click("#bot-dashboard-invite")
	app:frames(20)
	expect(app:has("#shared-bot-create-body")).to_be(true)
	expect(app:has("#shared-bot-create-messages >> role:switch")).to_be(true)
	expect(app:has("#shared-bot-create-memory >> role:switch")).to_be(true)
	app:click("#shared-bot-create-memory >> role:switch")
	app:frames(10)
	app:click('role:button "Create"')
	app:frames(30)
	expect(asked(app, "settings.engine:CreateSharedBot")).to_be(true)
	expect(asked(app, "settings.engine:LinkSharedBot")).to_be(true)
	expect(app:has("#bot-dashboard-sharing-summary")).to_be(true)
	expect(app:has("#bot-dashboard-invite")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sharing UI: the owner invites a paired device with one status row and a short label", function()
	local app = open_bot()
	app:click("#bot-dashboard-invite")
	app:frames(20)
	app:click('role:button "Create"')
	app:frames(30)
	app:click("#bot-dashboard-invite")
	app:frames(20)
	expect(app:has("#shared-bot-invite-body")).to_be(true)
	expect(app:has("#shared-bot-invite-row-box")).to_be(true)
	expect(app:has("#shared-bot-invite-box")).to_be(true)
	app:click("#shared-bot-invite-box")
	app:frames(30)
	expect(asked(app, "settings.engine:SharedBotInvite")).to_be(true)
	expect(app:has("#shared-bot-invite-box")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sharing UI: an incoming invite shows the owner's short ID and accepts with an optional local bot", function()
	local app = open_bot({ "fixture.shared_invite_incoming" })
	expect(app:has("#bot-dashboard-sharing-pending")).to_be(true)
	local owner = app:tree("#bot-dashboard-sharing-owner")
	expect(owner:find("uid:44444444", 1, true) ~= nil).to_be(true)
	expect(app:has("#shared-bot-accept")).to_be(true)
	expect(app:has("#shared-bot-decline")).to_be(true)
	app:click("#shared-bot-accept")
	app:frames(30)
	expect(asked(app, "settings.engine:AcceptSharedBotInvite")).to_be(true)
	expect(app:has("#bot-dashboard-sharing-pending")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sharing UI: an incoming invite can be declined locally without an RPC", function()
	local app = open_bot({ "fixture.shared_invite_incoming" })
	app:click("#shared-bot-decline")
	app:frames(20)
	expect(app:has("#bot-dashboard-sharing-pending")).to_be(false)
	expect(asked(app, "settings.engine:AcceptSharedBotInvite")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sharing UI: Settings Identity creates a User ID and runs the three compact device-link steps", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Devices"`)
	app:frames(30)
	app:scroll(PAGE, 2000)
	expect(app:has("#settings-identity-create")).to_be(true)
	app:click("#settings-identity-create")
	app:frames(30)
	expect(asked(app, "settings.engine:CreateUserId")).to_be(true)
	expect(app:has("#settings-identity-copy-user")).to_be(true)
	app:click("#settings-identity-offer-new")
	app:frames(30)
	expect(asked(app, "settings.engine:CreateDeviceLinkOffer")).to_be(true)
	expect(app:has("#settings-identity-offer-row")).to_be(true)
	local offer = '{"version":1,"deviceId":"mac","devicePublicKey":"fixture-device-public-key","nonce":"fixture-link-nonce","deviceName":"MacBook Pro","platform":"macos"}'
	app:type('#settings-identity-offer-input', offer)
	app:frames(10)
	app:click("#settings-identity-approve")
	app:frames(30)
	expect(asked(app, "settings.engine:ApproveDeviceLinkOffer")).to_be(true)
	expect(app:has("#settings-identity-answer-row")).to_be(true)
	local grant = '"grant":{"version":1,"grantId":"grant-fixture-1","userId":"uid:' .. string.rep("a", 64) .. '","userPublicKey":"fixture-user-public-key","deviceId":"mac","devicePublicKey":"fixture-device-public-key","deviceName":"MacBook Pro","platform":"macos","signature":"fixture-signature"}'
	local answer = '{"nonce":"fixture-link-nonce",' .. grant .. '}'
	app:type('#settings-identity-answer-input', answer)
	app:frames(10)
	app:click("#settings-identity-link")
	app:frames(30)
	expect(asked(app, "settings.engine:AcceptDeviceLinkAnswer")).to_be(true)
	expect(asked(app, "settings.engine:ListDeviceGrants")).to_be(true)
	expect(app:error()).to_be(nil)
end)

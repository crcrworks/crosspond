-- Settings → Devices' direct-sync row (ADR 0038, ADR 0039): the pairing
-- string this host serves, the same one `<data dir>/direct/pairing.txt`
-- holds, with Copy and a Reveal like a password's row. It is a credential:
-- masked until Revealed, and only ever copied — never said in a toast. Off,
-- the row says so; environment-controlled switches show a badge; a loopback
-- address warns that a phone cannot reach it; an engine too old for the
-- method says to update.
--
-- On the shell in ui/shell_fixture.luau, the engine's answer from
-- ui/settings_stub.luau (whose token is an obviously fake one: a fixture
-- must never carry a live string).

local PAGE = "#settings-page"
local NAV = "#settings-nav"
local STRING = `{PAGE} >> #settings-direct-sync-string`

-- The fake string the stub answers with, and the same one masked as the row
-- shows it before Reveal.
local FAKE = "crosspond-sync://mac-studio.example.ts.net:47821?token=fixture-not-a-real-token&pin=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
local MASKED = "crosspond-sync://mac-studio.example.ts.net:47821?token=••••••••&pin=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

local function open(page: string, before: { string }?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	for _, c in before or {} do
		app:command(c)
	end
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "{page}"`)
	app:frames(30)
	return app
end

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

test("the pairing string shows masked, Reveal shows it, and Copy takes the real one", function()
	local app = open("Devices")
	expect(asked(app, "settings.direct_sync")).to_be(true)
	-- The state line names the address it advertises, and the string is there
	-- — masked, so the bearer isn't on screen.
	expect(shows(app, PAGE, "Listening on mac-studio.example.ts.net:47821")).to_be(true)
	expect(app:text(STRING)).to_be(MASKED)
	expect(shows(app, PAGE, FAKE)).to_be(false)
	-- Revealed, the whole string shows; hidden again, the mask is back.
	app:click(`{PAGE} >> role:button "Reveal the pairing string"`)
	app:frames(10)
	expect(app:text(STRING)).to_be(FAKE)
	app:click(`{PAGE} >> role:button "Hide the pairing string"`)
	app:frames(10)
	expect(app:text(STRING)).to_be(MASKED)
	-- Copy puts the real string on the pasteboard, never the mask — and no
	-- toast repeats it.
	app:click(`{PAGE} >> role:button "Copy pairing string"`)
	app:frames(10)
	expect(app:clipboard()).to_be(FAKE)
	expect(shows(app, PAGE, "Copied")).to_be(false)
end)

test("off, the row says so — and nothing is copyable", function()
	local app = open("Devices", { "settings_stub.direct_sync_off" })
	expect(shows(app, PAGE, "Off")).to_be(true)
	expect(shows(app, PAGE, "ZERON_DIRECT_SYNC=1")).to_be(false)
	expect(shows(app, PAGE, "ZERON_DIRECT_SYNC_HOST")).to_be(false)
	-- No string, no Reveal, no Copy: there is nothing to paste anywhere.
	expect(app:has(STRING)).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Copy pairing string"`)).to_be(false)
	-- (The connect section's own hint names the scheme; this host's section
	-- says no string at all.)
	expect(shows(app, "#setting-direct_sync", "crosspond-sync://")).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Show pairing QR code"`)).to_be(false)
end)

test("the pairing QR code is made only when it is asked for, and hides again", function()
	local app = open("Devices")
	-- (The string is a credential: nothing asks for a QR of it until the
	-- person does.)
	expect(asked(app, "settings.direct_sync_qr")).to_be(false)
	expect(app:has("#settings-direct-sync-qr")).to_be(false)
	app:click(`{PAGE} >> role:button "Show pairing QR code"`)
	app:frames(10)
	expect(asked(app, "settings.direct_sync_qr")).to_be(true)
	expect(app:has("#settings-direct-sync-qr")).to_be(true)
	expect(shows(app, PAGE, "Scan it with Crosspond on your phone, in Connect to a Host.")).to_be(true)
	app:click(`{PAGE} >> role:button "Hide pairing QR code"`)
	app:frames(10)
	expect(app:has("#settings-direct-sync-qr")).to_be(false)
end)

test("a loopback address warns that a phone cannot reach it", function()
	local app = open("Devices", { "settings_stub.direct_sync_loopback" })
	expect(shows(app, PAGE, "Listening on 127.0.0.1:47821")).to_be(true)
	expect(shows(app, PAGE, "This string names 127.0.0.1")).to_be(true)
	expect(app:text(STRING)).to_contain("127.0.0.1:47821")
end)

test("an engine too old for the method says to update, not that it failed", function()
	local app = open("Devices", { "settings_stub.direct_sync_unavailable" })
	expect(shows(app, PAGE, "running an older Crosspond")).to_be(true)
	expect(app:has(STRING)).to_be(false)
end)

-- The ON/OFF switch (issue #626): the choice is saved through the engine and
-- the page asks for the restart that applies it; environment-controlled or
-- blocked states explain themselves in the OFF row.
test("the direct-sync switch saves the choice and restarts, on and off", function()
	local app = open("Devices")
	local sw = `{PAGE} >> role:switch "Direct sync"`
	expect(app:has(sw)).to_be(true)
	expect(app:tree(sw)).never.to_contain("unchecked")
	-- Off: saved, then the engine restarts so the listener stops.
	app:click(sw)
	app:frames(20)
	expect(asked(app, "settings.set_direct_sync")).to_be(true)
	expect(asked(app, "engine.restart")).to_be(true)
	expect(app:tree(sw)).to_contain("unchecked")
	expect(shows(app, PAGE, "Off")).to_be(true)
	expect(app:has(STRING)).to_be(false)
	-- On again: saved and restarted, and the pairing string is back.
	app:click(sw)
	app:frames(20)
	expect(app:tree(sw)).never.to_contain("unchecked")
	expect(shows(app, PAGE, "Listening on mac-studio.example.ts.net:47821")).to_be(true)
	expect(app:has(STRING)).to_be(true)
end)

test("an environment-controlled switch is fixed and says so", function()
	local app = open("Devices", { "settings_stub.direct_sync_env_off" })
	local sw = `{PAGE} >> role:switch "Direct sync"`
	expect(app:tree(sw)).to_contain("unchecked")
	expect(app:has(`{PAGE} >> .direct-sync-env-badge >> "ZERON_DIRECT_SYNC"`)).to_be(true)
	expect(shows(app, PAGE, "ZERON_DIRECT_SYNC turns direct sync off")).to_be(false)
	app:click(sw)
	app:frames(10)
	expect(asked(app, "settings.set_direct_sync")).to_be(false)
	expect(app:tree(sw)).to_contain("unchecked")
end)

test("a busy port shows Off with the reason, not a dead pairing string", function()
	local app = open("Devices", { "settings_stub.direct_sync_port_in_use" })
	expect(shows(app, PAGE, "Off")).to_be(true)
	expect(shows(app, PAGE, "port 47821 is already in")).to_be(true)
	expect(app:has(STRING)).to_be(false)
end)

test("a viewer stays off and says why it is not hosting", function()
	local app = open("Devices", { "settings_stub.direct_sync_viewer" })
	expect(shows(app, PAGE, "Off")).to_be(true)
	expect(shows(app, PAGE, "stays off because this computer")).to_be(true)
	expect(app:has(STRING)).to_be(false)
end)

-- The connection kind picker (issue #650): local does not use Tailscale and
-- advertises loopback; Tailscale advertises the MagicDNS name. A choice is
-- saved through the engine and the page asks for the restart that applies it.
test("the connection type picker saves the kind and restarts", function()
	local app = open("Devices")
	local picker = `{PAGE} >> #settings-direct-sync-kind`
	expect(app:has(picker)).to_be(true)
	expect(app:tree(picker)).to_contain("Tailscale")
	app:click(`{picker} >> role:button`)
	app:frames(20)
	expect(app:has('role:menuitem "Local"')).to_be(true)
	app:click('role:menuitem "Local"')
	app:frames(20)
	expect(asked(app, "settings.set_direct_sync")).to_be(true)
	expect(asked(app, "engine.restart")).to_be(true)
	expect(app:tree(picker)).to_contain("Local")
	expect(shows(app, PAGE, "Listening on 127.0.0.1:47821")).to_be(true)
	expect(shows(app, PAGE, "This string names 127.0.0.1")).to_be(true)
	-- And back to Tailscale: saved and restarted again.
	app:click(`{picker} >> role:button`)
	app:frames(20)
	app:click('role:menuitem "Tailscale"')
	app:frames(20)
	expect(app:tree(picker)).to_contain("Tailscale")
	expect(shows(app, PAGE, "Listening on mac-studio.example.ts.net:47821")).to_be(true)
end)

test("an environment-fixed connection type locks the picker", function()
	local app = open("Devices", { "settings_stub.direct_sync_env_kind" })
	local picker = `{PAGE} >> #settings-direct-sync-kind`
	expect(app:tree(picker)).to_contain("Local")
	expect(app:tree(picker)).to_contain("disabled")
	expect(app:has(`{PAGE} >> .direct-sync-env-badge >> "ZERON_DIRECT_SYNC"`)).to_be(true)
	expect(shows(app, PAGE, "ZERON_DIRECT_SYNC_TAILSCALE fixes")).to_be(false)
	app:click(`{picker} >> role:button`)
	app:frames(10)
	expect(app:has('role:menuitem "Tailscale"')).to_be(false)
	expect(asked(app, "settings.set_direct_sync")).to_be(false)
end)

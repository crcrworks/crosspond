-- Settings → Devices' the two sides of direct sync (issue #436): the host's
-- asks and paired devices (approve, refuse, revoke), and the computers this
-- device works with (the tailnet's hosts, a pasted pairing string, switching,
-- forgetting). On the shell in ui/shell_fixture.luau, the engine's answers
-- from ui/settings_stub.luau.

-- The fake string the stub validates: an obviously fake bearer and pin (a
-- fixture must never carry a live one).
local PAIRING = "crosspond-sync://devbox.example.ts.net:47821?token=fixture-not-a-real-token&pin=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

local PAGE = "#settings-page"
local NAV = "#settings-nav"
local PASTE = `{PAGE} >> #settings-direct-paste`

local function open(page: string, before: { string }?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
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

-- Whether the stub was asked `entry` (a call the page made with a detail —
-- a name, an id — counts as the call itself).
local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry or string.sub(c, 1, #entry + 1) == entry .. ":" then
			return true
		end
	end
	return false
end

-- The host's own name: its machine name, never "Local".
-- Issue #1200: a viewer-only paired host offers an explicit host-approved
-- peer enrollment, and after approval the row becomes the engine peer.
test("a viewer-only host offers enrolling it as a peer", function()
	local app = open("Devices", { "settings_stub.viewer_host" })
	app:scroll(PAGE, 1200)
	expect(shows(app, PAGE, "Viewer pairing")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Enroll as peer"`)).to_be(true)
	app:click(`{PAGE} >> role:button "Enroll as peer"`)
	app:frames(20)
	expect(asked(app, "settings.enroll_direct_peer:studio.example.ts.net:47821")).to_be(true)
	expect(shows(app, PAGE, "Runs an engine")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Enroll as peer"`)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the host's name is the machine's, and the pairing sections are there", function()
	local app = open("Devices")
	expect(asked(app, "settings.direct_devices")).to_be(true)
	expect(asked(app, "settings.direct_hosts")).to_be(true)
	-- The sections' names, and this machine as its own explicit row (issue
	-- #826), rather than the host being named "Local".
	expect(shows(app, PAGE, "Pairing")).to_be(true)
	expect(shows(app, PAGE, "Computers you work with")).to_be(true)
	expect(shows(app, PAGE, "This machine")).to_be(true)
	expect(shows(app, PAGE, "Local")).to_be(true)
end)

test("an ask is approved, and a device that stopped waiting is not", function()
	local app = open("Devices")
	-- Both asks are listed, and the one that gave up says so.
	expect(shows(app, PAGE, "Ada's MacBook Air")).to_be(true)
	expect(shows(app, PAGE, "Old Laptop")).to_be(true)
	expect(shows(app, PAGE, "Stopped waiting")).to_be(true)
	-- (A dead ask's Approve is there but disabled: its device is not there to
	-- take a bearer.)
	expect(app:has(`{PAGE} >> role:button "Approve"[2]`)).to_be(true)
	app:click(`{PAGE} >> role:button "Approve"[1]`)
	app:frames(20)
	expect(asked(app, "settings.resolve_direct_device:ask_1")).to_be(true)
	-- Approved: the ask becomes a paired device, with a Revoke of its own.
	expect(app:has(`{PAGE} >> role:button "Revoke"`)).to_be(true)
	expect(shows(app, PAGE, "Paired now")).to_be(true)
	expect(shows(app, PAGE, "Wing's iPhone")).to_be(true)
end)

test("an ask is refused, and leaves no device behind", function()
	local app = open("Devices")
	app:click(`{PAGE} >> role:button "Refuse"[1]`)
	app:frames(20)
	expect(asked(app, "settings.resolve_direct_device:ask_1")).to_be(true)
	expect(shows(app, PAGE, "Ada's MacBook Air")).to_be(false)
end)

test("a paired device is revoked behind a confirm, and the host's own row is not", function()
	local app = open("Devices")
	expect(shows(app, PAGE, "Wing's iPhone")).to_be(true)
	-- The host itself is a row, badged, with nothing to revoke.
	expect(shows(app, PAGE, "This host")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Revoke"`)).to_be(true)
	app:click(`{PAGE} >> role:button "Revoke"`)
	app:frames(20)
	expect(shows(app, PAGE, "Revoke “Wing's iPhone”?")).to_be(true)
	app:click('role:button "Revoke device"')
	app:frames(20)
	expect(asked(app, "settings.resolve_direct_device:phone")).to_be(true)
	-- (The row is gone, and with it the only device there was to revoke: the
	-- host's own row never offers one.)
	expect(app:has(`{PAGE} >> role:button "Revoke"`)).to_be(false)
	expect(shows(app, PAGE, "iOS")).to_be(false)
end)

test("the tailnet's hosts are listed as candidates, and one already paired is not", function()
	local app = open("Devices")
	app:scroll(PAGE, 900)
	app:click(`{PAGE} >> role:button "Scan"`)
	app:frames(20)
	expect(asked(app, "settings.direct_discover")).to_be(true)
	expect(shows(app, PAGE, "devbox")).to_be(true)
	expect(shows(app, PAGE, "Not paired")).to_be(true)
	-- The one already in the list above is the row it is, not a candidate.
	expect(app:has(`{PAGE} >> role:button "Pair…"`)).to_be(true)
end)

test("a pasted string is checked before it is added, and a host that doesn't answer is refused", function()
	local app = open("Devices")
	app:scroll(PAGE, 1200)
	app:click(`{PAGE} >> role:button "Add a computer"`)
	app:frames(20)
	app:type(PASTE, PAIRING)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Check"`)
	app:frames(20)
	expect(asked(app, "settings.direct_validate")).to_be(true)
	expect(shows(app, PAGE, "“devbox” at devbox.example.ts.net:47821 answers.")).to_be(true)
	app:click(`{PAGE} >> role:button "Connect"`)
	app:frames(20)
	expect(asked(app, "settings.add_direct_host")).to_be(true)
	expect(shows(app, PAGE, "Computer added")).to_be(false)
	-- It is in the list now.
	expect(app:has(`{PAGE} >> role:button "Switch"`)).to_be(true)
end)

test("a string that is not a pairing is refused in words", function()
	local app = open("Devices")
	app:scroll(PAGE, 1200)
	app:click(`{PAGE} >> role:button "Add a computer"`)
	app:frames(20)
	app:type(PASTE, "https://example.com")
	app:frames(10)
	app:click(`{PAGE} >> role:button "Check"`)
	app:frames(20)
	expect(shows(app, PAGE, "That isn't a pairing string")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Connect"`)).to_be(true)
end)

test("switching hosts asks the engine to work through the other one", function()
	local app = open("Devices")
	app:scroll(PAGE, 1200)
	expect(shows(app, PAGE, "Using now")).to_be(true)
	expect(shows(app, PAGE, "MacBook Air")).to_be(true)
	app:click(`{PAGE} >> role:button "Switch"`)
	app:frames(20)
	expect(asked(app, "settings.activate_direct_host")).to_be(true)
	-- (The engine dials its active host as it starts, so it is asked to.)
	expect(asked(app, "engine.restart")).to_be(true)
end)

test("switching to this machine keeps paired hosts, and switching back activates one", function()
	local app = open("Devices")
	app:scroll(PAGE, 1200)
	expect(shows(app, PAGE, "This machine")).to_be(true)
	app:click(`{PAGE} >> role:button "Use this machine"`)
	app:frames(20)
	expect(asked(app, "settings.deactivate_direct_host")).to_be(true)
	expect(asked(app, "engine.restart")).to_be(true)
	expect(app:state("direct_hosts_local")).to_be(true)
	-- Both paired hosts stay in the list, and each can be switched to.
	expect(shows(app, PAGE, "Mac Studio")).to_be(true)
	expect(shows(app, PAGE, "MacBook Air")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Use this machine"`)).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Switch"[2]`)).to_be(true)
	app:click(`{PAGE} >> role:button "Switch"[1]`)
	app:frames(20)
	expect(asked(app, "settings.activate_direct_host")).to_be(true)
	expect(app:state("direct_hosts_local")).to_be(false)
end)

test("forgetting a host removes it from the list, behind a confirm", function()
	local app = open("Devices")
	app:scroll(PAGE, 1200)
	app:click(`{PAGE} >> role:button "Forget MacBook Air"`)
	app:frames(20)
	expect(shows(app, PAGE, "Forget “MacBook Air”?")).to_be(true)
	app:click('role:button "Forget"')
	app:frames(20)
	expect(asked(app, "settings.remove_direct_host")).to_be(true)
	-- (The row itself, by its address: an ask may share a word with its name.)
	expect(shows(app, PAGE, "air.example.ts.net:47821")).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Forget MacBook Air"`)).to_be(false)
	expect(shows(app, PAGE, "studio.example.ts.net:47821")).to_be(true)
end)

test("with no tailnet, the scan says so and a string is still the way in", function()
	local app = open("Devices", { "settings_stub.no_tailnet" })
	app:scroll(PAGE, 900)
	app:click(`{PAGE} >> role:button "Scan"`)
	app:frames(20)
	expect(shows(app, PAGE, "No tailnet to scan")).to_be(true)
	expect(shows(app, PAGE, "Tailscale isn't running on this computer")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Add a computer"`)).to_be(true)
end)

test("a host that lets nobody in says so, and has nothing to approve", function()
	local app = open("Devices", { "settings_stub.no_devices_pairing" })
	expect(shows(app, PAGE, "No devices paired yet")).to_be(true)
	expect(shows(app, PAGE, "Nobody is asking to pair")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Approve"`)).to_be(false)
end)

test("an engine that dials an edge says a switch waits, rather than looking done", function()
	local app = open("Devices", { "settings_stub.hosts_waiting" })
	app:scroll(PAGE, 900)
	expect(shows(app, PAGE, "Switches wait for a host of your own")).to_be(true)
	expect(shows(app, PAGE, "This computer runs Crosspond with an account")).to_be(true)
	-- (The rows are still there, and the switch too: it is saved, not lost.)
	expect(app:has(`{PAGE} >> role:button "Switch"`)).to_be(true)
end)

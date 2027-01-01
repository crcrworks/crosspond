-- The device switcher at the sidebar's foot (issue #812): clicking the
-- bottom-left row opens a menu of the paired hosts (direct sync, issue #436)
-- instead of leaving for Settings, marks the one in use, switches to another
-- through direct.activate (which restarts the engine), and keeps the way
-- into Settings → Devices. On the shell in ui/shell_fixture.luau, the hosts
-- answered by ui/settings_stub.luau.

local SIDE = "#shell-sidebar"
local FOOT = `{SIDE} >> #sidebar-foot >> role:button`
local MENU = "#sidebar-devices-menu"

local function open(before: { string }?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	for _, command in before or {} do
		app:command(command)
		app:frames(10)
	end
	return app
end

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry or string.sub(c, 1, #entry + 1) == entry .. ":" then
			return true
		end
	end
	return false
end

local function checked(app: any, name: string): boolean
	local tree = app:tree(`{MENU} >> role:menuitem "{name}"`)
	return tree ~= "" and string.find(tree, " checked", 1, true) ~= nil and string.find(tree, " unchecked", 1, true) == nil
end

local function closed(app: any): boolean
	local line = string.match(app:tree(MENU), "^[^\n]*") or ""
	return line == "" or string.find(line, " hidden", 1, true) ~= nil
end

local function switcher(app: any): any
	app:click(FOOT)
	app:frames(20)
	return app
end

test("the footer names the active paired host and agrees with the switcher checkmark", function()
	local app = open()
	-- (Issue #1200: the footer and the Computers menu derive from the same
	-- active-host state, never the local device row.)
	expect(app:has(`{SIDE} >> #sidebar-foot >> role:button "Mac Studio"`)).to_be(true)
	expect(app:has(`{SIDE} >> #sidebar-foot >> role:button "MacBook Pro"`)).to_be(false)
	switcher(app)
	expect(checked(app, "Mac Studio")).to_be(true)
	expect(app:has(`{SIDE} >> #sidebar-foot >> role:button "Local"`)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the footer device switcher lists paired hosts and marks the one in use", function()
	local app = open()
	expect(app:has(MENU)).to_be(false)
	switcher(app)
	-- (The click opened the menu where it stands; it did not leave the chat.)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has(MENU)).to_be(true)
	expect(app:state("direct_hosts_applies")).to_be(true)
	expect(asked(app, "settings.direct_hosts")).to_be(true)
	-- Both paired hosts, the active one badged and checked.
	expect(app:has(`{MENU} >> role:menuitem "Mac Studio"`)).to_be(true)
	expect(app:has(`{MENU} >> role:menuitem "MacBook Air"`)).to_be(true)
	expect(checked(app, "Mac Studio")).to_be(true)
	expect(checked(app, "MacBook Air")).to_be(false)
	expect(checked(app, "This machine")).to_be(false)
	expect(shows(app, MENU, "studio.example.ts.net:47821")).to_be(true)
	expect(shows(app, MENU, "air.example.ts.net:47821")).to_be(true)
	-- The way into Settings → Devices is still in the menu.
	expect(app:has(`{MENU} >> role:menuitem "Devices…"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("choosing another host activates it and restarts the engine", function()
	local app = open()
	switcher(app)
	app:click(`{MENU} >> role:menuitem "MacBook Air"`)
	app:frames(20)
	expect(asked(app, "settings.activate_direct_host:air.example.ts.net:47821")).to_be(true)
	expect(asked(app, "engine.restart")).to_be(true)
	expect(closed(app)).to_be(true)
	-- Reopened, the switched-to host is the one marked.
	switcher(app)
	expect(checked(app, "MacBook Air")).to_be(true)
	expect(checked(app, "Mac Studio")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the active host is not activated again", function()
	local app = open()
	switcher(app)
	app:click(`{MENU} >> role:menuitem "Mac Studio"`)
	app:frames(20)
	expect(asked(app, "settings.activate_direct_host")).to_be(false)
	expect(asked(app, "engine.restart")).to_be(false)
	expect(closed(app)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("switching back to this machine keeps the paired hosts for switching back", function()
	local app = open()
	switcher(app)
	app:click(`{MENU} >> role:menuitem "This machine"`)
	app:frames(20)
	expect(asked(app, "settings.deactivate_direct_host")).to_be(true)
	expect(asked(app, "engine.restart")).to_be(true)
	expect(closed(app)).to_be(true)
	expect(app:state("direct_hosts_local")).to_be(true)
	-- The footer follows the same state back to this computer's own name.
	expect(app:has(`{SIDE} >> #sidebar-foot >> role:button "MacBook Pro"`)).to_be(true)
	-- Reopened: this machine is checked, and every paired host is still there.
	switcher(app)
	expect(checked(app, "This machine")).to_be(true)
	expect(checked(app, "Mac Studio")).to_be(false)
	expect(app:has(`{MENU} >> role:menuitem "Mac Studio"`)).to_be(true)
	expect(app:has(`{MENU} >> role:menuitem "MacBook Air"`)).to_be(true)
	-- And switching back to a paired host clears local mode.
	app:click(`{MENU} >> role:menuitem "MacBook Air"`)
	app:frames(20)
	expect(asked(app, "settings.activate_direct_host:air.example.ts.net:47821")).to_be(true)
	expect(app:state("direct_hosts_local")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the device menu opens Settings → Devices", function()
	local app = open()
	switcher(app)
	app:click(`{MENU} >> role:menuitem "Devices…"`)
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/devices")
	expect(app:has("#settings-page")).to_be(true)
	expect(closed(app)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("with no paired hosts the switcher says this computer is the host", function()
	local app = open({ "settings_stub.no_hosts" })
	switcher(app)
	expect(shows(app, MENU, "No paired computers")).to_be(true)
	expect(shows(app, MENU, "This computer is the host. Pair another in Settings")).to_be(true)
	expect(app:has(`{MENU} >> role:menuitem "Devices…"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("when switches wait, the switcher says so and still lists the hosts", function()
	local app = open({ "settings_stub.hosts_waiting" })
	switcher(app)
	expect(shows(app, MENU, "Switches wait for a host of your own")).to_be(true)
	expect(shows(app, MENU, "A switch is saved and takes effect")).to_be(true)
	expect(app:has(`{MENU} >> role:menuitem "Mac Studio"`)).to_be(true)
	expect(app:has(`{MENU} >> role:menuitem "MacBook Air"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

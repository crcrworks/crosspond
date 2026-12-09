-- A launch before the engine has answered: nobody is called signed out, in
-- the sidebar's foot or on the Account page, nor told they have no sessions,
-- however long it takes; the engine saying so is what shows it. On the shell in ui/shell_fixture.luau, Settings'
-- host calls answered by ui/settings_stub.luau.

local SIDE = "#shell-sidebar"
-- (The foot itself: the list's rows may name this computer too, as a device
-- group's header and a chat's second line do.)
local FOOT = "#shell-sidebar >> #sidebar-foot"
local SIGNED_OUT_PAGE = "Sign in to show up as yourself across Crosspond."

local function open(command: string): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command(command)
	app:frames(20)
	return app
end

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

test("restoring: the sidebar's foot says no workspace of its own", function()
	local app = open("settings_stub.restoring")
	-- (The row is there, its name empty: nothing is claimed about who you are.)
	expect(shows(app, FOOT, "MacBook Pro")).to_be(false)
	expect(shows(app, FOOT, "This computer")).to_be(false)
end)

-- (This machine's name, from its own device row: `"Local"` is a
-- connection scope, not a computer — issue #436 §4.)
test("signed out, said by the engine: the sidebar's foot says this machine's name", function()
	local app = open("settings_stub.signed_out")
	expect(shows(app, FOOT, "MacBook Pro")).to_be(true)
	expect(shows(app, SIDE, "Local")).to_be(false)
end)

test("restoring: the Account page isn't the signed-out one", function()
	local app = open("settings_stub.restoring")
	app:command("shell.settings")
	app:frames(20)
	app:click(`#settings-nav >> role:tab "Account"`)
	app:frames(30)
	expect(shows(app, "#settings-page", SIGNED_OUT_PAGE)).to_be(false)
end)

test("signed out, said by the engine: the Account page offers signing in", function()
	local app = open("settings_stub.signed_out")
	app:command("shell.settings")
	app:frames(20)
	app:click(`#settings-nav >> role:tab "Account"`)
	app:frames(30)
	expect(shows(app, "#settings-page", SIGNED_OUT_PAGE)).to_be(true)
end)

test("loading: the sidebar doesn't say there are no sessions", function()
	local app = open("fixture.sessions_loading")
	expect(app:has("#sidebar-empty")).to_be(false)
end)

test("answered with none: the sidebar says so", function()
	local app = open("fixture.no_sessions")
	expect(app:has("#sidebar-empty")).to_be(true)
end)

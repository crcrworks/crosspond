-- A launch before the engine has answered: nobody is told they have no
-- sessions, however long it takes; the engine saying so is what shows it.
-- The sidebar's foot and Settings' pages name this computer, never an
-- account (there is none: ADR 0083). On the shell in ui/shell_fixture.luau,
-- Settings' host calls answered by ui/settings_stub.luau.

local SIDE = "#shell-sidebar"
-- (The foot itself: the list's rows may name this computer too, as a device
-- group's header and a chat's second line do.)
local FOOT = "#shell-sidebar >> #sidebar-foot"
local NO_ACCOUNT_PAGE = "Sign in to show up as yourself across Crosspond."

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

-- (This machine's name, from its own device row, at every launch: the foot
-- names the computer you are on, not an account — issue #436 §4, ADR 0083.)
test("the sidebar's foot names the active computer, never Local", function()
	local app = open("settings_stub.signed_out")
	-- (The fixture's active paired host is Mac Studio; the foot follows the
	-- same active-host state the switcher marks — issue #1200.)
	expect(shows(app, FOOT, "Mac Studio")).to_be(true)
	expect(shows(app, SIDE, "Local")).to_be(false)
end)

test("there is no Account page to be signed out of", function()
	for _, command in { "settings_stub.restoring", "settings_stub.signed_out" } do
		local app = open(command)
		app:command("shell.settings")
		app:frames(20)
		expect(app:has(`#settings-nav >> role:tab "Account"`)).to_be(false)
		expect(app:has(`#settings-nav >> role:tab "Devices"`)).to_be(true)
		local page = app:tree("#settings-page")
		expect(page:find(NO_ACCOUNT_PAGE, 1, true)).to_be_nil()
	end
end)

test("loading: the sidebar doesn't say there are no sessions", function()
	local app = open("fixture.sessions_loading")
	expect(app:has("#sidebar-empty")).to_be(false)
end)

test("answered with none: the sidebar says so", function()
	local app = open("fixture.no_sessions")
	expect(app:has("#sidebar-empty")).to_be(true)
end)

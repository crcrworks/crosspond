-- Issue #1200: the active paired host is a device context for fresh chats
-- only when its row is an engine peer, a viewer-only row says a peer pairing
-- is needed and offers enrollment, and fresh chats default there.

local SIDE = "#shell-sidebar"
local FOOT = `{SIDE} >> #sidebar-foot >> role:button "Mac Studio"`

local function open(before: { string }?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	for _, command in before or {} do
		app:command(command)
		app:frames(20)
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

test("a viewer-only paired host says a peer pairing is needed, not that it runs an engine", function()
	local app = open({ "settings_stub.viewer_host" })
	app:click(FOOT)
	app:frames(20)
	local menu = app:tree("#sidebar-devices-menu")
	expect(menu:find("Viewer pairing", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("an active peer host is the device fresh chats default to", function()
	local app = open({ "fixture.more_devices", "settings_stub.peer_host" })
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:state("chat_device")).to_be("studio")
	expect(app:error()).to_be(nil)
end)

test("local mode and a viewer-only host keep fresh chats on this machine", function()
	local viewer = open({ "fixture.more_devices", "settings_stub.viewer_host" })
	expect(viewer:state("chat_device")).to_be("mac")
	local local_mode = open({ "fixture.more_devices", "settings_stub.peer_host", "settings_stub.no_hosts" })
	expect(local_mode:state("chat_device")).to_be("mac")
	expect(local_mode:state("direct_hosts_local")).to_be(true)
end)

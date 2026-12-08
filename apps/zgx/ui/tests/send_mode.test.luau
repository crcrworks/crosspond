-- Settings → General → "Sending while it works" (issue #428): the device's
-- answer for a message sent while a turn runs. Nothing chosen here shows the
-- built-in default (steer); a pick writes the whole mode through the engine
-- (`settings.engine` → `SetSendMode`), and the line under the row says what
-- the mode does. On the shell in ui/shell_fixture.luau, whose settings host is
-- ui/settings_stub.luau (and its `GetSendMode`/`SetSendMode`).

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local PAGE = "#settings-page"
local NAV = "#settings-nav"

-- (A radio's line says "checked" or "unchecked": one contains the other.)
local function chosen(app: any, name: string): boolean
	local line = string.match(app:tree(`#settings-send-mode >> role:radio "{name}"`), "[^\n]+") or ""
	return string.find(line, " unchecked", 1, true) == nil and string.find(line, " checked", 1, true) ~= nil
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	return app
end

test("General offers a send mode, Steer by default, and says what it does", function()
	local app = open()
	expect(shows(app, PAGE, "Sending while it works")).to_be(true)
	-- Nothing chosen on this device: the built-in default is what the track
	-- marks, and the line under it says Steer goes into the running turn.
	expect(chosen(app, "Queue it")).to_be(false)
	expect(chosen(app, "Steer it in")).to_be(true)
	expect(shows(app, PAGE, "It goes into the turn at the agent's next step.")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("choosing Queue writes this device's send mode through the engine", function()
	local app = open()
	app:click("#settings-send-mode >> role:radio \"Queue it\"")
	app:frames(20)
	expect(chosen(app, "Queue it")).to_be(true)
	expect(chosen(app, "Steer it in")).to_be(false)
	expect(asked(app, "settings.engine:SetSendMode")).to_be(true)
	-- The row's own line follows what the mode does: a queued message waits for
	-- the turn to end.
	expect(shows(app, PAGE, "It waits in the queue, and goes when the turn ends.")).to_be(true)
	expect(shows(app, PAGE, "It goes into the turn at the agent's next step.")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("choosing Steer back writes it, and the row says what it does", function()
	local app = open()
	app:click("#settings-send-mode >> role:radio \"Queue it\"")
	app:frames(20)
	app:click("#settings-send-mode >> role:radio \"Steer it in\"")
	app:frames(20)
	expect(chosen(app, "Steer it in")).to_be(true)
	expect(chosen(app, "Queue it")).to_be(false)
	expect(shows(app, PAGE, "It goes into the turn at the agent's next step.")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("Settings search finds the send mode", function()
	local app = open()
	app:type(`{NAV} >> #settings-search`, "steer")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Sending while it works"`)).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("settings_search_lit")).to_be("send_mode")
end)

-- A bot's browser tab in the panel (issue #472): the page the host made for
-- it (`bot-<owner>-<n>`) is a tab of the session's panel, so a person can
-- see it — and the panel's take-over toggle hands it to them. On the panel in
-- ui/panel_fixture.luau, its pages stood in for.

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	for _ = 1, math.ceil((ms or 5000) / 50) do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function calls(app: any): string
	return app:state("test_web_calls") or ""
end

test("a bot's tab opens in the panel as a browser tab of its own", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	-- (The bot's page: the host made it, and the panel shows it by its id —
	-- never as a new `panel-browser-<tab>` page, which would be a second page
	-- of the same address.)
	app:set_state("test_bot_tab", { web = "bot-chat-a-1", url = "https://a.test/", owner = "chat-a" })
	app:command("test.open_bot_tab")
	app:frames(6)
	expect(app:state("test_bot_tab_shown")).to_be(true)
	expect(calls(app)).to_contain("web:bot-chat-a-1")
	expect(app:has("#panel-strip")).to_be(true)
end)

test("a bot's tab's take-over toggle is the person's to flip", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_bot_tab", { web = "bot-chat-a-1", url = "https://a.test/", owner = "chat-a" })
	app:command("test.open_bot_tab")
	app:frames(6)
	-- (The toggle shows for a bot's page and only one: a person's own tab has
	-- no bot to wait for.)
	expect(eventually(app, function()
		return app:has('role:switch "Take over"') or app:has('role:checkbox "Take over"') or app:has('role:button "Take over"')
	end)).to_be(true)
end)

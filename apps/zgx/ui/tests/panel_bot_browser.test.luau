-- The bot browser viewer (issue #535): the list of pages bots have open, the
-- empty state before there is one, and a row opening the actual page — the
-- same `web` id the host's browser registry acts on, never a copy.

local function calls(app: any): string
	return app:state("test_web_calls") or ""
end

test("the bot browser list opens on an empty state, not a tab of its own", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:state("test_bot_browser_shown")).to_be(true)
	expect(app:wait("#panel-bot-browser-tab1", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#panel-bot-browser-tab1")).to_contain("No bot is using the browser")
	-- (The list itself opens no page: nothing is mounted, and no address is
	-- loaded, until the person chooses a row.)
	expect(calls(app)).never.to_contain("web:bot-")
end)

test("a row opens the bot's own page with its owner in the list", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_browser_tabs", {
		{
			id = "tab-1",
			web = "bot-chata-1",
			owner = "chat-a",
			title = "Fix the parser",
			isTask = true,
			url = "https://example.com/",
			pageTitle = "Example Domain",
			loading = false,
			takenOver = false,
			visible = false,
		},
	})
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 5000 })).to_be(true)
	app:click("#panel-bot-browser-tab-bot-chata-1")
	app:frames(8)
	-- (The actual page: the panel mounts the host's page by id, so what the
	-- bot clicks is what the person sees, and the take-over toggle is the
	-- same page's.)
	expect(calls(app)).to_contain("web:bot-chata-1")
	expect(calls(app)).to_contain("load:https://example.com/")
	-- (Closing the viewer lets the page go, not end it: the bot's work goes
	-- on in the window's hidden mount.)
	app:command("test.close_active_tab")
	app:frames(6)
	expect(calls(app)).never.to_contain("close:bot-chata-1")
end)

test("a thread's list shows its own tabs alone", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
		{ id = "tab-2", web = "bot-chatb-1", owner = "chat-b", title = "Thread B", url = "https://b.test/", pageTitle = "B" },
	})
	app:set_state("test_bot_browser_owner", "chat-b")
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:wait("#panel-bot-browser-tab-bot-chatb-1", { timeout_ms = 5000 })).to_be(true)
	expect(app:has("#panel-bot-browser-tab-bot-chata-1")).to_be(false)
end)

test("a call the host has no handler for says so instead of showing only the heading", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_browser_tabs_throw", true)
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:wait("#panel-bot-browser-tab1", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#panel-bot-browser-tab1")).to_contain("Could not read the bot browser tabs")
end)

test("a read that failed once is read again, and rows come back", function()
	-- (A real call holds a promise userdata, and the pane must never decide
	-- from its shape that the host has no handler: it did, so a working read
	-- showed the error state over a fine engine (issue #549). A failure is
	-- only a failure until the next poll, which this follows.)
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_browser_tabs_failed", true)
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:wait("#panel-bot-browser-tab1", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#panel-bot-browser-tab1")).to_contain("Could not read the bot browser tabs")
	app:set_state("test_browser_tabs_failed", false)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 10000 })).to_be(true)
end)

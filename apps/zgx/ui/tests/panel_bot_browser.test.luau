-- The Browser's bot tabs (issue #535, merged into one Browser by issue #561):
-- the start page lists the pages bots have open, the empty state before there
-- is one, and a row opens the actual page — the same `web` id the host's
-- browser registry acts on, never a copy. The Browser itself is the panel's
-- one Browser entry: there is no second "Bot browser" panel tab.

local function calls(app: any): string
	return app:state("test_web_calls") or ""
end

test("the Browser start page lists the bots' tabs, and says so when there are none", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:state("test_bot_browser_shown")).to_be(true)
	expect(app:wait("#panel-bot-browser-tab1", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#panel-bot-browser-tab1")).to_contain("No bot is using the browser")
	-- (The Browser's start page opens no page of its own: nothing is mounted,
	-- and no address is loaded, until the person chooses a row or types one.)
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

test("a row's × ends the bot's own tab, and its row goes", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
		{ id = "tab-2", web = "bot-chatb-1", owner = "chat-b", title = "Thread B", url = "https://b.test/", pageTitle = "B" },
	})
	app:command("test.open_bot_browser")
	app:frames(10)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 5000 })).to_be(true)
	-- (The × is the row's own, there under the pointer as a panel tab's is;
	-- what a person reaches once the row is hovered.)
	app:hover("#panel-bot-browser-tab-bot-chata-1")
	app:frames(4)
	app:click("#panel-bot-browser-close-bot-chata-1")
	app:frames(10)
	-- (The bot's tab itself, not a viewer of it: the person is the owner, so
	-- the × is the call the bot's own `close` makes, naming that tab.)
	expect(app:state("test_browser_closed")).to_be("tab-1")
	-- (And the row goes with it — the list is the tabs that exist — while
	-- another chat's stays. Nothing was opened on the way.)
	expect(app:has("#panel-bot-browser-tab-bot-chata-1")).to_be(false)
	expect(app:has("#panel-bot-browser-tab-bot-chatb-1")).to_be(true)
	expect(calls(app)).never.to_contain("web:bot-chata-1")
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
	expect(app:tree("#panel-bot-browser-tab1")).to_contain("Could not read the bot tabs")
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
	expect(app:tree("#panel-bot-browser-tab1")).to_contain("Could not read the bot tabs")
	app:set_state("test_browser_tabs_failed", false)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 10000 })).to_be(true)
end)

test("a panel with no conversation (a project's own) shows no bot rows to click", function()
	-- (Issue #563: a project-only panel's key is `project:<id>`, so the
	-- panel's `open_bot` has no chat to open the page in and a row did
	-- nothing. The start page there is the address alone: no list, no
	-- dead rows — even with bot tabs waiting to be listed.)
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	-- (No conversation open: the panel is its project's, `session` resolves
	-- to none.)
	app:set_state("test_panel_session", {})
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:click("#panel-open-browser")
	app:frames(10)
	-- (The start page itself is there — the address — …)
	expect(app:wait('role:combobox "Address"', { timeout_ms = 15000 })).to_be(true)
	-- (… but no bot list comes with it: not its rows, not its empty state,
	-- however long the poll that would fill it runs.)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 3000 })).to_be(false)
	expect(app:has("#panel-bot-browser-tab1")).to_be(false)
	expect(calls(app)).never.to_contain("web:bot-")
end)

test("the zeron-v2 panel copy opens a bot row's page", function()
	-- (Issue #563, review: the template's panel copy is a whole second
	-- `screens/panel/init.luau`. The base panel's wiring passing says
	-- nothing about it: with the template in use, its `open_bot` (and its
	-- `open_bot_tab`) are what a row click reaches, so mount its panel
	-- (`test_panel_v2`) and click through it.)
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	app:set_state("test_panel_v2", true)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:click("#panel-open-browser")
	app:frames(10)
	expect(app:wait('role:combobox "Address"', { timeout_ms = 15000 })).to_be(true)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 5000 })).to_be(true)
	app:click("#panel-bot-browser-tab-bot-chata-1")
	app:frames(10)
	-- (The template panel's own `open_bot_tab` opened the actual page.)
	expect(calls(app)).to_contain("web:bot-chata-1")
	expect(calls(app)).to_contain("load:https://a.test/")
end)

test("a Browser given no open_bot lists no bot tabs, conversation or not", function()
	-- (Issue #563, review: a panel copy that predates `open_bot` passes
	-- none, and the Browser must not show a list whose rows go nowhere —
	-- even in a chat, where the other half of the condition holds. The
	-- bare Browser (`test.open_bare_browser`) is mounted with no
	-- `open_bot` and a chat's session.)
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	app:command("test.open_bare_browser")
	app:frames(10)
	expect(app:wait('role:combobox "Address"', { timeout_ms = 15000 })).to_be(true)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 3000 })).to_be(false)
	expect(app:has("#panel-bot-browser-tab1")).to_be(false)
end)

test("the start page list comes and goes as its panel gains and loses a conversation", function()
	-- (Issue #563, review: the start page is a presence keyed on whether
	-- the list shows, so a session arriving or going — the panel key
	-- following it from `project:<id>` to `chat:<id>` and back — takes
	-- the list with it, on the same mounted Browser.)
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	app:set_state("test_bare_open_bot", true)
	-- (No conversation yet: the bare session is empty, its key a project's.)
	app:set_state("test_bare_session", {})
	app:command("test.open_bare_browser")
	app:frames(10)
	expect(app:wait('role:combobox "Address"', { timeout_ms = 15000 })).to_be(true)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 3000 })).to_be(false)
	-- (A conversation arrives: the row, and clicking it reaches `open_bot`.)
	app:set_state("test_bare_session", { id = "chat-1", cwd = "/proj" })
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 15000 })).to_be(true)
	app:click("#panel-bot-browser-tab-bot-chata-1")
	app:frames(6)
	expect(app:state("test_bare_opened")).to_be("bot-chata-1")
	-- (And going again takes the list away on the same Browser.)
	app:set_state("test_bare_session", {})
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 5000 })).to_be(false)
	expect(app:wait('role:combobox "Address"', { timeout_ms = 5000 })).to_be(true)
end)

test("the panel's home has one Browser, whose start page has the address and the bots' tabs", function()
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	-- (Issue #561: the old Browser and the Bot browser were two entries
	-- side by side. There is one Browser now.)
	expect(app:has("#panel-open-browser")).to_be(true)
	expect(app:has("#panel-open-bot-browser")).to_be(false)
	expect(app:tree("#panel-empty")).never.to_contain("Bot browser")
	app:set_state("test_browser_tabs", {
		{ id = "tab-1", web = "bot-chata-1", owner = "chat-a", title = "Thread A", url = "https://a.test/", pageTitle = "A" },
	})
	app:click("#panel-open-browser")
	app:frames(10)
	-- The one place: where to go, and what the bots have open.
	expect(app:wait('role:combobox "Address"', { timeout_ms = 15000 })).to_be(true)
	expect(app:wait("#panel-bot-browser-tab-bot-chata-1", { timeout_ms = 5000 })).to_be(true)
	local s = ((app:state("panel_sessions") :: any) or {})["chat:chat-1"]
	local browsers = 0
	for _, t in (if s then s.tabs else {}) do
		if t.kind == "browser" then
			browsers += 1
		end
	end
	expect(browsers).to_be(1)
end)

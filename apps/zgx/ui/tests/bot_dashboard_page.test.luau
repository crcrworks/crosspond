-- A bot's own Dashboard script (issue #425, Phase 2): a bot home carrying
-- `dashboard.luau` renders that script as its Dashboard, a missing one renders
-- the Phase 1 default, and a broken one renders the default with the reason
-- named. The page itself runs in the host's sandbox (src/dashboards.rs), so
-- these tests drive the Dashboard's states through the fixture's own seams:
-- `fixture.dashboard_page` (a ready script), `fixture.dashboard_missing` and
-- `fixture.dashboard_broken` (the two fallbacks), which set the shared record
-- the page reads (`account/dashboards`) as the host would.
--
-- On ui/shell_fixture.luau: Umi's row, its chats, threads, tasks and
-- automations (`fixture.bot_chats`, `fixture.bot_work`).

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

test("a bot with no dashboard.luau draws the default Dashboard", function()
	local app = open()
	app:command("fixture.dashboard_missing")
	app:frames(30)
	-- (No file is the ordinary case: the Phase 1 Dashboard, whole, and no
	-- notice about a script that isn't there.)
	expect(app:has("#bot-dashboard-home")).to_be(true)
	expect(app:has("#bot-dashboard-conversations-card")).to_be(true)
	expect(app:has("#bot-dashboard-tasks-card")).to_be(true)
	expect(app:has("#bot-dashboard-page-error")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a missing file after a broken one puts the notice away again", function()
	local app = open()
	app:command("fixture.dashboard_broken")
	app:frames(30)
	expect(app:has("#bot-dashboard-page-error")).to_be(true)
	-- (The bot fixed its file: the notice goes with the reason, and the
	-- default Dashboard is left as it was.)
	app:command("fixture.dashboard_missing")
	app:frames(30)
	expect(app:has("#bot-dashboard-page-error")).to_be(false)
	expect(app:has("#bot-dashboard-home")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a broken dashboard.luau draws the default and names why", function()
	local app = open()
	app:command("fixture.dashboard_broken")
	app:frames(30)
	-- (The default Dashboard still stands: a script cannot take the page away.)
	expect(app:has("#bot-dashboard-home")).to_be(true)
	expect(app:has("#bot-dashboard-conversations-card")).to_be(true)
	-- (And the failure is explained, in the script's own words.)
	expect(app:has("#bot-dashboard-page-error")).to_be(true)
	expect(app:has("#bot-dashboard-page-error-why")).to_be(true)
	expect(app:has(`#bot-dashboard-page-error-why >> ~"does not compile"`)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's own Dashboard script is drawn in place of the default", function()
	local app = open()
	app:command("fixture.dashboard_page")
	app:frames(30)
	-- (The page's own tree, from its own data: the bot's name, its tasks and
	-- the words the script chose — not the default Dashboard's cards.)
	expect(app:has("#bot-dashboard-custom")).to_be(true)
	expect(app:has('#bot-dashboard-custom >> ~"Umi, at a glance"')).to_be(true)
	expect(app:has("#bot-dashboard-conversations-card")).to_be(false)
	expect(app:has("#bot-dashboard-home")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a page is read-only: it lists the bot's data and changes nothing", function()
	local app = open()
	app:command("fixture.dashboard_page")
	app:frames(30)
	-- (Its chats and its task are its data: the words on the page are the
	-- stores', and the task's status is the one it had.)
	expect(app:has('#bot-dashboard-custom >> ~"2 chats"')).to_be(true)
	expect(app:has('#bot-dashboard-custom >> ~"Read the wiki"')).to_be(true)
	expect(app:has('#bot-dashboard-custom >> ~"open"')).to_be(true)
	expect(app:state("calls")).to_be("")
	expect(app:error()).to_be(nil)
end)

test("a page's navigation is the Dashboard's own, and asks for nothing else", function()
	local app = open()
	app:command("fixture.dashboard_page")
	app:frames(30)
	-- (A click on the page's row asks the app to open a chat; the Dashboard
	-- does it, exactly as its own row does — the page cannot open one itself.)
	app:click('#bot-dashboard-custom >> role:button "Open a chat"')
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2")
	expect(app:state("shell_route_path")).to_be("/session/bot-umi-2")
	expect(app:error()).to_be(nil)
end)

test("a page may ask for a new chat, and the Dashboard's own rule answers it", function()
	local app = open()
	app:command("fixture.dashboard_page")
	app:frames(30)
	-- (The one-empty-chat rule, issue #212: Umi's own empty conversation is
	-- what both the page's ask and the Dashboard's `+` open — no chat is a
	-- main one to be passed over since issue #425's Phase 3.)
	app:click('#bot-dashboard-custom >> role:button "New chat"')
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi")
	expect(app:error()).to_be(nil)
end)

test("a page asking for anything else is refused by name", function()
	local app = open()
	app:command("fixture.dashboard_page")
	app:frames(30)
	-- (The page also carries a button that asks to run a turn. The seam honours
	-- navigations only, so nothing happens — and nothing is made, opened or
	-- sent.)
	app:click('#bot-dashboard-custom >> role:button "Run a turn"')
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("")
	expect(app:state("calls")).to_be("")
	expect(app:error()).to_be(nil)
end)

test("a page that asks while it renders makes no chat: a press is required", function()
	local app = open()
	app:command("fixture.dashboard_page")
	app:frames(30)
	-- (The fixture's page asks for a chat only when its control is pressed; a
	-- script that asks at the top of its view is the case the sandbox refuses
	-- — `crates/visual` tests it, and here the Dashboard's asks are empty
	-- until a press.)
	app:command("fixture.dashboard_ask_at_mount")
	app:frames(30)
	expect(app:state("calls")).to_be("")
	expect(app:state("fixture_open_chat")).to_be("")
	expect(app:error()).to_be(nil)
end)

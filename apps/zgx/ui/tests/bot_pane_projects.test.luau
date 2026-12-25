-- A bot's pane, its Projects section (issue #305, ADR 0013): the projects the
-- bot may work in — the app's own projects, linked to its row — a pick for the
-- rest, and the new-project flow opened for that bot, so a folder is added and
-- linked in one pass. The link is the bot's row (`LinkBotProject` /
-- `UnlinkBotProject`), the same one its prompt lists and its threads take a
-- workspace from, so Settings → Devices → Projects lists the same project.
--
-- On ui/bot_pane_fixture.luau (Ada's conversation, `pond` linked to it, `site`
-- and `notes` in the app's list, and a host that answers the project flow as
-- the engine would).

local LIST = "#palette-list"

local function open(): any
	local app = mount("bot_pane_fixture.luau")
	-- Tall enough for the whole settings stack: Projects follows Model
	-- (issue #319) and the worker's card stands between them (issue #316), and
	-- a short window clips its rows off the fold.
	app:resize(460, 1900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open the one under test.
	app:click("#panel-bot-info-group-projects")
	app:frames(30)
	return app
end

local function choose(app: any, label: string)
	expect(app:wait(`{LIST} >> role:option "{label}"`, { timeout_ms = 2000 })).to_be(true)
	app:click(`{LIST} >> role:option "{label}"`)
	app:frames(20)
end

-- A node's box from the tree the test host dumps, as bot_tree's.
local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

test("a bot's Projects section names the projects linked to it, and counts them", function()
	local app = open()
	-- The one its row links, by the project's own name and folder.
	expect(app:has("#panel-bot-info-project-p1")).to_be(true)
	expect(app:has('#panel-bot-info-project-p1 >> ~"pond"')).to_be(true)
	expect(app:has('#panel-bot-info-project-p1 >> ~"/Users/ada/pond"')).to_be(true)
	-- The rest are the picker's, never rows of their own.
	expect(app:has("#panel-bot-info-project-p2")).to_be(false)
	expect(app:has("#panel-bot-info-project-link")).to_be(true)
	expect(app:has("#panel-bot-info-project-new")).to_be(true)
	-- Folded, the group says how many (the count is its summary line).
	app:click("#panel-bot-info-group-projects")
	app:frames(20)
	expect(app:has('#panel-bot-info-group-projects >> ~"1 project"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a pick links that project to the bot, and the row follows the bot's row", function()
	local app = open()
	app:click("#panel-bot-info-project-link")
	app:frames(20)
	-- The projects not linked yet: by name, the folder under it.
	expect(app:has('#panel-bot-info-project-link >> role:menuitem ~"site"')).to_be(true)
	expect(app:has('#panel-bot-info-project-link >> role:menuitem ~"notes"')).to_be(true)
	expect(app:has('#panel-bot-info-project-link >> role:menuitem ~"pond"')).to_be(false)
	app:click('#panel-bot-info-project-link >> role:menuitem ~"site"')
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("link:Ada:p2")
	expect(app:has("#panel-bot-info-project-p2")).to_be(true)
	expect(app:has('#panel-bot-info-project-p2 >> ~"site"')).to_be(true)
	-- Gone from the picker it came from.
	app:click("#panel-bot-info-project-link")
	app:frames(20)
	expect(app:has('#panel-bot-info-project-link >> role:menuitem ~"site"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a project let go leaves the bot, and its home is what the pane says", function()
	local app = open()
	app:click("#panel-bot-info-project-unlink-p1")
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("unlink:Ada:p1")
	expect(app:has("#panel-bot-info-project-p1")).to_be(false)
	expect(app:has("#panel-bot-info-projects-empty")).to_be(true)
	expect(app:has('#panel-bot-info-projects-empty >> ~"work in its home"')).to_be(true)
	-- The app's project is still the app's: unlinking is not removing it.
	app:click("#panel-bot-info-project-link")
	app:frames(20)
	expect(app:has('#panel-bot-info-project-link >> role:menuitem ~"pond"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("New project adds a folder and links it to the bot in one pass", function()
	local app = open()
	app:click("#panel-bot-info-project-new")
	app:frames(20)
	expect(app:state("shell_add_project_open")).to_be(true)
	choose(app, "MacBook Pro")
	choose(app, "Home")
	choose(app, "Add this folder")
	app:frames(30)
	-- Made on this device, then linked: the project the app's list holds, on the
	-- bot's row — and no chat opened beside it.
	expect(app:state("test_bot_pane_calls")).to_contain("create:mac:/Users/ada:false")
	expect(app:state("test_bot_pane_calls")).to_contain("link:Ada:made1")
	expect(app:state("shell_add_project_open")).to_be(false)
	expect(app:wait("#panel-bot-info-project-made1", { timeout_ms = 2000 })).to_be(true)
	expect(app:has('#panel-bot-info-project-made1 >> ~"ada"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a GitHub repository URL adds a project and links it to the bot in one pass", function()
	local app = open()
	app:click("#panel-bot-info-project-new")
	app:frames(20)
	expect(app:state("shell_add_project_open")).to_be(true)
	app:type('role:textbox "Search"', "acme/rocket")
	expect(app:wait(`{LIST} >> role:option ~"acme/rocket"`, { timeout_ms = 2000 })).to_be(true)
	app:click(`{LIST} >> role:option ~"acme/rocket"`)
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("add_url:mac:acme/rocket")
	expect(app:state("test_bot_pane_calls")).to_contain("link:Ada:made1")
	expect(app:state("shell_add_project_open")).to_be(false)
	expect(app:wait("#panel-bot-info-project-made1", { timeout_ms = 2000 })).to_be(true)
	expect(app:has('#panel-bot-info-project-made1 >> ~"rocket"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a project renamed in the app's list reads by its new name in the bot's pane", function()
	local app = open()
	expect(app:has('#panel-bot-info-project-p1 >> ~"pond"')).to_be(true)
	app:command("test.bot_pane_rename_project")
	app:frames(20)
	-- The row is the link; the name and folder are the project's, read as the
	-- list holds them (one fact, not a copy taken when the row was built).
	expect(app:has('#panel-bot-info-project-p1 >> ~"garden"')).to_be(true)
	expect(app:has('#panel-bot-info-project-p1 >> ~"/Users/ada/garden"')).to_be(true)
	expect(app:has('#panel-bot-info-project-p1 >> ~"pond"')).to_be(false)
	expect(app:has("#panel-bot-info-project-p1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the settings read Model above Projects (issue #319)", function()
	local app = open()
	-- The model is the setting a hand reaches for; the projects a bot works in
	-- are situational, so they follow it.
	local model = box(app, "#panel-bot-info-group-model")
	local projects = box(app, "#panel-bot-info-group-projects")
	expect(model.y < projects.y).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- A context menu reopened elsewhere: a second right-click while one is open
-- moves it to the new point (not left at the old one). On
-- ui/shell_fixture.luau's sidebar sessions.

local SIDE = "#shell-sidebar"
local ACTIONS = 'role:menu "Session actions"'
local BUILD = `{SIDE} >> role:button "Fix the build"`
local DOCS = `{SIDE} >> role:button "Write the docs"`
local PROJECT = '#sidebar >> "Borealis"'
local PROJECT_ACTIONS = 'role:menu "Project actions"'


local function settle(app: any)
	app:wait("#never-shown", { timeout_ms = 300 })
	app:frames(5)
end

-- A node's box, from its tree line: x, y, w, h.
local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

-- Whether a menuitem named `name` is drawn now (a closed menu's are listed
-- `hidden`).
local function drawn(app: any, name: string): boolean
	for line in app:tree():gmatch("[^\n]+") do
		if string.find(line, `menuitem "{name}"`, 1, true) and not string.find(line, "hidden", 1, true) then
			return true
		end
	end
	return false
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

test("a second right-click while a menu is open moves the menu to the new point", function()
	local app = open()
	-- First right-click: the menu opens at the click.
	local first = box(app, BUILD)
	app:right_click(BUILD)
	settle(app)
	expect(app:has(ACTIONS)).to_be(true)
	local before = box(app, ACTIONS)
	local at = { x = first.x + first.w / 2., y = first.y + first.h / 2. }
	expect(`first menu {before.x},{before.y} at the click {at.x},{at.y}`).to_be(
		`first menu {at.x + 1.},{at.y} at the click {at.x},{at.y}`
	)

	-- Second right-click elsewhere, while it is still open: at the other
	-- row's middle, through the open menu's overlay.
	local second = box(app, DOCS)
	local to = { x = second.x + second.w / 2., y = second.y + second.h / 2. }
	app:right_click(ACTIONS, { x = to.x - before.x, y = to.y - before.y })
	settle(app)
	expect(app:has(ACTIONS)).to_be(true)
	local after = box(app, ACTIONS)
	expect(`second menu {after.x},{after.y} at the click {to.x},{to.y}`).to_be(
		`second menu {to.x + 1.},{to.y} at the click {to.x},{to.y}`
	)
	expect(app:error()).to_be(nil)
end)

test("a second right-click on another kind of target opens its own menu there", function()
	local app = open()
	app:right_click(BUILD)
	settle(app)
	expect(drawn(app, "Pin")).to_be(true)
	local menu = box(app, ACTIONS)
	local project = box(app, PROJECT)
	local to = { x = project.x + project.w / 2., y = project.y + project.h / 2. }
	-- (At the project header's middle, through the open menu's overlay.)
	app:right_click(ACTIONS, { x = to.x - menu.x, y = to.y - menu.y })
	settle(app)
	expect(drawn(app, "Edit project…")).to_be(true)
	expect(drawn(app, "Pin")).to_be(false)
	local after = box(app, PROJECT_ACTIONS)
	expect(`project menu {after.x},{after.y} at the click {to.x},{to.y}`).to_be(
		`project menu {to.x + 1.},{to.y} at the click {to.x},{to.y}`
	)
	expect(app:error()).to_be(nil)
end)

test("a second right-click above or below the menu moves it, and a third click moves it again", function()
	local app = open()
	-- A project's menu below, then a session row above it.
	app:right_click(PROJECT)
	settle(app)
	local project_menu = box(app, PROJECT_ACTIONS)
	local build = box(app, BUILD)
	local build_at = { x = build.x + build.w / 2., y = build.y + build.h / 2. }
	app:right_click(PROJECT_ACTIONS, { x = build_at.x - project_menu.x, y = build_at.y - project_menu.y })
	settle(app)
	expect(drawn(app, "Pin")).to_be(true)
	local session = box(app, ACTIONS)
	expect(`session menu {session.x},{session.y} at the click {build_at.x},{build_at.y}`).to_be(
		`session menu {build_at.x + 1.},{build_at.y} at the click {build_at.x},{build_at.y}`
	)
	-- The same row, another point above the menu's first position.
	app:right_click(ACTIONS, { x = build_at.x - session.x, y = 191 - session.y })
	settle(app)
	local same = box(app, ACTIONS)
	expect(`same target menu {same.x},{same.y} at 191`).to_be(
		`same target menu {build_at.x + 1.},191 at 191`
	)
	-- A third click elsewhere.
	local docs = box(app, DOCS)
	local docs_at = { x = docs.x + docs.w / 2., y = docs.y + docs.h / 2. }
	app:right_click(ACTIONS, { x = docs_at.x - same.x, y = docs_at.y - same.y })
	settle(app)
	local third = box(app, ACTIONS)
	expect(`third menu {third.x},{third.y} at the click {docs_at.x},{docs_at.y}`).to_be(
		`third menu {docs_at.x + 1.},{docs_at.y} at the click {docs_at.x},{docs_at.y}`
	)
	expect(app:error()).to_be(nil)
end)

test("a second right-click on another link opens that link's menu there", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 700)
	app:frames(30)
	app:command("go_s2")
	app:command("set_links")
	app:command("link_turn")
	app:frames(30)
	local first = 'role:link "the parser"'
	local second = 'role:link "the docs"'
	app:right_click(first)
	settle(app)
	expect(drawn(app, "Copy path")).to_be(true)
	local before = box(app, "role:menu")
	local target = box(app, second)
	local at = { x = target.x + target.w / 2., y = target.y + target.h / 2. }
	app:right_click(second)
	settle(app)
	expect(drawn(app, "Copy link")).to_be(true)
	expect(drawn(app, "Copy path")).to_be(false)
	local after = box(app, "role:menu")
	expect(`link menu {after.x},{after.y} from {before.x},{before.y} at {at.x},{at.y}`).to_be(
		`link menu {at.x + 1.},{at.y} from {before.x},{before.y} at {at.x},{at.y}`
	)
	expect(app:error()).to_be(nil)
end)

test("a second right-click in an editor moves the editor menu to the new point", function()
	local app = mount("editor_menu_fixture.luau")
	app:resize(600, 500)
	app:frames(5)
	local plain = box(app, "#plain")
	app:right_click("#plain")
	settle(app)
	local before = box(app, "role:menu")
	app:right_click("#plain", { x = 20, y = 20 })
	settle(app)
	local after = box(app, "role:menu")
	expect(`editor menu {after.x},{after.y} from {before.x},{before.y} at {plain.x + 20},{plain.y + 20}`).to_be(
		`editor menu {plain.x + 21},{plain.y + 20} from {before.x},{before.y} at {plain.x + 20},{plain.y + 20}`
	)
	expect(app:error()).to_be(nil)
end)

test("a box menu's second right-click on a ds/menu_at target opens that target's menu", function()
	local app = mount("context_menu_reopen_fixture.luau")
	app:resize(800, 600)
	app:frames(30)
	app:right_click("#probe-left-row")
	settle(app)
	expect(drawn(app, "Left item")).to_be(true)
	local before = box(app, 'role:menu "Left actions"')
	local target = box(app, "#probe-menuat")
	local at = { x = target.x + target.w / 2., y = target.y + target.h / 2. }
	app:right_click("#probe-menuat")
	settle(app)
	expect(drawn(app, "MenuAt item")).to_be(true)
	expect(drawn(app, "Left item")).to_be(false)
	local after = box(app, "role:menu")
	expect(`menuat menu {after.x},{after.y} from {before.x},{before.y} at {at.x},{at.y}`).to_be(
		`menuat menu {at.x + 1.},{at.y} from {before.x},{before.y} at {at.x},{at.y}`
	)
	expect(app:error()).to_be(nil)
end)

test("an outside primary click on a link dismisses a menu without opening the link", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 700)
	app:frames(30)
	app:command("go_s2")
	app:command("set_links")
	app:command("link_turn")
	app:frames(30)
	local link = 'role:link "the docs"'
	app:right_click(link)
	settle(app)
	expect(drawn(app, "Copy link")).to_be(true)
	local was = tostring(app:state("calls"))
	app:click(link)
	settle(app)
	expect(tostring(app:state("calls"))).to_be(was)
	expect(drawn(app, "Copy link")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a second right-click while a submenu is open moves the root menu and closes the submenu", function()
	local app = open()
	app:right_click(BUILD)
	settle(app)
	app:hover('role:menuitem "Copy"')
	settle(app)
	expect(drawn(app, "Path")).to_be(true)
	local docs = box(app, DOCS)
	local at = { x = docs.x + docs.w / 2., y = docs.y + docs.h / 2. }
	app:right_click(DOCS)
	settle(app)
	expect(drawn(app, "Pin")).to_be(true)
	expect(drawn(app, "Path")).to_be(false)
	local after = box(app, ACTIONS)
	expect(`session menu {after.x},{after.y} at the click {at.x},{at.y}`).to_be(
		`session menu {at.x + 1.},{at.y} at the click {at.x},{at.y}`
	)
	expect(app:error()).to_be(nil)
end)

test("a submenu's item is still chosen from its non-modal layer", function()
	local app = open()
	app:right_click(BUILD)
	settle(app)
	app:hover('role:menuitem "Copy"')
	settle(app)
	app:click('role:menuitem "Crosspond conversation link"')
	settle(app)
	expect(app:clipboard()).to_contain("zeron://open/chat/a1")
	expect(app:error()).to_be(nil)
end)

test("ArrowRight opens a submenu with the root menu still open", function()
	local app = open()
	app:right_click(BUILD)
	settle(app)
	app:key("ArrowDown")
	app:key("ArrowDown")
	app:key("ArrowDown")
	settle(app)
	app:key("ArrowRight")
	settle(app)
	expect(drawn(app, "Pin")).to_be(true)
	expect(drawn(app, "Crosspond conversation link")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("hovering a submenu row keeps the menu open", function()
	local app = open()
	app:right_click(BUILD)
	settle(app)
	app:hover('role:menuitem "Copy"')
	settle(app)
	expect(drawn(app, "Crosspond conversation link")).to_be(true)
	app:hover('role:menuitem "Crosspond conversation link"')
	settle(app)
	expect(drawn(app, "Pin")).to_be(true)
	expect(drawn(app, "Crosspond conversation link")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("hovering a menu row keeps the menu open", function()
	local app = open()
	app:right_click(BUILD)
	settle(app)
	app:hover('role:menuitem "Pin"')
	settle(app)
	expect(drawn(app, "Pin")).to_be(true)
	expect(drawn(app, "Rename")).to_be(true)
	expect(app:error()).to_be(nil)
end)

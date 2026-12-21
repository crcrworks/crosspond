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

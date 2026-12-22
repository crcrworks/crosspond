-- The top bar's development chip (screens/shell/updates): a locally built app
-- says so left of the update button, with or without something to update; the
-- packaged Crosspond.app has no chip.

local function row(): any
	return {
		id = "here:claude-code",
		device = "here",
		device_name = "here",
		here = true,
		connected = true,
		kind = "agent",
		harness = "claude-code",
		name = "Claude Code",
		mark = "claude",
		phase = "available",
		installed = "1.0",
		latest = "1.1",
		action = "update",
		active = false,
	}
end

-- A node's box, from the tree's first line: `@n … x,y WxH`.
local function box(app: any, target: string): { x: number, w: number }
	local x, w = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),[%-%d.]+ ([%d.]+)x[%d.]+")
	return { x = tonumber(x) :: number, w = tonumber(w) :: number }
end

test("development build: the top bar shows a dev chip left of the update button", function()
	local app = mount("updates_fixture.luau")
	app:resize(900, 700)
	app:set_state("about", { app_version = "0.3.25", available = false, development = true })
	app:set_state("updates", { rows = { row() } })
	app:frames(10)
	expect(app:has("#dev-chip")).to_be(true)
	expect(app:has("#updates-button")).to_be(true)
	local chip, button = box(app, "#dev-chip"), box(app, "#updates-button")
	expect(chip.x + chip.w <= button.x).to_be(true)
	-- (The chip stays when there is nothing to update.)
	app:set_state("updates", { rows = {} })
	app:frames(10)
	expect(app:has("#updates-button")).to_be(false)
	expect(app:has("#dev-chip")).to_be(true)
end)

test("development build: the released app shows no dev chip", function()
	local app = mount("updates_fixture.luau")
	app:resize(900, 700)
	app:set_state("about", { app_version = "0.3.25", available = false, development = false })
	app:set_state("updates", { rows = { row() } })
	app:frames(10)
	expect(app:has("#updates-button")).to_be(true)
	expect(app:has("#dev-chip")).to_be(false)
end)

test("development build: the shell's top bar carries the chip left of the update button", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 800)
	app:set_state("about", { app_version = "0.3.25", available = false, development = true })
	app:set_state("updates", { rows = { row() } })
	app:frames(20)
	expect(app:has("#dev-chip")).to_be(true)
	expect(app:has("#updates-button")).to_be(true)
	local chip, button = box(app, "#dev-chip"), box(app, "#updates-button")
	expect(chip.x + chip.w <= button.x).to_be(true)
end)

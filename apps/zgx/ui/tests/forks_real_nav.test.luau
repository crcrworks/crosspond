-- Interactive navigation and sending on the real chat 06abc626 fork family:
-- root, populated left fork f16aa69e and empty right fork e6caf5a9. Uses the
-- exact shapes from the database, not the smaller capture fixture.

local FIXTURE = "forks_real_chat_fixture.luau"
local ROOT = "06abc626-3e9f-4796-9120-fbd1db47c2bc"
local EMPTY = "e6caf5a9-a33a-49d5-968d-253adc307c7c"
local FULL = "f16aa69e-22d3-44ec-9bec-61f223e2cffa"

local function box(app: any, target: string): { number }?
	if not app:has(target) then
		return nil
	end
	for line in app:tree(target):gmatch("[^\n]+") do
		local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
		if x then
			return { tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number }
		end
	end
	return nil
end

local function open(w: number, h: number): any
	local app = mount(FIXTURE)
	app:resize(w, h)
	app:frames(20)
	app:command("forks_real.setup")
	app:frames(10)
	app:command("forks_real.open_root")
	app:frames(40)
	return app
end

test("real fork lanes match the composer width, step by the full lane pitch and center the active lane", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open(size[1], size[2])
		local composer = box(app, "#chat-composer")
		expect(composer).never.to_be_nil()
		assert(composer)
		local expected = {
			{ open = `#fork-chip-{ROOT}`, lane = ROOT, offset = 668 },
			{ open = `#fork-chip-{EMPTY}`, lane = EMPTY, offset = 1336 },
			{ open = `#fork-chip-{FULL}`, lane = FULL, offset = 0 },
		}
		for _, step in expected do
			app:click(step.open)
			app:frames(30)
			expect(app:state("chat_forks_scroll_offset")).to_be(step.offset)
			local lane = box(app, `#fork-lane-{step.lane}`)
			expect(lane).never.to_be_nil()
			assert(lane)
			expect(lane[3]).to_be(composer[3])
			expect(lane[1]).to_be(composer[1])
			expect(lane[1] + lane[3] / 2).to_be(composer[1] + composer[3] / 2)
		end
		expect(app:error()).to_be(nil)
	end
end)

test("real fork chips switch across root, empty and populated forks and stay", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open(size[1], size[2])
		expect(app:state("shell_route_path")).to_be(`/session/{ROOT}`)
		app:click(`#fork-chip-{EMPTY}`)
		app:frames(20)
		expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
		app:click(`#fork-chip-{FULL}`)
		app:frames(20)
		expect(app:state("shell_route_path")).to_be(`/session/{FULL}`)
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be(`/session/{FULL}`)
		app:click(`#fork-chip-{ROOT}`)
		app:frames(20)
		expect(app:state("shell_route_path")).to_be(`/session/{ROOT}`)
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be(`/session/{ROOT}`)
		expect(app:error()).to_be(nil)
	end
end)

test("real fork lane clicks and sideways scrolling navigate without snapping back", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open(size[1], size[2])
		app:click(`#fork-lane-{EMPTY}`)
		app:frames(20)
		expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
		app:click(`#fork-chip-{ROOT}`)
		app:frames(30)
		expect(app:state("shell_route_path")).to_be(`/session/{ROOT}`)
		app:wheel("#fork-lanes", { dx = 600, dy = 0 })
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
		app:click(`#fork-chip-{ROOT}`)
		app:frames(30)
		app:wheel("#fork-lanes", { dx = -600, dy = 0 })
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be(`/session/{FULL}`)
		app:wait("#no-such", { timeout_ms = 200 })
		expect(app:state("shell_route_path")).to_be(`/session/{FULL}`)
		expect(app:error()).to_be(nil)
	end
end)

test("real forks send in their own lane and stay across both populated and empty forks", function()
	local app = open(1800, 1000)
	app:click(`#fork-chip-{FULL}`)
	app:frames(20)
	expect(app:state("shell_route_path")).to_be(`/session/{FULL}`)
	app:type("#chat-composer >> role:textbox", "hello real left")
	app:key("Enter")
	app:frames(40)
	local sent = app:state("fixture_sent") or {}
	local last = sent[#sent]
	expect(last and last.session).to_be(FULL)
	expect(last and last.text).to_be("hello real left")
	expect(app:has(`#fork-lane-{FULL} >> ~"hello real left"`)).to_be(true)
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be(`/session/{FULL}`)

	app:click(`#fork-chip-{EMPTY}`)
	app:frames(20)
	expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
	app:type("#chat-composer >> role:textbox", "hello real right")
	app:key("Enter")
	app:frames(40)
	sent = app:state("fixture_sent") or {}
	last = sent[#sent]
	expect(last and last.session).to_be(EMPTY)
	expect(last and last.text).to_be("hello real right")
	expect(app:has(`#fork-lane-{EMPTY} >> ~"hello real right"`)).to_be(true)
	expect(app:has(`#fork-lane-{FULL} >> ~"hello real right"`)).to_be(false)
	expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be(`/session/{EMPTY}`)
	expect(app:error()).to_be(nil)
end)

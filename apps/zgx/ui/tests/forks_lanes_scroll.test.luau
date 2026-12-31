-- Vertical wheel/trackpad motion over the fork lanes must stay a transcript
-- scroll, not pan the lane row sideways; a horizontal scroll that stays
-- nearest the active lane must settle back on its centered offset instead of
-- stopping off-center.

local FIXTURE = "forks_lanes_nav_fixture.luau"

local function open(command: string, w: number, h: number): any
	local app = mount(FIXTURE)
	app:resize(w, h)
	app:frames(20)
	app:command(command)
	app:frames(10)
	app:command("forks_lanes_nav.open_root")
	app:frames(40)
	app:wait("#no-such", { timeout_ms = 250 })
	app:frames(10)
	return app
end

test("vertical wheel over fork lanes scrolls the transcript instead of panning the lanes", function()
	local app = open("forks_lanes_nav.setup_tall", 1240, 800)
	local before = app:state("chat.transcript.offset")
	local lane = app:state("chat_forks_scroll_offset")
	app:hover("#fork-lanes")
	app:wheel("#fork-lanes", { dy = -80, mouse = true })
	app:frames(10)
	expect(app:state("chat.transcript.offset") < before).to_be(true)
	expect(app:state("chat_forks_scroll_offset")).to_be(lane)
	-- A trackpad vertical delta over the lanes also moves the transcript and
	-- leaves the lanes where they are.
	local up = app:state("chat.transcript.offset")
	app:wheel("#fork-lanes", { dy = 80, dx = 0 })
	app:frames(10)
	expect(app:state("chat.transcript.offset") > up).to_be(true)
	expect(app:state("chat_forks_scroll_offset")).to_be(lane)
	-- At the transcript's end, scrolling further down must not become a
	-- sideways lane pan.
	app:scroll("#transcript", 1e6)
	app:frames(10)
	app:wait("#no-such", { timeout_ms = 250 })
	lane = app:state("chat_forks_scroll_offset")
	app:hover("#fork-lanes")
	app:wheel("#fork-lanes", { dy = 80, mouse = true })
	app:frames(10)
	expect(app:state("chat_forks_scroll_offset")).to_be(lane)
	app:wheel("#fork-lanes", { dy = 80 })
	app:frames(10)
	expect(app:state("chat_forks_scroll_offset")).to_be(lane)
	expect(app:error()).to_be(nil)
end)

test("a horizontal scroll that lands nearest the active lane snaps back to its center", function()
	local app = open("forks_lanes_nav.setup", 1240, 800)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	local centered = app:state("chat_forks_scroll_offset")
	app:wheel("#fork-lanes", { dx = 100, dy = 0 })
	app:frames(5)
	-- Still nearest the active root lane (its center is `centered`).
	app:wait("#no-such", { timeout_ms = 350 })
	app:frames(10)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	expect(app:state("chat_forks_scroll_offset")).to_be(centered)
	expect(app:error()).to_be(nil)
end)

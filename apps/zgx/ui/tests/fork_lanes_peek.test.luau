-- Fork lanes for a real-engine-shaped fork: the copied prefix, then the fork
-- seam, with no new reply on the fork yet. Regression checks for the lane
-- visibility, clipping/width and fork-point framing on typical and wide windows.

local FIXTURE = "forks_lanes_capture_fixture.luau"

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

local function open(which: string, w: number, h: number): any
	local app = mount(FIXTURE)
	app:resize(w, h)
	app:frames(20)
	app:command("forks_lanes.setup")
	app:frames(10)
	app:command("forks_lanes.open_root")
	app:frames(40)
	if which == "fork" then
		app:command("forks_lanes.open_fork")
		app:frames(40)
	end
	return app
end

test("a seam-only fork lane beside the active root shows readable content at typical and wide widths", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open("root", size[1], size[2])
		local view = box(app, "#fork-lanes")
		local fork = box(app, "#fork-lane-fa")
		expect(view).never.to_be_nil()
		expect(fork).never.to_be_nil()
		assert(view and fork)
		local right = view[1] + view[3]
		expect(right - fork[1] >= 170).to_be(true)
		-- The fork's copied conversation (not only an off-centre seam) is
		-- rendered and visible in the peeking lane slice.
		expect(app:has('#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(true)
		local msg = box(app, '#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')
		expect(msg).never.to_be_nil()
		assert(msg)
		expect(msg[1] >= view[1]).to_be(true)
		expect(msg[1] < right).to_be(true)
		expect(app:error()).to_be(nil)
	end
end)

test("an open fork's source lane fits its peek instead of cutting messages mid-word", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open("fork", size[1], size[2])
		local view = box(app, "#fork-lanes")
		local source = box(app, "#fork-lane-a2")
		local active = box(app, "#fork-lane-fa")
		local card = box(app, "#fork-lane-a2 >> #m1")
		expect(view).never.to_be_nil()
		expect(source).never.to_be_nil()
		expect(active).never.to_be_nil()
		expect(card).never.to_be_nil()
		assert(view and source and active and card)
		-- The source lane peeks at the left beside the active fork.
		expect(source[1] < active[1]).to_be(true)
		expect(active[1] >= source[1] + source[3] - 1).to_be(true)
		-- Its message card lies inside the visible peek slice, not clipped
		-- hundreds of points past the lane's right edge.
		expect(card[1] >= view[1] - 1).to_be(true)
		expect(card[1] + card[3] <= source[1] + source[3] + 1).to_be(true)
		expect(app:error()).to_be(nil)
	end
end)

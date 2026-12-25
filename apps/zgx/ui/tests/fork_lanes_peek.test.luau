-- Fork lanes for a real-engine-shaped fork: the copied prefix, then the fork
-- seam, with no new reply on the fork yet. Regression checks for the lane
-- visibility, full-width peeking/overflow and fork-point framing on typical
-- and wide windows.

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

test("a seam-only fork lane beside the active root renders at full chat width and overflows the viewport", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open("root", size[1], size[2])
		local view = box(app, "#fork-lanes")
		local root = box(app, "#fork-lane-a2")
		local fork = box(app, "#fork-lane-fa")
		local active_t = box(app, "#fork-lane-a2 >> #transcript")
		local peek_t = box(app, "#fork-transcript-fa")
		local active_msg = box(app, '#fork-lane-a2 >> ~"Sure — fork any message you like. Ask me if you need anything else."')
		local peek_msg = box(app, '#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')
		expect(view).never.to_be_nil()
		expect(root).never.to_be_nil()
		expect(fork).never.to_be_nil()
		expect(active_t).never.to_be_nil()
		expect(peek_t).never.to_be_nil()
		expect(active_msg).never.to_be_nil()
		expect(peek_msg).never.to_be_nil()
		assert(view and root and fork and active_t and peek_t and active_msg and peek_msg)
		local right = view[1] + view[3]
		-- The peeking lane keeps the active lane's full width and its
		-- transcript's readable width, not the 200px peek slice.
		expect(fork[3]).to_be(root[3])
		expect(peek_t[3]).to_be(active_t[3])
		expect(peek_msg[3]).to_be(active_msg[3])
		expect(peek_msg[4]).to_be(active_msg[4])
		-- It sits tightly beside the active lane and continues well past the
		-- viewport's right edge.
		expect(fork[1] >= root[1] + root[3] - 1).to_be(true)
		expect(fork[1] - (root[1] + root[3]) <= 8).to_be(true)
		expect(peek_t[1] + peek_t[3] > right + 200).to_be(true)
		-- Its copied conversation is readable in the visible slice.
		expect(app:has('#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(true)
		expect(peek_msg[1] < right).to_be(true)
		expect(right - peek_msg[1] >= 150).to_be(true)
		expect(app:error()).to_be(nil)
	end
end)

test("an open fork's source lane peeks left at full width and continues offscreen", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open("fork", size[1], size[2])
		local view = box(app, "#fork-lanes")
		local source = box(app, "#fork-lane-a2")
		local active = box(app, "#fork-lane-fa")
		local source_t = box(app, "#fork-transcript-a2")
		local active_t = box(app, "#fork-lane-fa >> #transcript")
		local source_card = box(app, "#fork-lane-a2 >> #m1")
		local active_card = box(app, "#fork-lane-fa >> #m1")
		local source_msg = box(app, '#fork-lane-a2 >> ~"Sure — fork any message you like. Ask me if you need anything else."')
		local active_msg = box(app, '#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')
		expect(view).never.to_be_nil()
		expect(source).never.to_be_nil()
		expect(active).never.to_be_nil()
		expect(source_t).never.to_be_nil()
		expect(active_t).never.to_be_nil()
		expect(source_card).never.to_be_nil()
		expect(active_card).never.to_be_nil()
		expect(source_msg).never.to_be_nil()
		expect(active_msg).never.to_be_nil()
		assert(view and source and active and source_t and active_t and source_card and active_card and source_msg and active_msg)
		local left = view[1]
		-- The source lane peeks tightly at the left beside the active fork.
		expect(source[1] < active[1]).to_be(true)
		expect(active[1] >= source[1] + source[3] - 1).to_be(true)
		expect(active[1] - (source[1] + source[3]) <= 8).to_be(true)
		-- It renders at the active lane's full width and readable message
		-- width instead of squeezing into the 200px slice.
		expect(source[3]).to_be(active[3])
		expect(source_t[3]).to_be(active_t[3])
		expect(source_msg[3]).to_be(active_msg[3])
		expect(source_msg[4]).to_be(active_msg[4])
		expect(source_card[3]).to_be(active_card[3])
		-- Its transcript/card continue offscreen to the left while crossing
		-- into the visible slice (clipped by the viewport, not reflowed).
		expect(source_t[1] < left - 200).to_be(true)
		expect(source_card[1] < left).to_be(true)
		expect(source_card[1] + source_card[3] > left).to_be(true)
		expect(source_card[1] + source_card[3] <= source[1] + source[3] + 1).to_be(true)
		expect(source_msg[1] < left).to_be(true)
		expect(source_msg[1] + source_msg[3] > left).to_be(true)
		expect(app:has("#fork-lane-a2 >> #m1")).to_be(true)
		expect(app:error()).to_be(nil)
	end
end)

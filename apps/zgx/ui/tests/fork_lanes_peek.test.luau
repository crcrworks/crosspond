-- Fork lanes for a real-engine-shaped fork: copied prefix, then the fork
-- seam, then optionally new fork messages. Regression checks for the fixed
-- compact lane gap, hiding the copied prefix in the fork lane, and the
-- branch connector pointing at the first new message or the input area, on
-- typical and wide windows.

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

local function open(setup: string, which: string, w: number, h: number): any
	local app = mount(FIXTURE)
	app:resize(w, h)
	app:frames(20)
	app:command(setup)
	app:frames(10)
	app:command("forks_lanes.open_root")
	app:frames(40)
	if which == "fork" then
		app:command("forks_lanes.open_fork")
		app:frames(40)
	end
	return app
end

test("an empty fork lane sits a fixed compact gap away, hides the copied prefix and points its arrow at the input", function()
	local width_seen: number? = nil
	local gap_seen: number? = nil
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open("forks_lanes.setup", "root", size[1], size[2])
		local view = box(app, "#fork-lanes")
		local root = box(app, "#fork-lane-a2")
		local fork = box(app, "#fork-lane-fa")
		local active_msg = box(app, '#fork-lane-a2 >> ~"Sure — fork any message you like. Ask me if you need anything else."')
		expect(view).never.to_be_nil()
		expect(root).never.to_be_nil()
		expect(fork).never.to_be_nil()
		expect(active_msg).never.to_be_nil()
		assert(view and root and fork and active_msg)
		local gap = fork[1] - (root[1] + root[3])
		-- Both lane columns have the same fixed width at every viewport, and
		-- sit the same compact fixed distance apart.
		expect(root[3]).to_be(fork[3])
		expect(gap >= 0 and gap <= 8).to_be(true)
		if width_seen then
			expect(root[3]).to_be(width_seen)
			expect(gap).to_be(gap_seen)
		else
			width_seen = root[3]
			gap_seen = gap
		end
		-- The copied message is on the source lane only, never duplicated in
		-- the fork lane.
		expect(app:has('#fork-lane-a2 >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(true)
		expect(app:has('#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(false)
		expect(app:has("#fork-lane-fa >> #m2")).to_be(false)
		-- The connector arrow points to the composer/input top-center at the
		-- target lane's horizontal center; at a narrow width the peeking
		-- fork's center is offscreen, so it is not drawn into view.
		local center = fork[1] + fork[3] / 2
		local centered = center >= view[1] + 4 and center <= view[1] + view[3] - 4
		expect(app:has("#fork-connector-fa")).to_be(centered)
		if centered then
			expect(app:has(".fork-connector-to-input")).to_be(true)
			expect(app:has(".fork-connector-to-message")).to_be(false)
		end
		expect(app:error()).to_be(nil)
	end
end)

test("a populated fork lane shows only new messages and its arrow points at the first new message", function()
	local width_seen: number? = nil
	local gap_seen: number? = nil
	local content_gap_seen: number? = nil
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open("forks_lanes.setup_populated", "root", size[1], size[2])
		local view = box(app, "#fork-lanes")
		local root = box(app, "#fork-lane-a2")
		local fork = box(app, "#fork-lane-fa")
		local source_card = box(app, "#fork-lane-a2 >> #m1")
		local new_card = box(app, "#fork-lane-fa >> #fa-new-user")
		expect(view).never.to_be_nil()
		expect(root).never.to_be_nil()
		expect(fork).never.to_be_nil()
		expect(source_card).never.to_be_nil()
		expect(new_card).never.to_be_nil()
		assert(view and root and fork and source_card and new_card)
		local gap = fork[1] - (root[1] + root[3])
		expect(root[3]).to_be(fork[3])
		expect(gap >= 0 and gap <= 8).to_be(true)
		if width_seen then
			expect(root[3]).to_be(width_seen)
			expect(gap).to_be(gap_seen)
		else
			width_seen = root[3]
			gap_seen = gap
		end
		-- The visual columns sit close together, not stretched apart by a
		-- wide window: the message-column gap is constant and compact.
		local content_gap = new_card[1] - (source_card[1] + source_card[3])
		expect(content_gap > 0 and content_gap <= 48).to_be(true)
		if content_gap_seen then
			expect(content_gap).to_be(content_gap_seen)
		else
			content_gap_seen = content_gap
		end
		-- Copied prefix messages stay on the source lane; the fork lane shows
		-- only what was added after its seam.
		expect(app:has("#fork-lane-a2 >> #m1")).to_be(true)
		expect(app:has('#fork-lane-a2 >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(true)
		expect(app:has("#fork-lane-fa >> #m1")).to_be(false)
		expect(app:has('#fork-lane-fa >> ~"Let\'s test chat forks"')).to_be(false)
		expect(app:has('#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(false)
		expect(app:has("#fork-lane-fa >> .message-fork-seam")).to_be(false)
		expect(app:has('#fork-lane-fa >> ~"Follow up on the fork"')).to_be(true)
		expect(app:has('#fork-lane-fa >> ~"This new reply lives only in the fork branch."')).to_be(true)
		-- The connector arrow points at the first new message's top-center
		-- at the target lane's horizontal center, while that center is on
		-- screen.
		local center = fork[1] + fork[3] / 2
		local centered = center >= view[1] + 4 and center <= view[1] + view[3] - 4
		expect(app:has("#fork-connector-fa")).to_be(centered)
		if centered then
			expect(app:has(".fork-connector-to-message")).to_be(true)
			expect(app:has(".fork-connector-to-input")).to_be(false)
		end
		expect(app:error()).to_be(nil)
	end
end)

test("opening a populated fork keeps the source peek and hides the copied prefix in the active fork lane", function()
	local app = open("forks_lanes.setup_populated", "fork", 1240, 800)
	local source = box(app, "#fork-lane-a2")
	local active = box(app, "#fork-lane-fa")
	expect(source).never.to_be_nil()
	expect(active).never.to_be_nil()
	assert(source and active)
	expect(source[1] < active[1]).to_be(true)
	-- The left source lane still shows the whole source conversation.
	expect(app:has("#fork-lane-a2 >> #m1")).to_be(true)
	expect(app:has('#fork-lane-a2 >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(true)
	-- The active fork lane renders only its own new messages.
	expect(app:has("#fork-lane-fa >> #m1")).to_be(false)
	expect(app:has('#fork-lane-fa >> ~"Let\'s test chat forks"')).to_be(false)
	expect(app:has('#fork-lane-fa >> ~"Sure — fork any message you like. Ask me if you need anything else."')).to_be(false)
	expect(app:has("#fork-lane-fa >> .message-fork-seam")).to_be(false)
	expect(app:has('#fork-lane-fa >> ~"Follow up on the fork"')).to_be(true)
	expect(app:has(".fork-connector-to-message")).to_be(true)
	expect(app:error()).to_be(nil)
end)

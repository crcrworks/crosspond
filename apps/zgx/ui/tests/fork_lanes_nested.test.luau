-- Chained and multi-fork lane layouts (issue #1171). A fork of a fork is a
-- sibling row in the host's flat child list, so its own (last) seam names its
-- source chat; its lane belongs immediately right of that source lane, and
-- its connector starts from the source lane's fork-point message. A 3rd or
-- further fork of the root when both sides are occupied extends outward on
-- its side without overlapping lanes.

local FIXTURE = "forks_lanes_nested_fixture.luau"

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

local function open(setup: string, command: string, w: number?, h: number?): any
	local app = mount(FIXTURE)
	app:resize(w or 1800, h or 1000)
	app:frames(20)
	app:command(setup)
	app:frames(10)
	app:command(command)
	app:frames(40)
	return app
end

local function lane_box(app: any, id: string): { number }
	local b = box(app, `#fork-lane-{id}`)
	expect(b).never.to_be_nil()
	return b :: any
end

local function expect_row(app: any, ids: { string })
	local boxes: { { any } } = {}
	for _, id in ids do
		table.insert(boxes, { id, lane_box(app, id) })
	end
	for i = 1, #boxes - 1 do
		local a, b = boxes[i][2], boxes[i + 1][2]
		expect(a[1] < b[1]).to_be(true)
		expect(math.abs((b[1] - (a[1] + a[3])) - 8) <= 1).to_be(true)
	end
end

local function card_center(row: any): number
	local y = row.card_y or (row.y + 16)
	local h = row.card_h or (row.h - 16)
	return y + h / 2
end

test("a fork of the right fork lands immediately right of it and draws from its source message", function()
	local app = open("forks_lanes_nested.setup_chain", "forks_lanes_nested.open_root")
	local rows = app:state("chat_forks.row_positions") or {}
	local fa, fc = lane_box(app, "fa"), lane_box(app, "fc")
	expect_row(app, { "a2", "fa", "fc" })
	-- The nested fork shows only its own new messages, not the copied prefix
	-- and not the source fork's new messages.
	expect(app:has('#fork-lane-fc >> ~"Nested fork question"')).to_be(true)
	expect(app:has('#fork-lane-fc >> ~"Follow up on the right fork"')).to_be(false)
	expect(app:has('#fork-lane-fc >> ~"This reply lives only in the right fork."')).to_be(false)
	-- The nested lane opens at the source fork's own fork-point message, not
	-- at the root's fork point or the top edge.
	local source = rows.fa and rows.fa["fa-new-reply"]
	expect(source).never.to_be_nil()
	assert(source)
	expect(math.abs(fc[2] - (fa[2] + card_center(source))) <= 1).to_be(true)
	-- While the root is active both right-hand forks are offscreen; opening
	-- the nested lane draws its connector from `fa`'s fork-point message.
	expect(app:error()).to_be(nil)
end)

test("opening the nested fork keeps it right of its source and aligned with the source message", function()
	local app = open("forks_lanes_nested.setup_chain", "forks_lanes_nested.open_nested")
	expect(app:state("shell_route_path")).to_be("/session/fc")
	local rows = app:state("chat_forks.row_positions") or {}
	local fa, fc = lane_box(app, "fa"), lane_box(app, "fc")
	expect_row(app, { "a2", "fa", "fc" })
	expect(app:has('#fork-lane-fc >> ~"Nested fork question"')).to_be(true)
	expect(app:has('#fork-lane-fc >> ~"Follow up on the right fork"')).to_be(false)
	local source = rows.fa and rows.fa["fa-new-reply"]
	expect(source).never.to_be_nil()
	assert(source)
	expect(math.abs(fc[2] - (fa[2] + card_center(source))) <= 1).to_be(true)
	expect(app:has("#fork-connector-fc")).to_be(true)
	app:wait("#no-such", { timeout_ms = 250 })
	expect(app:state("shell_route_path")).to_be("/session/fc")
	expect(app:error()).to_be(nil)
end)

test("a nested fork with both sides occupied still lands right of its source, not at the top", function()
	local app = open("forks_lanes_nested.setup_chain_sides", "forks_lanes_nested.open_nested")
	expect(app:state("shell_route_path")).to_be("/session/fc")
	local rows = app:state("chat_forks.row_positions") or {}
	local fa, fc = lane_box(app, "fa"), lane_box(app, "fc")
	expect_row(app, { "fb", "a2", "fa", "fc" })
	expect(app:has('#fork-lane-fc >> ~"Nested fork question"')).to_be(true)
	expect(app:has('#fork-lane-fc >> ~"Follow up on the right fork"')).to_be(false)
	local source = rows.fa and rows.fa["fa-new-reply"]
	expect(source).never.to_be_nil()
	assert(source)
	expect(math.abs(fc[2] - (fa[2] + card_center(source))) <= 1).to_be(true)
	expect(app:has("#fork-connector-fc")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a 3rd and 4th fork extend outward on their side without overlapping lanes", function()
	local app = open("forks_lanes_nested.setup_many3", "forks_lanes_nested.open_root")
	expect_row(app, { "fb", "a2", "fa", "fc" })

	app = open("forks_lanes_nested.setup_many4", "forks_lanes_nested.open_root")
	expect_row(app, { "fd", "fb", "a2", "fa", "fc" })
	expect(app:error()).to_be(nil)
end)

test("chips, peeking lanes and sideways scrolling navigate chained and 3+ forks without reordering", function()
	local app = open("forks_lanes_nested.setup_chain", "forks_lanes_nested.open_root")
	expect(app:state("shell_route_path")).to_be("/session/a2")
	expect_row(app, { "a2", "fa", "fc" })
	app:click("#fork-chip-fc")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fc")
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be("/session/fc")
	expect_row(app, { "a2", "fa", "fc" })
	app:click("#fork-chip-a2")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	app:click("#fork-lane-fa")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fa")
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	expect_row(app, { "a2", "fa", "fc" })

	app = open("forks_lanes_nested.setup_many3", "forks_lanes_nested.open_root")
	expect_row(app, { "fb", "a2", "fa", "fc" })
	app:click("#fork-chip-fc")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fc")
	app:wait("#no-such", { timeout_ms = 300 })
	expect_row(app, { "fb", "a2", "fa", "fc" })
	-- The 3rd fork's source (the root, two lanes away) is offscreen, but its
	-- visible connector still rises over the intervening lane into the active
	-- lane instead of being dropped.
	expect(app:has("#fork-connector-fc")).to_be(true)
	app:click("#fork-chip-a2")
	app:frames(30)
	app:wheel("#fork-lanes", { dx = 600, dy = 0 })
	app:wait("#no-such", { timeout_ms = 350 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	expect_row(app, { "fb", "a2", "fa", "fc" })

	app = open("forks_lanes_nested.setup_many4", "forks_lanes_nested.open_root")
	expect_row(app, { "fd", "fb", "a2", "fa", "fc" })
	app:click("#fork-chip-fd")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fd")
	app:wait("#no-such", { timeout_ms = 300 })
	expect_row(app, { "fd", "fb", "a2", "fa", "fc" })
	expect(app:has("#fork-connector-fd")).to_be(true)
	expect(app:error()).to_be(nil)
end)

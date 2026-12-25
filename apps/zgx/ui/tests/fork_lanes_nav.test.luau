-- Fork lane navigation in the whole shell (issue #1155): chips, peeking
-- lanes and horizontal scrolling at narrow and wide windows, plus the full
-- root -> right fork -> send -> root -> left fork flow. The route and
-- scroll/centring effects are real; only the host's send is answered by the
-- fixture with a transcript and reply.

local FIXTURE = "forks_lanes_nav_fixture.luau"

local function open(w: number, h: number): any
	local app = mount(FIXTURE)
	app:resize(w, h)
	app:frames(20)
	app:command("forks_lanes_nav.setup")
	app:frames(10)
	app:command("forks_lanes_nav.open_root")
	app:frames(40)
	return app
end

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

test("empty fork chips in a wide window switch to the chosen fork and stay", function()
	for _, size in { { 1240, 800 }, { 1800, 1000 } } do
		local app = open(size[1], size[2])
		expect(app:state("shell_route_path")).to_be("/session/a2")
		app:click("#fork-chip-fa")
		app:frames(20)
		expect(app:state("shell_route_path")).to_be("/session/fa")
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be("/session/fa")
		app:click("#fork-chip-fb")
		app:frames(20)
		expect(app:state("shell_route_path")).to_be("/session/fb")
		app:wait("#no-such", { timeout_ms = 300 })
		expect(app:state("shell_route_path")).to_be("/session/fb")
		expect(app:error()).to_be(nil)
	end
end)

test("clicking a peeking lane and scrolling the lanes sideways navigate without snapping back", function()
	local app = open(1800, 1000)
	-- Adjacent peeking lane click: the right empty fork opens and stays.
	app:click("#fork-lane-fa")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fa")
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	-- Back to root, then scroll sideways toward the right fork.
	app:click("#fork-chip-a2")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	app:wheel("#fork-lanes", { dx = 600, dy = 0 })
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	-- And sideways left from the fork settles on the left fork, staying there.
	app:click("#fork-chip-a2")
	app:frames(30)
	app:wheel("#fork-lanes", { dx = -600, dy = 0 })
	app:wait("#no-such", { timeout_ms = 300 })
	expect(app:state("shell_route_path")).to_be("/session/fb")
	app:wait("#no-such", { timeout_ms = 200 })
	expect(app:state("shell_route_path")).to_be("/session/fb")
	expect(app:error()).to_be(nil)
end)

test("root -> right fork -> send -> root -> left fork stays in each fork lane", function()
	local app = open(1800, 1000)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	-- Right fork.
	app:click("#fork-chip-fa")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fa")
	app:wait("#no-such", { timeout_ms = 250 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	app:type("#chat-composer >> role:textbox", "hello right fork")
	app:key("Enter")
	app:frames(30)
	local sent = app:state("fixture_sent") or {}
	local right_sent = sent[#sent]
	expect(right_sent and right_sent.session).to_be("fa")
	expect(right_sent and right_sent.text).to_be("hello right fork")
	expect(app:has('#fork-lane-fa >> ~"hello right fork"')).to_be(true)
	expect(app:has('#fork-lane-fa >> ~"Reply in fa: hello right fork"')).to_be(true)
	expect(app:state("shell_route_path")).to_be("/session/fa")
	-- Back to root.
	app:click("#fork-chip-a2")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	app:wait("#no-such", { timeout_ms = 200 })
	expect(app:state("shell_route_path")).to_be("/session/a2")
	-- Left fork.
	app:click("#fork-chip-fb")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/fb")
	app:wait("#no-such", { timeout_ms = 250 })
	expect(app:state("shell_route_path")).to_be("/session/fb")
	app:type("#chat-composer >> role:textbox", "hello left fork")
	app:key("Enter")
	app:frames(30)
	sent = app:state("fixture_sent") or {}
	local left_sent = sent[#sent]
	expect(left_sent and left_sent.session).to_be("fb")
	expect(left_sent and left_sent.text).to_be("hello left fork")
	expect(app:has('#fork-lane-fb >> ~"hello left fork"')).to_be(true)
	expect(app:has('#fork-lane-fb >> ~"Reply in fb: hello left fork"')).to_be(true)
	expect(app:state("shell_route_path")).to_be("/session/fb")
	expect(app:has('#fork-lane-fb >> ~"hello right fork"')).to_be(false)
	expect(app:has('#fork-lane-fa >> ~"hello right fork"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a populated fork's first new row sits below the source fork-point row with room for its connector", function()
	local app = mount("forks_lanes_capture_fixture.luau")
	app:resize(1240, 800)
	app:frames(20)
	app:command("forks_lanes.setup_populated")
	app:frames(10)
	app:command("forks_lanes.open_root")
	app:frames(40)
	app:command("forks_lanes.open_fork")
	app:frames(40)
	local lane = box(app, "#fork-lane-fa")
	local peek = box(app, "#fork-lane-a2")
	expect(lane).never.to_be_nil()
	expect(peek).never.to_be_nil()
	local rows = app:state("chat_forks.row_positions") or {}
	local source_point = rows.a2 and rows.a2.m2
	local fork_first = rows.fa and rows.fa["fa-new-user"]
	expect(source_point).never.to_be_nil()
	expect(fork_first).never.to_be_nil()
	assert(lane and peek and source_point and fork_first)
	local function card(row: any): (number, number)
		local y = row.card_y or (row.y + 16)
		local h = row.card_h or (row.h - 16)
		return y, h
	end
	local source_card_y, source_card_h = card(source_point)
	local source_center = source_card_y + source_card_h / 2
	local first_card_y = card(fork_first)
	-- The lane opens at the source fork-point card's vertical center, and the
	-- first new card opens one transcript gap below that, so the arrow has a
	-- real downward leg instead of collapsing onto the source row.
	local lane_offset = lane[2] - peek[2]
	expect(math.abs(lane_offset - source_center) <= 1).to_be(true)
	local leg = lane[2] + first_card_y - (peek[2] + source_center)
	expect(leg >= 12).to_be(true)
	expect(leg <= 24).to_be(true)
	expect(app:error()).to_be(nil)
end)

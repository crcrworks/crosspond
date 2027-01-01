-- Forked conversations as horizontal lanes inside the chat view: chips for
-- each lane (with unread/notification state), left/right branches from the
-- fork-point message's height, navigation by chip, peeking lane message and
-- sideways scrolling, and the message menu's Fork action.

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1100, 760)
	app:command("go_s2")
	app:frames(30)
	return app
end

local function box(app: any, target: string): { number }?
	for line in app:tree(target):gmatch("[^\n]+") do
		local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
		if x then
			return { tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number }
		end
	end
	return nil
end

test("forking from a message passes its entry id and adds a lane chip", function()
	local app = open()
	app:right_click('~"Hi! What shall we work on?"')
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
	app:click('role:menuitem "Fork"')
	app:frames(20)
	expect(app:state("calls")).to_contain("fork:s2:")
	expect(app:state("calls")).to_contain(":x2")
	expect(app:has('#fork-chips >> role:button')).to_be(true)
	expect(app:has("#fork-lanes")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("forks appear as left and right lanes around the root with chips", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	expect(app:has('#fork-chips >> ~"Short chat"')).to_be(true)
	expect(app:has('#fork-chips >> ~"Fork one"')).to_be(true)
	expect(app:has('#fork-chips >> ~"Fork two"')).to_be(true)
	-- One branch to each side of the root lane.
	local root = box(app, "#fork-lane-s2")
	local right = box(app, "#fork-lane-f1")
	local left = box(app, "#fork-lane-f2")
	expect(root).never.to_be_nil()
	expect(right).never.to_be_nil()
	expect(left).never.to_be_nil()
	assert(root and right and left)
	expect(right[1] > root[1]).to_be(true)
	expect(left[1] < root[1]).to_be(true)
	-- Each branch lane starts at its fork-point card's vertical center,
	-- leaving a downward leg to the first new row.
	local rows = app:state("chat_forks.row_positions") or {}
	local source_x1 = rows.s2 and rows.s2.x1
	local source_x2 = rows.s2 and rows.s2.x2
	expect(source_x1).never.to_be_nil()
	expect(source_x2).never.to_be_nil()
	assert(source_x1 and source_x2)
	local function center_y(row: any): number
		local card_y = row.card_y or (row.y + 16)
		local card_h = row.card_h or (row.h - 16)
		return card_y + card_h / 2
	end
	local d1 = right[2] - (root[2] + center_y(source_x1))
	local d2 = left[2] - (root[2] + center_y(source_x2))
	expect(math.abs(d1) <= 2).to_be(true)
	expect(math.abs(d2) <= 2).to_be(true)
	-- Peeking lanes show their own messages, and the fork seam.
	expect(app:has('#fork-lane-f1 >> ~"Fork one says hello"')).to_be(true)
	expect(app:has('#fork-lane-f2 >> ~"Fork two says hello"')).to_be(true)
	-- Unread count and working indicator show on their chips.
	expect(app:has('#fork-chip-f1 >> .fork-chip-unread >> "2"')).to_be(true)
	expect(app:has('#fork-chip-f1 >> .fork-chip-working')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("clicking a lane chip opens that chat", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	app:click("#fork-chip-f1")
	app:frames(30)
	expect(app:state("calls")).to_contain("open:f1")
	expect(app:has('.lc')).to_be(false)
	expect(app:has('#fork-lane-f1 >> #transcript')).to_be(true)
	-- The root stays a peeking lane beside the open fork.
	expect(app:has("#fork-lane-s2")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("clicking a peeking lane message opens that lane", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	app:click('#fork-lane-f1 >> ~"Fork one says hello"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open:f1")
	expect(app:error()).to_be(nil)
end)

test("unread and ask indicators update on the lane chip", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	expect(app:has('#fork-chip-f1 >> .fork-chip-unread >> "2"')).to_be(true)
	app:command("forks_unread")
	app:frames(30)
	expect(app:has('#fork-chip-f1 >> .fork-chip-unread >> "4"')).to_be(true)
	expect(app:has('#fork-chip-f1 >> .fork-chip-approval')).to_be(true)
	expect(app:error()).to_be(nil)
end)


test("scrolling the lanes sideways settles on the nearest lane and opens it", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	-- The lanes open centred on the root (the middle lane); scrolling to the
	-- first lane's end settles there.
	app:set_state("chat_forks_scroll_offset", 0)
	app:wait("#no-such", { timeout_ms = 220 })
	app:frames(20)
	expect(app:state("calls")).to_contain("open:f2")
	expect(app:error()).to_be(nil)
end)

test("forked chat is an ordinary chat with its composer and tasks", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	app:click("#fork-chip-f1")
	app:frames(30)
	expect(app:has("#chat-composer >> role:textbox")).to_be(true)
	app:type('#chat-composer >> role:textbox', "follow up on the fork")
	app:key("Enter")
	app:frames(20)
	expect(app:state("calls")).to_contain("send:f1:follow up on the fork")
	expect(app:error()).to_be(nil)
end)

test("a side chat under the root is not a fork lane or chip", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	-- An ordinary person-started side chat: a conversational child row of
	-- the root with no fork seam and no fork marker (child_kind nil).
	local now = table.clone(app:state("sessions") or {})
	local children = table.clone(now.children or {})
	local rows = {}
	for _, c in children.s2 or {} do
		table.insert(rows, table.clone(c))
	end
	table.insert(rows, { id = "side1", parent = "s2", title = "A side chat", device = "mac", created = 300, updated = 310 })
	children.s2 = rows
	now.children = children
	app:set_state("sessions", now)
	app:frames(30)
	expect(app:has("#fork-chip-side1")).to_be(false)
	expect(app:has("#fork-lane-side1")).to_be(false)
	-- The forks stay the lanes there are.
	expect(app:has("#fork-chip-f1")).to_be(true)
	expect(app:has("#fork-chip-f2")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the source chat peeks beside an open fork with its own words", function()
	local app = open()
	app:command("forks_setup")
	app:frames(40)
	app:click("#fork-chip-f1")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/f1")
	-- The root lane beside the fork is the source conversation, watched and
	-- showing its transcript, not an empty lane.
	expect(app:has("#fork-lane-s2 >> #fork-transcript-s2")).to_be(true)
	expect(app:has('#fork-lane-s2 >> ~"Hi! What shall we work on?"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

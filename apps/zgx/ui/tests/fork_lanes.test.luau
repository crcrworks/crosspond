-- Forked chat lanes in the whole shell (screens/chat/forks, screens/shell):
-- a fork is a child chat (only in `children`, never in `chats`), so the route,
-- the launch settle, the chip strip and the peeking lane all have to know it.

local SIDE = "#shell-sidebar"
local LAUNCHED = "screens/shell/route.luau::shell_launch_opened"
local START = "screens/shell/route.luau::shell_launch_start"

local function box(app: any, target: string): { number }?
	for line in app:tree(target):gmatch("[^\n]+") do
		local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
		if x then
			return { tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number }
		end
	end
	return nil
end

-- Write the docs (a2) with one fork (fa) under it, as the host lists a fork:
-- in `children`, with no fork marker on the row and no in-window branch.
local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1240, 800)
	app:frames(20)
	local chats = table.clone(app:state("fixture.chats") or {})
	chats.a2 = {
		session = { id = "a2", state = "ready", title = "Write the docs", project = "atlas", device = "mac", harness = "codex" },
		messages = {
			{ id = "m1", role = "user", text = "Open a thread PR" },
			{ id = "m2", role = "assistant", text = "Opening it now." },
		},
	}
	chats.fa = {
		session = { id = "fa", state = "ready", title = "Fork A", project = "atlas", device = "mac", harness = "codex" },
		messages = {
			{ id = "fa-fork", role = "fork", source_chat_id = "a2", source_title = "Write the docs",
				fork_point_entry_id = "m2", fork = { chat = "a2", title = "Write the docs", entry = "m2" } },
			{ id = "fa-1", role = "assistant", text = "Fork A says hello" },
		},
	}
	app:set_state("fixture.chats", chats)
	app:click(`{SIDE} >> role:button "Write the docs"`)
	app:frames(30)
	local now = table.clone(app:state("sessions") or {})
	local children = table.clone(now.children or {})
	children.a2 = {
		{ id = "fa", parent = "a2", title = "Fork A", device = "mac", created = 100, updated = 200, unread = 2 },
	}
	now.children = children
	app:set_state("sessions", now)
	app:frames(40)
	return app
end

test("a fork lane peeks clearly beside the active chat with tight spacing", function()
	local app = open()
	local view = box(app, "#fork-lanes")
	local root = box(app, "#fork-lane-a2")
	local fork = box(app, "#fork-lane-fa")
	local msg = box(app, '#fork-lane-fa >> ~"Fork A says hello"')
	expect(view).never.to_be_nil()
	expect(root).never.to_be_nil()
	expect(fork).never.to_be_nil()
	expect(msg).never.to_be_nil()
	assert(view and root and fork and msg)
	local right = view[1] + view[3]
	local composer = box(app, "#chat-composer")
	expect(composer).never.to_be_nil()
	assert(composer)
	-- The active lane matches the composer's width and sits centered in the
	-- view, leaving equal room on each side for the peeking neighbours.
	expect(root[3]).to_be(composer[3])
	expect(root[1]).to_be(composer[1])
	local center = root[1] + root[3] / 2
	expect(math.abs(center - (view[1] + view[3] / 2)) <= 1).to_be(true)
	-- The fork lane is visible right beside the active chat with the half
	-- of the remaining viewport after the lane gap.
	local pad = (view[3] - root[3]) / 2
	expect(pad).to_be(146)
	local visible = right - fork[1]
	expect(visible).to_be(pad - 8)
	local msg_visible = right - msg[1]
	expect(msg_visible >= 100).to_be(true)
	-- And the gap between the lanes is tight.
	local gap = fork[1] - (root[1] + root[3])
	expect(gap).to_be(8)
	expect(app:error()).to_be(nil)
end)

test("a forked lane opened from its chip stays on the fork and sends to it", function()
	local app = open()
	app:click("#fork-chip-fa")
	app:frames(40)
	expect(app:state("shell_route_path")).to_be("/session/fa")
	-- The fork is the active lane, with the source peeking beside it.
	expect(app:has("#fork-lane-fa >> #transcript")).to_be(true)
	expect(app:has("#fork-lane-a2")).to_be(true)
	app:wait("#no-such", { timeout_ms = 250 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	app:type("#chat-composer >> role:textbox", "follow up on the fork")
	app:key("Enter")
	app:frames(20)
	local sent = app:state("fixture_sent") or {}
	expect(#sent >= 1).to_be(true)
	local last = sent[#sent]
	expect(last and last.session).to_be("fa")
	expect(last and last.text).to_be("follow up on the fork")
	expect(app:error()).to_be(nil)
end)

test("a window opened on a fork stays there and sends to the fork", function()
	local app = open()
	app:click("#fork-chip-fa")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/fa")
	-- The next launch: the saved route is the fork (a child chat, not in
	-- `chats`), and the launch settle must not fall back to the source.
	app:set_state(LAUNCHED, false)
	app:set_state(START, "/session/fa")
	-- The chats arriving again (a launch's sessions frame, fresh content so
	-- the launch effect runs).
	local now = table.clone(app:state("sessions") or {})
	local chats = {}
	for _, c in now.chats do
		table.insert(chats, table.clone(c))
	end
	table.insert(chats, { id = "a9", title = "Tidy the tests", project = "atlas", device = "mac", updated = 1, created = 1 })
	now.chats = chats
	app:set_state("sessions", now)
	app:wait("#no-such", { timeout_ms = 2300 })
	expect(app:state("shell_route_path")).to_be("/session/fa")
	app:type("#chat-composer >> role:textbox", "hello from the fork")
	app:key("Enter")
	app:frames(20)
	local sent = app:state("fixture_sent") or {}
	expect(#sent >= 1).to_be(true)
	local last = sent[#sent]
	expect(last and last.session).to_be("fa")
	expect(app:error()).to_be(nil)
end)

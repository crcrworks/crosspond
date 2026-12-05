-- A conversation's threads at every level below it (issue #374): a workflow's
-- review thread is made under the implement thread that did the work
-- (`open_review`, crates/engine/src/rpc/workflows.rs), so it is a grandchild of
-- the bot's conversation. The composer's Threads tray lists what is still open,
-- and a grandchild is as much a thread of the conversation as a child is: it
-- has a row, it is counted, and its row opens its chat.
--
-- On ui/chat_fixture.luau: `grandchild_threads` gives z1 (Ada's conversation) an
-- implement thread that is done and a reviewer under it that still works — plus
-- two chats naming each other as parents, which a hand-written list can do and
-- the walk must not loop over or list twice.

test("the Threads tray lists a thread under a thread, and counts it", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_z1")
	app:frames(30)
	app:command("grandchild_threads")
	app:frames(30)
	-- z1's thread is done and its reviewer still works: the pill counts what
	-- runs, at any depth.
	expect(app:has('role:button "Open Threads"')).to_be(true)
	expect(app:has('role:button "Open Threads" >> ~"3"')).to_be(true)
	app:click('role:button "Open Threads"')
	app:frames(30)
	-- The reviewer is a row of its own, not only the done implementer folded
	-- away behind it — and it says where it runs, as a child on another device
	-- does.
	expect(app:has('~"Review · review · Fix the invoice import"')).to_be(true)
	expect(app:has('role:button "Open Review · review · Fix the invoice import" >> ~"Build box"')).to_be(true)
	-- (What finished folds behind one row while something runs.)
	expect(app:has('role:button "Open Fix the invoice import"')).to_be(false)
	app:click('role:button "Show 1 finished"')
	app:frames(30)
	expect(app:has('role:button "Open Fix the invoice import"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a thread under a thread opens its chat from its row", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_z1")
	app:frames(30)
	app:command("grandchild_threads")
	app:frames(30)
	app:click('role:button "Open Threads"')
	app:frames(30)
	app:click('role:button "Open Review · review · Fix the invoice import"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:z1:side_chat:k12r")
	expect(app:error()).to_be(nil)
end)

test("a cycle in the parents ends the walk, and a chat named twice is listed once", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_z1")
	app:frames(30)
	app:command("grandchild_threads")
	app:frames(30)
	app:click('role:button "Open Threads"')
	app:frames(30)
	-- (Two chats naming each other: each is a row, once — the walk goes down,
	-- never round. Three running rows: the reviewer, and the two that cycle.)
	local rows = app:tree()
	local one, two, review = 0, 0, 0
	for line in rows:gmatch("[^\n]+") do
		if line:find('button "Open Overlap one"', 1, true) then
			one += 1
		elseif line:find('button "Open Overlap two"', 1, true) then
			two += 1
		elseif line:find('Open Review · review · Fix the invoice import', 1, true) then
			review += 1
		end
	end
	expect(one).to_be(1)
	expect(two).to_be(1)
	expect(review).to_be(1)
	expect(app:error()).to_be(nil)
end)

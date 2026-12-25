-- A bot's chat row says what the chats below its conversation ask of the
-- person, at every level (issue #382). A workflow's review thread is opened
-- under the implement thread that did the work (`open_review` in
-- crates/engine/src/rpc/workflows.rs), so it is a grandchild of the bot's
-- conversation: the sidebar's `asked_under` walked `sessions.children`, one
-- level, so an approval the reviewer was blocked on raised nothing on the row
-- and the conversation looked idle while a thread under it waited on the
-- person.
--
-- On ui/shell_fixture.luau, whose `deep_approval` gives Sora's conversation an
-- implement thread that is done and a reviewer under it asking to be allowed
-- something, `deep_question` the reviewer's question instead, `deep_answered`
-- the answer, and `deep_cycle` two chats naming each other as parents with one
-- asking under them.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_rows")
	app:frames(30)
	return app
end

-- The state a bot chat's corner names, as a reader that cannot see the glyph
-- hears it (ds/session_row's corner, on the chat row): nil when the corner
-- holds no state.
local function state(app: any, bot: string): string?
	local row = "#bot-chat-bot-" .. bot
	for _, name in { "Working", "Waiting", "Awaiting Input", "Pending Approval", "Failed", "Completed" } do
		if app:has(row .. ' >> role:group "' .. name .. '"') then
			return name
		end
	end
	return nil
end

test("a thread under a thread's approval is on the chat's row, as a child's is", function()
	local app = open()
	-- (Sora works: its own state, and nothing below it asks yet.)
	expect(state(app, "sora")).to_be("Working")
	app:command("deep_approval")
	app:frames(30)
	-- (The reviewer is a grandchild of Sora's conversation and its parent
	-- thread is done: only the walk below the conversation finds it, and the
	-- approval is the person's to give. The bot's row itself says no state
	-- (issue #575); this is its conversation's chat row.)
	expect(state(app, "sora")).to_be("Pending Approval")
	expect(app:error()).to_be(nil)
end)

test("a thread under a thread's question is on the chat's row too, and its answer takes it away", function()
	local app = open()
	app:command("deep_approval")
	app:frames(30)
	-- (An approval beats a question, as a direct child's does.)
	app:command("deep_question")
	app:frames(30)
	expect(state(app, "sora")).to_be("Awaiting Input")
	-- (Answered, the row has nothing to say and Sora's own state is back.)
	app:command("deep_answered")
	app:frames(30)
	expect(state(app, "sora")).to_be("Waiting")
	expect(app:error()).to_be(nil)
end)

test("a pending request under a closed task is not raised on the chat's row", function()
	local app = open()
	-- (An open task still raises its thread's approval, as issue #382 asks.)
	app:command("deep_task_open")
	app:frames(30)
	expect(state(app, "sora")).to_be("Pending Approval")
	-- (Cancelled and done tasks are closed: what their threads still ask is
	-- theirs, and does not reach the conversation's row as its approval.)
	for _, command in { "deep_cancelled_task", "deep_done_task" } do
		app:command(command)
		app:frames(30)
		expect(state(app, "sora")).to_be("Waiting")
	end
	expect(app:error()).to_be(nil)
end)

test("a side chat the person started raises nothing on the chat's row, at any depth", function()
	local app = open()
	app:command("deep_own_side")
	app:frames(30)
	-- (The row would say Pending Approval if any ask under it counted; only a
	-- chat a Crosspond chat started does (`child_kind` "subagent"), as a
	-- direct child's did.)
	expect(state(app, "sora")).to_be("Waiting")
	expect(app:error()).to_be(nil)
end)

test("an approval under a cycle of parents is found once, and does not loop", function()
	local app = open()
	app:command("deep_cycle")
	app:frames(30)
	-- (Two chats name each other as parents — a hand-written list's shape, and
	-- one a walk without a seen-set would follow round. Nothing is visited
	-- twice, so the third chat's approval is still found, and the window is
	-- drawn rather than looping until the VM is out of memory.)
	expect(state(app, "sora")).to_be("Pending Approval")
	expect(app:error()).to_be(nil)
end)

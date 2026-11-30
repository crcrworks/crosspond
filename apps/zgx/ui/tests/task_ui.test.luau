-- A conversation's tasks in the UI (issue #117): chips over the composer's
-- pill, a Tasks card in a bot's pane, and one task's detail in that pane.
--
-- The chips say what the conversation is achieving first — the task, its
-- workflow's stage when it walks one — and what is doing it after it, one
-- chip per open thread. They share the top of the composer with the folded
-- trays' pill and "Jump to latest", never replacing them. A finished task is
-- not a chip.
--
-- The pane's Tasks card lists the active tasks above the running threads, each
-- task's threads nested under it; a thread no task holds stays a row of the
-- Running card. A click on either opens the task's detail in the pane itself,
-- behind the same back arrow the settings view has — never a popup.
--
-- On ui/chat_fixture.luau (a chat's tasks, seeded as ListTasks would list
-- them) and ui/bot_pane_fixture.luau (a bot's conversation and its pane).

test("a conversation's tasks are chips over the composer: the task first, its stage, its threads beside it", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	-- The strip is there, and the task in it: its title, and the stage its
	-- workflow walks.
	expect(app:has("#composer-tasks")).to_be(true)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	expect(app:has('#composer-task-tk1 >> ~"implement"')).to_be(true)
	-- Its threads, one chip each, beside it.
	expect(app:has('role:button "Open thread Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:has('role:button "Open thread Check the release notes"')).to_be(true)
	-- A task with no workflow says where it stands instead.
	expect(app:has('role:button "Open task Sweep the flaky tests"')).to_be(true)
	expect(app:has('#composer-task-tk2 >> ~"Waiting on you"')).to_be(true)
	-- Finished work is not a chip.
	expect(app:has('role:button "Open task Measure the transcript\'s layout"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the task chips share the composer's top with the folded trays' pill", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	-- Both layers at once: what is doing the work (the trays' pill) and what
	-- the work is for (the task's chip).
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	-- Opened, the tray's rows come and the chip stays where it was.
	app:click('role:button "Open Subagents"')
	app:frames(30)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("scrolled up, Jump to latest joins the chips and neither goes", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s1")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	app:scroll("#transcript", -900)
	app:frames(30)
	expect(app:has('role:button "Jump to latest"')).to_be(true)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a chip opens the task's detail in the right sidepane, a thread's chip its child chat", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	-- The pane turns to the task — its own view, not a popup over the chat.
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local views = app:state("panel_bot_info_view") :: any
	expect(views ~= nil and views.s2).to_be("task:tk1")
	-- A thread's chip opens the child's chat, as the tray's rows do.
	app:click('role:button "Open thread Audit the parser\'s fuzz targets"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k9")
	expect(app:error()).to_be(nil)
end)

test("a bot's pane lists its tasks above the running threads, their threads nested under them", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	-- The card, its task, and where it stands: its workflow's stage.
	expect(app:has("#panel-bot-info-tasks")).to_be(true)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	expect(app:has("#bot-info-task-tk1")).to_be(true)
	-- Its threads are rows under it, not loose rows of the Running card.
	expect(app:has("#bot-info-thread-bt1")).to_be(true)
	expect(app:has("#bot-info-thread-bt2")).to_be(true)
	expect(app:has("#panel-bot-info-running")).to_be(true)
	expect(app:has("#panel-bot-info-running-empty")).to_be(true)
	-- The finished task is not in the card.
	expect(app:has("#bot-info-task-tk2")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a task's row opens its detail in the pane, and the back arrow returns to the bot", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	-- The detail: what it is, where it stands, what it asks for, what does it.
	expect(app:has("#panel-bot-info-task")).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"Fix the invoice import"')).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"Imports the sample file"')).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"Keeps the totals the same"')).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"ship"')).to_be(true)
	expect(app:has("#bot-info-thread-bt1")).to_be(true)
	-- Back, as settings' arrow does: the bot at work again.
	app:click('role:button "Back to the bot"')
	app:frames(30)
	expect(app:has("#panel-bot-info-ops")).to_be(true)
	expect(app:has("#panel-bot-info-task")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the chips hold at 300 pixels, wrapping rather than crossing the edge", function()
	local app = mount("chat_fixture.luau")
	app:resize(300, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	expect(app:has("#composer-tasks")).to_be(true)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	-- (The strip is inside the composer's measure: nothing of it sits past
	-- the window's edge, and it wraps rather than clipping.)
	local line = (app:tree("#composer-tasks"):match("[^\n]+") or "")
	local x, w = line:match(" (%-?%d+),%-?%d+ (%-?%d+)x%-?%d+")
	expect(x ~= nil and w ~= nil).to_be(true)
	expect((tonumber(x) or 0) + (tonumber(w) or 0) <= 300).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- (The chat page on its own: no shell, so no panel drawn. The panel's tabs
-- are its state's, which the shell reads; the pane they cover is
-- bot_pane_fixture's.)
local function panel(app: any, key: string): any
	return (((app:state("panel_sessions") :: any) or {})[key]) or { tabs = {} }
end

test("a chip clicked with a thread's lane tab in front stands the tab aside for the task", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 900)
	app:command("go_z1")
	app:frames(30)
	app:command("bot_threads_bot")
	app:command("tasks")
	app:command("lane_tab")
	app:frames(30)
	-- The thread's lane as a tab of the conversation's panel, in front of it.
	local before = panel(app, "chat:z1")
	expect(#before.tabs).to_be(1)
	expect(before.active).to_be(before.tabs[1].id)
	-- (A chip over the conversation's composer: what a lane tab covers.)
	app:click('role:button "Open task Draft the migration notes"')
	app:frames(30)
	expect(panel(app, "chat:z1").active).to_be(nil)
	expect((app:state("panel_bot_info_view") :: any).z1).to_be("task:tk6")
	expect(app:error()).to_be(nil)
end)

test("a task moved with nothing else moving leaves its chip at once", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(true)
	app:command("task_done")
	app:frames(30)
	-- (No thread's row moved and no chat's: the task alone.)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(false)
	expect(app:has('role:button "Open task Sweep the flaky tests"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a turn ending with no row moving reads the conversation's tasks again", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	-- (The host counts the store's own read: only the conversation's last
	-- finished turn moves — no row's second, no thread's — so the read happens
	-- because the stamp the strip reads at carries that turn, and not at all
	-- without it.)
	app:command("count_task_reads")
	app:command("turn_ends")
	app:frames(30)
	expect(app:state("fixture_task_reads")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("a chip clicked with tabs that are not a lane's in front stands them aside too", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 900)
	app:command("go_z1")
	app:frames(30)
	app:command("tasks")
	app:command("panel_tabs")
	app:frames(30)
	-- (The archive's, a terminal's and a browser's: no lane among them, and the
	-- browser in front of the pane.)
	local before = panel(app, "chat:z1")
	local count = #before.tabs
	expect(count >= 3).to_be(true)
	expect(before.active).to_be(before.tabs[count].id)
	app:click('role:button "Open task Draft the migration notes"')
	app:frames(30)
	-- (Stepped aside, not closed: every tab is still there, and the pane is
	-- what shows — the task's detail.)
	expect(#panel(app, "chat:z1").tabs).to_be(count)
	expect(panel(app, "chat:z1").active).to_be(nil)
	expect((app:state("panel_bot_info_view") :: any).z1).to_be("task:tk6")
	expect(app:error()).to_be(nil)
end)

test("an open task's chip carries a still glyph, not the working ring", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	-- (The open task's: a glyph drawn where it stands, the checklist. The
	-- running one's is the working ring, which turns, and is no node at all.)
	expect(app:has("#composer-task-tk4")).to_be(true)
	expect(app:has("#composer-task-tk4 >> role:img")).to_be(true)
	expect(app:has("#composer-task-tk1")).to_be(true)
	expect(app:has("#composer-task-tk1 >> role:img")).to_be(false)
	expect(app:error()).to_be(nil)
end)

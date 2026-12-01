-- A conversation's tasks in the UI (issues #117, #162): a Tasks tab of the
-- composer's deck, a Tasks card in a bot's pane, and one task's detail there.
--
-- The tasks are a tray like the threads that run them, not a row of the
-- composer's own frame: folded, a `Tasks` capsule sits beside `Subagents` in the
-- pill over the composer, saying how many tasks are owed; opened, its rows say
-- what the conversation is achieving first — the task, its workflow's stage when
-- it walks one — and what is doing it under each task, one quiet row per open
-- thread. A finished task is not listed.
--
-- The pane's Tasks card lists the active tasks above the running threads, each
-- task's threads nested under it; a thread no task holds stays a row of the
-- Running card. A click on either opens the task's detail in the pane itself,
-- behind the same back arrow the settings view has — never a popup.
--
-- On ui/chat_fixture.luau (a chat's tasks, seeded as ListTasks would list
-- them) and ui/bot_pane_fixture.luau (a bot's conversation and its pane).

-- (A folded tray keeps its rows laid out of the way: there in the tree, not on
-- screen.)
local function shown(app: any, label: string): boolean
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(`button "{label}"`, 1, true) then
			return not line:find(" hidden", 1, true) and not line:find(" 0x0", 1, true)
		end
	end
	return false
end

-- The Tasks tray as the conversation's own: its pill row, or its rows once
-- opened.
local function tasks_open(app: any): boolean
	return app:state("chat_tray") == "work"
end

test("a conversation's tasks are a Tasks tab beside the threads, over the composer", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	-- The Tasks capsule is in the folded pill row, beside the threads' own —
	-- both over the composer.
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	-- Its count is the tasks still owed: three of the four (the done one is
	-- not active work).
	expect(app:has('role:button "Open Tasks" >> ~"3"')).to_be(true)
	-- (The chips' strip inside the composer's frame is gone.)
	expect(app:has("#composer-tasks")).to_be(false)
	-- Folded, no task row is on screen: they come with the tray.
	expect(shown(app, "Open task Fix the invoice import")).to_be(false)
	expect(tasks_open(app)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the Tasks tab opens to the task, where it stands, and its threads under it", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	expect(tasks_open(app)).to_be(true)
	expect(app:has('role:tab "Fold Tasks"')).to_be(true)
	-- The task's row: its title, and the stage its workflow walks.
	expect(shown(app, "Open task Fix the invoice import")).to_be(true)
	expect(app:has('#composer-task-tk1 >> ~"implement"')).to_be(true)
	-- Its threads, one quiet row each, under it.
	expect(shown(app, "Open thread Audit the parser's fuzz targets")).to_be(true)
	expect(app:has('role:button "Open thread Check the release notes"')).to_be(true)
	expect(app:has('#composer-task-thread-k10 >> ~"Awaiting Input"')).to_be(true)
	-- A task with no workflow says where it stands instead.
	expect(app:has('role:button "Open task Sweep the flaky tests"')).to_be(true)
	expect(app:has('#composer-task-tk2 >> ~"Waiting on you"')).to_be(true)
	-- Finished work is not a task of the tray.
	expect(app:has('role:button "Open task Measure the transcript\'s layout"')).to_be(false)
	-- Folded again, the rows go with it.
	app:click('role:tab "Fold Tasks"')
	app:frames(30)
	expect(tasks_open(app)).to_be(false)
	expect(shown(app, "Open task Fix the invoice import")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the Tasks tab shares the pill row with the threads' own", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	-- Both layers at once: what is doing the work (the threads' tray) and what
	-- the work is for (the tasks').
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	-- Opened, the tray's rows come and the threads' capsule stays where it was —
	-- now a tab of the deck beside the open one.
	app:click('role:button "Open Tasks"')
	app:frames(30)
	expect(app:has('role:tab "Open Subagents"')).to_be(true)
	expect(shown(app, "Open task Fix the invoice import")).to_be(true)
	-- Another tab opens, and its rows are what shows: the tasks' are folded
	-- behind their capsule, not stacked under the deck.
	app:click('role:tab "Open Subagents"')
	app:frames(30)
	expect(tasks_open(app)).to_be(false)
	expect(shown(app, "Open task Fix the invoice import")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("scrolled up, Jump to latest joins the Tasks pill and neither goes", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s1")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	app:scroll("#transcript", -900)
	app:frames(30)
	expect(app:has('role:button "Jump to latest"')).to_be(true)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	-- (And the tray still opens over it.)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	expect(shown(app, "Open task Fix the invoice import")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a task's row opens its detail in the right sidepane, a thread's row its child chat", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	-- The pane turns to the task — its own view, not a popup over the chat.
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local views = app:state("panel_bot_info_view") :: any
	expect(views ~= nil and views.s2).to_be("task:tk1")
	-- A thread's row opens the child's chat, as the tray's rows do.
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

test("the Tasks tray holds at 300 pixels, its rows inside the window", function()
	local app = mount("chat_fixture.luau")
	app:resize(300, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	expect(shown(app, "Open task Fix the invoice import")).to_be(true)
	-- (The rows are inside the composer's measure: nothing of a task sits
	-- past the window's edge.)
	local line = (app:tree("#composer-task-tk1"):match("[^\n]+") or "")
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

test("a task clicked with a thread's lane tab in front stands the tab aside for the task", function()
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
	-- (A task row over the conversation's composer: what a lane tab covers.)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	app:click('role:button "Open task Draft the migration notes"')
	app:frames(30)
	expect(panel(app, "chat:z1").active).to_be(nil)
	expect((app:state("panel_bot_info_view") :: any).z1).to_be("task:tk6")
	expect(app:error()).to_be(nil)
end)

test("a task moved with nothing else moving leaves the tray at once", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	expect(shown(app, "Open task Fix the invoice import")).to_be(true)
	app:command("task_done")
	app:frames(30)
	-- (No thread's row moved and no chat's: the task alone.)
	expect(app:has('role:button "Open task Fix the invoice import"')).to_be(false)
	expect(app:has('role:button "Open task Sweep the flaky tests"')).to_be(true)
	-- Its count follows too: two are owed now.
	expect(app:has('role:tab "Fold Tasks" >> ~"2"')).to_be(true)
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
	-- because the stamp the tasks are read at carries that turn, and not at all
	-- without it.)
	app:command("count_task_reads")
	app:command("turn_ends")
	app:frames(30)
	expect(app:state("fixture_task_reads")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("a task clicked with tabs that are not a lane's in front stands them aside too", function()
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
	app:click('role:button "Open Tasks"')
	app:frames(30)
	app:click('role:button "Open task Draft the migration notes"')
	app:frames(30)
	-- (Stepped aside, not closed: every tab is still there, and the pane is
	-- what shows — the task's detail.)
	expect(#panel(app, "chat:z1").tabs).to_be(count)
	expect(panel(app, "chat:z1").active).to_be(nil)
	expect((app:state("panel_bot_info_view") :: any).z1).to_be("task:tk6")
	expect(app:error()).to_be(nil)
end)

test("an open task's row carries a still glyph, not the working ring", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("tasks")
	app:frames(30)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	-- (The open task's: a glyph drawn where it stands, the checklist. The
	-- running one's is the working ring, which turns, and is no node at all.)
	expect(app:has("#composer-task-tk4")).to_be(true)
	expect(app:has("#composer-task-tk4 >> role:img")).to_be(true)
	expect(app:has("#composer-task-tk1")).to_be(true)
	expect(app:has("#composer-task-tk1 >> role:img")).to_be(false)
	expect(app:error()).to_be(nil)
end)

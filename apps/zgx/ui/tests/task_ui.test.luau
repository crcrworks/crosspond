-- A conversation's tasks in the UI (issues #117, #162): a Tasks tab of the
-- composer's deck, a Tasks card in a bot's pane, and one task's detail there.
--
-- The tasks are a tray like the threads that run them, not a row of the
-- composer's own frame: folded, a `Tasks` pill stands of its own beside the
-- threads' pill in the row over the composer, each saying its glyph, its name
-- and its count; opened, its rows say what the conversation is achieving
-- first — the task, its workflow's stage when it walks one — and what is doing
-- it under each task, one quiet row per open thread. A finished task is not
-- listed.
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

-- A node's box in the window: x, y, w, h (its first line in the tree).
local function bounds(app: any, sel: string): (number, number, number, number)
	local line = (app:tree(sel):match("[^\n]+")) or ""
	local x, y, w, h = line:match(" (%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
	expect(x ~= nil).to_be(true)
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("a conversation's tasks are a Tasks tab beside the threads, over the composer", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("child_chats")
	app:command("tasks")
	app:frames(30)
	-- The Tasks pill is in the folded row, beside the threads' own — both over
	-- the composer.
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	-- Its count is the tasks still owed: three of the four (the done one is
	-- not active work).
	expect(app:has('role:button "Open Tasks" >> ~"3"')).to_be(true)
	-- (Two things waiting, and it still says what it is: its name in the pill,
	-- not a glyph a tap has to explain.)
	expect(app:has('#composer-pill-work >> ~"Tasks"')).to_be(true)
	expect(app:has('#composer-pill-agents >> ~"Subagents"')).to_be(true)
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
	expect(app:has('#composer-task-tk1 >> ~"review"')).to_be(true)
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
	app:command("child_chats")
	app:command("tasks")
	app:frames(30)
	-- Both layers at once: what is doing the work (the threads' pill) and what
	-- the work is for (the tasks').
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	-- (Each a surface of its own, the work first: Tasks to the left of the
	-- threads, on one line, a gap between them.)
	local wx, wy, ww, wh = bounds(app, "#composer-pill-work")
	local ax, ay, aw, ah = bounds(app, "#composer-pill-agents")
	expect(math.abs((wy + wh) - (ay + ah)) < 2).to_be(true)
	expect(wx + ww < ax).to_be(true)
	expect(ax - (wx + ww) > 4).to_be(true)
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

test("scrolled up, Jump to latest stands ahead of the Tasks pill and neither goes", function()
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
	-- (Two on one line, Jump first and the tasks' pill after it, apart: the two
	-- glide side by side and neither covers the other.)
	local jx, jy, jw, jh = bounds(app, 'role:button "Jump to latest"')
	local tx, ty, tw, th = bounds(app, "#composer-pill-work")
	expect(math.abs((jy + jh) - (ty + th)) < 2).to_be(true)
	expect(jx + jw < tx).to_be(true)
	expect(tx - (jx + jw) > 4).to_be(true)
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

test("a workflow task's rows are the implementer's thread and its reviewer's", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	-- (The threads the fixture's bot started are all `tk1`'s (the task's own),
	-- so the threads' tray itself is empty here: what is looked at is the
	-- task's rows.)
	app:command("bot_threads")
	app:command("tasks")
	app:frames(30)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	-- The reviewer stands beside the threads that did the work (issue #340):
	-- a thread of the task's own thread, not a session only the run's ledger
	-- knows — and its row opens its transcript like any thread's.
	expect(shown(app, "Open thread Audit the parser's fuzz targets")).to_be(true)
	expect(shown(app, "Open thread Review · review · Fix the invoice import")).to_be(true)
	app:click('role:button "Open thread Review · review · Fix the invoice import"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k9r")
	expect(app:error()).to_be(nil)
end)

test("a task's thread is a row of the Tasks tab alone, never of the threads' tray (issue #424)", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("task_and_loose_threads")
	app:frames(30)
	-- (Two threads run, and only one of them is a task's: the tray lists the
	-- loose one, and its count is 1 — not the two the conversation's children
	-- hold, which is what the same work drawn twice used to count.)
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	expect(app:has('role:button "Open Subagents" >> ~"1"')).to_be(true)
	app:click('role:button "Open Subagents"')
	app:frames(30)
	expect(app:has('role:button "Open a thread of no task"')).to_be(true)
	expect(app:has('role:button "Open the task\'s own thread"')).to_be(false)
	-- And the task's own thread is still there, under its task — with the Stop
	-- a tray row used to carry, since that row is gone (issue #424's review).
	app:click('role:tab "Open Tasks"')
	app:frames(30)
	expect(shown(app, "Open task Ship the invoice import")).to_be(true)
	expect(shown(app, "Open thread the task's own thread")).to_be(true)
	expect(app:has("#composer-task-thread-k20")).to_be(true)
	expect(app:has('role:button "Stop the task\'s own thread"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a settled thread of a task still owed stays, with how it ended (issue #232)", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("task_and_loose_threads")
	app:command("task_thread_settles")
	app:frames(30)
	-- (The task is still in progress and its thread has finished: the Tasks
	-- tab is the only surface that draws it now (the tray skips held chats),
	-- so dropping it there would draw it nowhere -- #232's rule for this tab.)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	expect(app:has("#composer-task-thread-k20")).to_be(true)
	expect(app:has('#composer-task-thread-k20 >> ~"Done"')).to_be(true)
	expect(app:has('role:button "Stop the task\'s own thread"')).to_be(false)
	-- (The loose one is still the tray's, as it was: with the Tasks tab open,
	-- the threads' capsule is a tab beside it.)
	expect(app:has('role:tab "Open Subagents"')).to_be(true)
	app:click('role:tab "Open Subagents"')
	app:frames(30)
	expect(app:has('role:button "Open a thread of no task"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a task closing takes nothing live out of the deck: its running thread keeps its row and Stop", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("task_and_loose_threads")
	app:frames(30)
	-- (The task closes while its thread still works -- cancelled, say. A closed
	-- task draws no Tasks row, so the thread has to be the tray's again, with
	-- the Stop that ends it: hiding a running thread is not what #424 asked.)
	app:command("task_cancelled_thread_runs")
	app:frames(30)
	expect(app:has('role:button "Open Subagents"')).to_be(true)
	app:click('role:button "Open Subagents"')
	app:frames(30)
	expect(app:has('role:button "Open the task\'s own thread"')).to_be(true)
	expect(app:has('role:button "Stop the task\'s own thread"')).to_be(true)
	expect(app:has('role:button "Open a thread of no task"')).to_be(true)
	app:click('role:button "Stop the task\'s own thread"')
	app:frames(10)
	expect(app:state("calls")).to_contain("stop:k20")
	expect(app:error()).to_be(nil)
end)

test("a task's thread that asks is answered from its task's row", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("task_and_loose_threads")
	app:command("task_thread_asks")
	app:frames(30)
	app:click('role:button "Open Tasks"')
	app:frames(30)
	-- (The approval card its tray row carried is the task row's now, since the
	-- tray no longer draws the thread: what it would run, and its answers.)
	expect(app:has("#composer-task-thread-k20")).to_be(true)
	expect(app:has('~"cargo fuzz run parse -- -max_total_time=60"')).to_be(true)
	expect(app:has('role:button "Allow once"')).to_be(true)
	expect(app:has('role:button "Deny"')).to_be(true)
	app:click('role:button "Allow once"')
	app:frames(10)
	expect(app:state("calls")).to_contain("respond_child:k20:r20:once")
	expect(app:error()).to_be(nil)
end)

test("a task's detail lists the reviewer's thread beside the implementer's", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	-- Under the one task: the chat that did the work and the reviewer's own.
	expect(app:has("#bot-info-thread-bt1")).to_be(true)
	expect(app:has("#bot-info-thread-btr1")).to_be(true)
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
	-- (The task's GitHub issue / PR links aggregate in their own slot row —
	-- issue #861; the GitHub plugin fills it.)
	expect(app:has("#panel-bot-info-task-links")).to_be(true)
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
	-- (A thread no task holds, so both pills are there: a task's threads are
	-- the Tasks tab's rows alone, issue #424.)
	app:command("child_chats")
	app:command("tasks")
	app:frames(30)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	-- (Folded, both pills say their names and stay inside the window: the
	-- names are not dropped to make the row fit.)
	local wx, _, ww = bounds(app, "#composer-pill-work")
	local ax, _, aw = bounds(app, "#composer-pill-agents")
	expect(wx >= 0 and wx + ww <= 300).to_be(true)
	expect(ax >= 0 and ax + aw <= 300).to_be(true)
	expect(wx + ww <= ax).to_be(true)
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

-- (One task's detail in the pane (issue #163): its metadata stands in from the
-- card's edge as its title and section headings do, and its Acceptance
-- criteria section is there when it has something to say — criteria written,
-- or a workflow that requires them.)
type Box = { x: number, y: number, w: number, h: number }

local function box_of(app: any, scope: string, name: string): Box?
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(name, 1, true) then
			local x, y, w, h = line:match(" (%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	return nil
end

local function must(app: any, scope: string, name: string): Box
	local found = box_of(app, scope, name)
	if found == nil then
		error(`{name} isn't in {scope}`)
	end
	return found
end

-- The furthest any line of `scope` reaches to the right, and its count of
-- nodes of `class` (the card's dividers).
local function right_edge(app: any, scope: string): number
	local edge = 0
	for line in app:tree(scope):gmatch("[^\n]+") do
		-- (The workflow graph is a clipped, pannable canvas: its nodes live in
		-- graph coordinates and may extend past the pane under the viewport's
		-- clip, so they are not the card's own layout reaching past the edge.)
		if not line:find("task-graph-node", 1, true) and not line:find("panel-bot-info-task-graph-world", 1, true) then
			local x, w = line:match(" (%-?[%d%.]+),%-?[%d%.]+ ([%d%.]+)x[%d%.]+")
			if x then
				edge = math.max(edge, (tonumber(x) :: number) + (tonumber(w) :: number))
			end
		end
	end
	return edge
end

test("a task's metadata stands in from the card's edge with its title, and stays inside at 300 pixels", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local card = must(app, "#panel-bot-info-task", "#panel-bot-info-task-card")
	local title = must(app, "#panel-bot-info-task-card", "Fix the invoice import")
	local heading = must(app, "#panel-bot-info-task-card", "Acceptance criteria")
	expect(heading.x >= card.x).to_be(true)
	-- (The metadata block starts where the card's content does, and each of
	-- its labels and values at the same left edge as the title and the
	-- heading — not at the card's edge.)
	local meta = must(app, "#panel-bot-info-task", "#panel-bot-info-task-meta")
	expect(meta.x < title.x).to_be(true)
	expect(meta.x >= card.x).to_be(true)
	for _, name in { "Workflow", "ship", "Stage", "review", "Started", "Last activity" } do
		expect(must(app, "#panel-bot-info-task-meta", name).x).to_be(title.x)
	end
	-- At the narrow sidepane width the detail keeps to, nothing reaches past
	-- the window's edge (the metadata's values wrap rather than crossing it).
	app:resize(300, 900)
	app:frames(30)
	local narrow_card = must(app, "#panel-bot-info-task", "#panel-bot-info-task-card")
	expect((narrow_card.x + narrow_card.w) <= 300).to_be(true)
	expect(right_edge(app, "#panel-bot-info-task-card") <= 300).to_be(true)
	local narrow_title = must(app, "#panel-bot-info-task-card", "Fix the invoice import")
	expect(must(app, "#panel-bot-info-task-meta", "Started").x).to_be(narrow_title.x)
	expect(app:error()).to_be(nil)
end)

test("a workflowless task with no criteria has no Acceptance criteria section, and keeps Threads", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Sweep the flaky tests"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task")).to_be(true)
	-- (No heading, no "None written.", no rule standing over nothing.)
	expect(app:has("#panel-bot-info-task-criteria")).to_be(false)
	expect(app:has("#panel-bot-info-task-criteria-empty")).to_be(false)
	expect(app:has('#panel-bot-info-task >> ~"None written."')).to_be(false)
	expect(app:has("#panel-bot-info-task-threads")).to_be(true)
	-- (Its heading follows the metadata at one rule's distance: no empty
	-- part's room stands between them.)
	local meta = must(app, "#panel-bot-info-task", "#panel-bot-info-task-meta")
	local threads = must(app, "#panel-bot-info-task", "#panel-bot-info-task-threads")
	expect((threads.y - (meta.y + meta.h)) <= 2).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("criteria stay visible where a task has them, in a workflow or without one", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	-- (Walking a workflow with two written: the heading and the numbered
	-- list.)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task-criteria")).to_be(true)
	expect(app:has("#panel-bot-info-task-criteria-empty")).to_be(false)
	expect(app:has('#panel-bot-info-task >> ~"Imports the sample file"')).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"Keeps the totals the same"')).to_be(true)
	app:click('role:button "Back to the bot"')
	app:frames(30)
	-- (Workflowless, yet carrying criteria anyway: shown, not hidden.)
	app:click('role:button "Open task Rename the export flags"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task-criteria")).to_be(true)
	expect(app:has("#panel-bot-info-task-criteria-empty")).to_be(false)
	expect(app:has('#panel-bot-info-task >> ~"The old flag still works"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a workflow's task with no criteria written keeps the section and its empty state", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Publish the release notes"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task-criteria")).to_be(true)
	expect(app:has("#panel-bot-info-task-criteria-empty")).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"None written."')).to_be(true)
	expect(app:has("#panel-bot-info-task-threads")).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- (The person's word on a `confirm` workflow (issue #341, ADR 0058): the run's
-- last step is theirs, and the detail is where they take it — the proposal,
-- what the reviewer certified, and one call per verdict.)
test("a confirm run one move from its end asks the person to decide, with the proposal and the certification", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Ship the invoice import"')
	app:frames(30)
	-- The decision's own part of the detail, with the question it asks.
	expect(app:has("#panel-bot-info-task-decide")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide-heading")).to_be(true)
	expect(app:has('#panel-bot-info-task-decide >> ~"Your decision"')).to_be(true)
	-- (What is being asked: the reviewer certified it, so the question is
	-- whether the work is done.)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"Finishing the task is yours to say"')).to_be(true)
	-- The proposal it is about, linked, with the reviewer's certification
	-- beside it rather than in a place of its own.
	expect(app:has("#panel-bot-info-task-proposal")).to_be(true)
	expect(app:has('#panel-bot-info-task-proposal >> ~"/crcrworks/crosspond/pull/341"')).to_be(true)
	expect(app:has("#panel-bot-info-task-certified")).to_be(true)
	expect(app:has('#panel-bot-info-task-certified >> ~"The two criteria are met"')).to_be(true)
	-- What the engine is waiting for, in its own words.
	expect(app:has("#panel-bot-info-task-decide-why")).to_be(true)
	expect(app:has('#panel-bot-info-task-decide-why >> ~"on the person\'s word"')).to_be(true)
	-- Three decisions, and no more: done, another round, left undecided.
	expect(app:has("#panel-bot-info-task-decide-advance")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide-loop")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide-escalate")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the person's decision is recorded as their own word, and the run finishes on it", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Ship the invoice import"')
	app:frames(30)
	-- (What they are deciding on, in their own words, or the ledger's when they
	-- write none.)
	app:click("#panel-bot-info-task-decide-advance")
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("decide:workflow-tk7:advance:")
	-- The run moved on it: the task's stage is the terminal one and the
	-- decision part is gone with the wait it answered.
	expect((app:state("panel_bot_info_view") :: any).z1).to_be("task:tk7")
	expect(app:has("#panel-bot-info-task")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide")).to_be(false)
	-- (And the task is closed: `done` is the person's own word, so the card it
	-- was listed in no longer calls it active work.)
	expect(app:has('#panel-bot-info-task-card >> ~"Done"')).to_be(true)
	app:click('role:button "Back to the bot"')
	app:frames(30)
	expect(app:has('role:button "Open task Ship the invoice import"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("another round and left undecided are different words, not the same button twice", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Ship the invoice import"')
	app:frames(30)
	app:click("#panel-bot-info-task-decide-loop")
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("decide:workflow-tk7:loopBack:")
	expect(app:error()).to_be(nil)
end)

test("an uncertified confirm run has no decisions of its own to offer", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	-- (Walking the workflow at `review`: the merge proposal does not exist yet,
	-- so there is nothing for the person to decide.)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a reviewer's escalation is the person's to answer too, and escalate leaves it undecided", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	-- (The same three answers: the reviewer asked, it did not decide — so the
	-- question names that rather than saying it certified the work.)
	expect(app:has("#panel-bot-info-task-decide")).to_be(true)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"could not decide this proposal"')).to_be(true)
	expect(app:has('#panel-bot-info-task-certified >> ~"Escalated to you"')).to_be(true)
	expect(app:has('#panel-bot-info-task-certified >> ~"I cannot tell whether that is wanted"')).to_be(true)
	app:click("#panel-bot-info-task-decide-escalate")
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("decide:workflow-tk8:escalate:")
	-- (An `escalate` is not a move: the run stays at the proposal, and the
	-- question is still there for the person to answer later.)
	expect((app:state("panel_bot_info_view") :: any).z1).to_be("task:tk8")
	expect(app:error()).to_be(nil)
end)

-- (The day-2 state of "Leave undecided" (issue #341 review): the person's own
-- escalate stays on the run — it asks no move, so nothing spends it — and the
-- section is read again as theirs, not passed off as the reviewer's word.)
test("a person's own escalate is read back as theirs, not as the reviewer's certification", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	app:click("#panel-bot-info-task-decide-escalate")
	app:frames(30)
	-- (The reviewer's escalation is still its own, and the person's word is a
	-- second row — labelled as theirs, with what they wrote.)
	expect(app:has('#panel-bot-info-task-certified >> ~"Escalated to you"')).to_be(true)
	expect(app:has("#panel-bot-info-task-decided")).to_be(true)
	expect(app:has('#panel-bot-info-task-decided >> ~"You left it undecided"')).to_be(true)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"You left this undecided"')).to_be(true)
	-- (Re-opened from the bot's card: same rows, and no crash on the timestamp
	-- the fixture wrote — that was the other half of the review.)
	app:click('role:button "Back to the bot"')
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	expect(app:has("#panel-bot-info-task-decided")).to_be(true)
	expect(app:has('#panel-bot-info-task-decided >> ~"You left it undecided"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("an escalate the person already gave is still their word after a re-open, and Done still finishes", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	app:click("#panel-bot-info-task-decide-escalate")
	app:frames(30)
	app:click('role:button "Back to the bot"')
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	-- (Their earlier word does not take the decision away: the template still
	-- allows the move into `done`, so the buttons are the answer to it.)
	expect(app:has("#panel-bot-info-task-decide-advance")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide-loop")).to_be(true)
	app:click("#panel-bot-info-task-decide-advance")
	app:frames(30)
	expect(app:state("test_bot_pane_calls")).to_contain("decide:workflow-tk8:advance:")
	app:click('role:button "Back to the bot"')
	app:frames(30)
	expect(app:has('role:button "Open task Merge the ledger rewrite"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- (The other two words the ledger takes, read back the same way (issue #341
-- review): a person's `loopBack` was drawn as "You said it is done" and asked
-- back as "You left this undecided", which is only the escalation's wording. A
-- `loopBack` (or an `advance`) the engine could not take stays unspent on the
-- run, so this is the day-2 state of "Another round" — and with the loop cap
-- reached, the refusal's own words stand under it.)
test("a person's own loopBack is read back as theirs, and the engine's refusal as its own", function()
	local app = mount("bot_pane_fixture.luau")
	app:command("test.bot_pane_refused_loopBack")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	-- (The person's own word, under the label their word has — not "You said it
	-- is done", and not a question about leaving it undecided.)
	expect(app:has("#panel-bot-info-task-decided")).to_be(true)
	expect(app:has('#panel-bot-info-task-decided >> ~"You asked for another round"')).to_be(true)
	expect(app:has('#panel-bot-info-task-decided >> ~"You said it is done"')).to_be(false)
	expect(app:has('#panel-bot-info-task-decided >> ~"The person asked for another round."')).to_be(true)
	-- (The question follows their word: what they asked for stands or does not.)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"You asked for another round"')).to_be(true)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"You left this undecided"')).to_be(false)
	-- (What the engine could not do, in its own words, under that.)
	expect(app:has('#panel-bot-info-task-decide-why >> ~"review-fix` may be crossed at most 3 times"')).to_be(true)
	-- (And the answers are still theirs to give: the section did not disappear
	-- because the move was refused.)
	expect(app:has("#panel-bot-info-task-decide-advance")).to_be(true)
	expect(app:has("#panel-bot-info-task-decide-loop")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a person's own done the engine did not take is drawn as done, not as an open question", function()
	local app = mount("bot_pane_fixture.luau")
	app:command("test.bot_pane_refused_advance")
	app:resize(460, 900)
	app:frames(30)
	app:click('role:button "Open task Merge the ledger rewrite"')
	app:frames(30)
	-- (The same three-way read from the other end: an `advance` that stands is
	-- theirs, and the question asks whether it still does — not "you left this
	-- undecided", which is only an escalation's wording.)
	expect(app:has('#panel-bot-info-task-decided >> ~"You said it is done"')).to_be(true)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"You said it is done"')).to_be(true)
	expect(app:has('#panel-bot-info-task-decide-ask >> ~"You left this undecided"')).to_be(false)
	-- (And the refusal that kept it standing is the engine's, in its words.)
	expect(app:has('#panel-bot-info-task-decide-why >> ~"not mergeable"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

--- (A side chat's own composer draws the same deck (screens/chat/lane_tab):
-- issue #424's rule is about the composer the person is looking at. Its Stop
-- and its ask card must reach the host too, not just the chat page's --
-- #424's second review found the deck there drew a Stop that did nothing,
-- because only the chat page wired the two callbacks through.)
test("a task's thread in a side chat's composer stops and answers from its task's row", function()
	local app = mount("panel_context_fixture.luau")
	app:resize(1400, 900)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:command("context.side")
	app:command("context.task_asks")
	app:frames(30)
	-- (The side chat's own composer, its Tasks tab opened from its own pill:
	-- the one the person is looking at, not the chat page's behind it.)
	local lane = '#lane-tab1'
	-- (The deck's open tray is a state of the shell, so a test before this one
	-- may have left it open: open it only while its pill is there to press.)
	if app:has(lane .. ' >> role:button "Open Tasks"') then
		app:click(lane .. ' >> role:button "Open Tasks"')
	end
	app:frames(60)
	expect(app:has(lane .. ' >> #composer-task-thread-k80')).to_be(true)
	-- (What it asks: the card, with the command it would run.)
	expect(app:has(lane .. ' >> role:button "Allow once"')).to_be(true)
	expect(app:has(lane .. ' >> ~"cargo fuzz run parse80"')).to_be(true)
	app:click(lane .. ' >> role:button "Allow once"')
	app:frames(10)
	expect(app:state("calls")).to_contain("respond_child:k80:r80:once")
	-- (And its Stop reaches the host: the press is not a dead button.)
	expect(app:has(lane .. ' >> role:button "Stop the task\'s own thread"')).to_be(true)
	app:click(lane .. ' >> role:button "Stop the task\'s own thread"')
	app:frames(10)
	expect(app:state("calls")).to_contain("stop:k80")
	expect(app:error()).to_be(nil)
end)

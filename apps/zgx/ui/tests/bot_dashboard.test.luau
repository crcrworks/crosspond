-- The Bot Dashboard (issue #425, widget grid issue #678): a bot's row in
-- the sidebar opens `/bot/:id` — the bot's operational home, not a chat — and
-- its default home is an overview of widgets: KPI counts, the task Kanban and
-- the automation summary, editable in place (order, size, hidden/add, reset,
-- saved on Done) and kept per bot on this device. Its settings stay behind
-- the gear, and a bot's own dashboard.luau still takes the page as before.
--
-- On ui/shell_fixture.luau (`fixture.bot_chats`: Umi's row with "Wiki
-- articles" under it, beside Sora's; `fixture.bot_work`: Umi's threads, its
-- tasks in each state a column reads, and an automation).

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:frames(30)
	return app
end

local function dashboard(app: any): any
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	return app
end

test("a bot's row opens its Dashboard at /bot/:id, not a chat", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	-- (The route is the bot's, and the page is the Dashboard's own: no chat
	-- opened, no session chosen — the bot is the row, its chats are under it.)
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	expect(app:state("fixture_open_chat")).to_be("")
	expect(app:state("shell_selected")).to_be(nil)
	expect(app:has("#bot-dashboard")).to_be(true)
	expect(app:has('#bot-dashboard-head >> ~"Umi"')).to_be(true)
	-- (Its row is the one picked out in the tree, not a conversation's.)
	expect(app:has('#bot-branch-umi >> role:button "Umi"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Dashboard's KPI summary counts the bot's chats, and its chat cell opens the newest", function()
	local app = dashboard(open())
	-- (The overview counts the chats the person talks to Umi in, not as a
	-- list: lists belong to the sidebar and the screens themselves.)
	expect(app:has("#bot-dashboard-kpi-card")).to_be(true)
	expect(app:has("#bot-dashboard-kpi-chats")).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-umi")).to_be(false)
	expect(app:has('#bot-dashboard-conversations-card >> ~"Main conversation"')).to_be(false)
	local num = app:tree("#bot-dashboard-kpi-chats-num")
	expect(num:find("2", 1, true) ~= nil).to_be(true)
	local sub = app:tree("#bot-dashboard-kpi-chats-sub")
	expect(sub:find("Unread 2", 1, true) ~= nil).to_be(true)
	-- (A click opens the newest conversation, as the list's first row did.)
	app:click("#bot-dashboard-kpi-chats")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi")
	expect(app:state("shell_selected")).to_be("bot-umi")
	expect(app:state("shell_route_path")).to_be("/session/bot-umi")
	expect(app:error()).to_be(nil)
end)

test("there is no Background chat KPI: background inboxes are retired", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-kpi-background")).to_be(false)
	expect(app:has("#bot-dashboard-background-card")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("there is no main-conversation link: the KPI chat cell opens a conversation", function()
	local app = dashboard(open())
	-- (Issue #425's Phase 3 removes the role the link existed for: no chat is
	-- "the one" any more.)
	expect(app:has("#bot-dashboard-main-chat")).to_be(false)
	app:click("#bot-dashboard-kpi-chats")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi")
	expect(app:state("shell_selected")).to_be("bot-umi")
	expect(app:error()).to_be(nil)
end)

test("the `+` on the Dashboard makes one more conversation and opens it", function()
	local app = dashboard(open())
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("calls")).to_contain("new_bot_chat:umi")
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:error()).to_be(nil)
end)

test("the KPI summary counts the bot's active threads, and its cell opens the newest", function()
	local app = dashboard(open())
	-- (Two threads seeded: one running, one completed. Only the active one is
	-- counted — settled work is not "active" — and the cell opens it.)
	expect(app:has("#bot-dashboard-kpi-threads")).to_be(true)
	local num = app:tree("#bot-dashboard-kpi-threads-num")
	expect(num:find("1", 1, true) ~= nil).to_be(true)
	local sub = app:tree("#bot-dashboard-kpi-threads-sub")
	expect(sub:find("Working 1", 1, true) ~= nil).to_be(true)
	expect(app:has("#bot-dashboard-thread-t1")).to_be(false)
	app:click("#bot-dashboard-kpi-threads")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-t1")
	expect(app:error()).to_be(nil)
end)

test("the Task Kanban widget always shows five columns, and a card opens its detail", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-tasks-card")).to_be(true)
	expect(app:has("#bot-dashboard-board")).to_be(true)
	-- (The KPI summary counts the same tasks by state.)
	local task_num = app:tree("#bot-dashboard-kpi-tasks-num")
	expect(task_num:find("4", 1, true) ~= nil).to_be(true)
	local task_sub = app:tree("#bot-dashboard-kpi-tasks-sub")
	expect(task_sub:find("In progress 1", 1, true) ~= nil).to_be(true)
	expect(task_sub:find("Waiting on you 1", 1, true) ~= nil).to_be(true)
	-- (No list toggle on the Dashboard: the overview always reads as the five
	-- status columns, in the order work moves in.)
	expect(app:has("#bot-dashboard-tasks-view")).to_be(false)
	for _, column in { "open", "in_progress", "waiting_user", "done", "cancelled" } do
		expect(app:has(`#bot-dashboard-column-{column}`)).to_be(true)
	end
	expect(app:has("#bot-dashboard-column-open >> #bot-dashboard-card-k1")).to_be(true)
	expect(app:has("#bot-dashboard-column-in_progress >> #bot-dashboard-card-k2")).to_be(true)
	expect(app:has("#bot-dashboard-column-waiting_user >> #bot-dashboard-card-k3")).to_be(true)
	expect(app:has("#bot-dashboard-column-done >> #bot-dashboard-card-k4")).to_be(true)
	-- (A card is the task's, and a click opens its detail in the Dashboard.)
	app:click("#bot-dashboard-in_progress-task-k2")
	app:frames(30)
	expect(app:has("#bot-dashboard-task")).to_be(true)
	expect(app:has('#bot-dashboard-task >> ~"Read the wiki"')).to_be(true)
	expect(app:has("#bot-dashboard-task-criteria")).to_be(true)
	expect(app:has('#bot-dashboard-task >> ~"Every page is read"')).to_be(true)
	app:click("#bot-dashboard-task-back-label")
	app:frames(30)
	expect(app:has("#bot-dashboard-task")).to_be(false)
	expect(app:has("#bot-dashboard-board")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the default Dashboard is a responsive widget grid and folds to one column when narrow", function()
	local app = dashboard(open())
	local function box(target: string): any
		local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
		return { x = tonumber(x), y = tonumber(y), w = tonumber(w), h = tonumber(h) }
	end
	local kpi, tasks, automations = box("#bot-dashboard-widget-kpi"), box("#bot-dashboard-widget-tasks"), box("#bot-dashboard-widget-automations")
	-- (Wide: KPI and Tasks take the full six columns, Automations half.)
	expect(tasks.w > automations.w).to_be(true)
	expect(math.abs(kpi.w - tasks.w) < 4).to_be(true)
	-- (Narrow: every widget takes the single column, same width and x.)
	app:resize(640, 1000)
	app:frames(30)
	kpi, tasks, automations = box("#bot-dashboard-widget-kpi"), box("#bot-dashboard-widget-tasks"), box("#bot-dashboard-widget-automations")
	expect(math.abs(kpi.w - tasks.w) < 4).to_be(true)
	expect(math.abs(tasks.w - automations.w) < 4).to_be(true)
	expect(math.abs(kpi.x - tasks.x) < 4).to_be(true)
	expect(tasks.y > kpi.y).to_be(true)
	expect(automations.y > tasks.y).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the gear opens the bot's settings in the Dashboard, and Back returns", function()
	local app = dashboard(open())
	app:click("#bot-dashboard-gear")
	app:frames(30)
	expect(app:has("#bot-dashboard-settings")).to_be(true)
	-- (The pane's own groups, read from the bot's row: one implementation.)
	expect(app:has("#panel-bot-info-group-profile")).to_be(true)
	expect(app:has("#panel-bot-info-group-model")).to_be(true)
	expect(app:has("#bot-dashboard-kpi-card")).to_be(false)
	app:click("#bot-dashboard-back-label")
	app:frames(30)
	expect(app:has("#bot-dashboard-settings")).to_be(false)
	expect(app:has("#bot-dashboard-kpi-card")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Dashboard lists the bot's automations with their state", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-automations-card")).to_be(true)
	expect(app:has("#automation-a1")).to_be(true)
	expect(app:has('#automation-a1 >> ~"Read the nightly notes"')).to_be(true)
	local auto_num = app:tree("#bot-dashboard-kpi-automations-num")
	expect(auto_num:find("1", 1, true) ~= nil).to_be(true)
	local auto_sub = app:tree("#bot-dashboard-kpi-automations-sub")
	expect(auto_sub:find("Active 1", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a Dashboard automation due now says due now, never in now", function()
	local app = open()
	app:command("fixture.automation_due")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	expect(app:has('#automation-a2 >> ~"Next due now"')).to_be(true)
	expect(app:has('#automation-a3 >> ~"Next due now"')).to_be(true)
	local sub = app:tree("#bot-dashboard-kpi-automations-sub")
	expect(sub:find("Next due now", 1, true) ~= nil).to_be(true)
	expect(app:tree("#bot-dashboard")).never.to_contain("in now")
	expect(app:error()).to_be(nil)
end)

test("a bot with no conversation still reads its automations", function()
	local app = open()
	-- (Issue #425's Phase 3: `CreateBot` makes no chat and
	-- `OpenBotConversation` makes none on demand, so a bot's row may name no
	-- `conversation` at all. Its automations still read by the bot, not by the
	-- legacy chat.)
	app:command("fixture.bot_without_conversation")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	expect(app:state("fixture_automations_followed")).to_contain("umi:")
	expect(app:has("#bot-dashboard-automations-card")).to_be(true)
	expect(app:has("#automation-a9")).to_be(true)
	expect(app:has('#automation-a9 >> ~"Nightly without a chat"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot with no conversation still reads its skills from a chat it has", function()
	local app = open()
	-- (Issue #425's Phase 3, review round 2: the skills read needs a chat to
	-- target, and the settings used to hand it `bot.conversation` — the legacy
	-- field, empty for a bot made since Phase 3. It must resolve a chat the bot
	-- actually has.)
	app:command("fixture.bot_without_conversation")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	app:click("#bot-dashboard-gear")
	app:frames(30)
	expect(app:has("#bot-dashboard-settings")).to_be(true)
	expect(app:state("fixture_skills_target")).to_be("bot-umi")
	-- Groups start closed (issue #740): the skills chips are in Skills, opened.
	app:click("#panel-bot-info-group-skills")
	app:frames(30)
	expect(app:has('~"wiki-reading"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a legacy conversation with no kind is still a chat the bot has", function()
	local app = open()
	-- (A row written before `botChatKind`: its chat carries the bot's id and no
	-- kind, and the bot row names it. The skills read must find it — the same
	-- no-kind fallback the chat lists use — or Phase 3 breaks legacy bots.)
	app:command("fixture.bot_with_legacy_conversation")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	app:click("#bot-dashboard-gear")
	app:frames(30)
	expect(app:has("#bot-dashboard-settings")).to_be(true)
	expect(app:state("fixture_skills_target")).to_be("bot-umi")
	app:click("#panel-bot-info-group-skills")
	app:frames(30)
	expect(app:has('~"wiki-reading"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("another bot's row opens that bot's Dashboard, and the history steps back", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Sora"`)
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/sora")
	expect(app:has('#bot-dashboard-head >> ~"Sora"')).to_be(true)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	app:command("router.back")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/sora")
	expect(app:error()).to_be(nil)
end)

test("the Dashboard's own chat is not the composer's, and leaving it restores the chat", function()
	local app = dashboard(open())
	-- (No composer stands over a Dashboard: it is a page of its own, as a
	-- plugin's page is — the chat's frame is kept unseen under it, laid out at
	-- no height.)
	expect(app:has("#chat-composer")).to_be(true)
	local line = app:tree("#chat-composer"):match("^[^\n]+") or ""
	expect(line:find("x0 ", 1, true) ~= nil).to_be(true)
	app:command("shell.new_chat")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:has("#bot-dashboard")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("settings opened over the Dashboard leave it where it was, and back returns to it", function()
	local app = dashboard(open())
	app:command("shell.settings")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/general")
	-- (The Dashboard is held under settings as a chat is: back returns to the
	-- bot's own page, not to a new chat.)
	app:command("router.back")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	expect(app:has("#bot-dashboard")).to_be(true)
	expect(app:error()).to_be(nil)
end)

local LAUNCHED = "screens/shell/route.luau::shell_launch_opened"

-- The next launch of the shell, as `ui/shell_fixture.luau` opens it: where
-- the last one was left is what it starts on, before the bots (or the chats)
-- have come.
local function relaunch(): any
	local app: any = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(10)
	return app
end

test("a relaunch onto a Dashboard fills in as the bots arrive, not 'gone' for good", function()
	local first = dashboard(open())
	-- (A `/bot/:id` is a saved place now: the next launch starts on it before
	-- `WatchBots` has streamed the bots, so the row comes after the page.)
	expect(first:state("shell_last_route")).to_be("/bot/umi")
	first:set_state(LAUNCHED, false)

	local app = relaunch()
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	-- (Its bots arrive: the page is there, with the bot's own head and its
	-- conversations, and it was never left saying the bot is gone.)
	app:command("fixture.bot_chats")
	app:frames(60)
	expect(app:has('#shell-sidebar >> role:button "Umi"')).to_be(true)
	expect(app:has("#bot-dashboard")).to_be(true)
	expect(app:has('#bot-dashboard >> ~"This bot is gone"')).to_be(false)
	expect(app:has("#bot-dashboard-head")).to_be(true)
	expect(app:has('#bot-dashboard-head >> ~"Umi"')).to_be(true)
	expect(app:has("#bot-dashboard-kpi-card")).to_be(true)
	expect(app:has("#bot-dashboard-kpi-chats")).to_be(true)
	-- (And it stays right as more bots come and go.)
	app:command("fixture.new_bot")
	app:frames(30)
	expect(app:has("#bot-dashboard-kpi-card")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Dashboard's head follows the bot's row: a rename reaches it", function()
	local app = dashboard(open())
	expect(app:has('#bot-dashboard-head >> ~"Umi"')).to_be(true)
	-- (`RenameBot` moves the bot's row, as its row's menu asks: the Dashboard
	-- is built from that row, so it says the new name without leaving and
	-- coming back.)
	app:command("fixture.bot_renamed")
	app:frames(30)
	expect(app:state("calls")).to_contain("rename_bot:umi:Juno")
	expect(app:has('#shell-sidebar >> role:button "Juno"')).to_be(true)
	expect(app:has('#bot-dashboard-head >> ~"Juno"')).to_be(true)
	expect(app:has('#bot-dashboard-head >> ~"Umi"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the Dashboard's `+` keeps the sidebar's rule: one empty chat, however often it is pressed", function()
	local app = dashboard(open())
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:state("calls")).to_contain("new_bot_chat:umi")
	-- (Back to the Dashboard, and pressed again: the chat the first press made
	-- has nothing said in it yet, so it is opened rather than a second one
	-- made — issue #212, the same rule the sidebar's `+` keeps. The empty
	-- chat is hidden from the Conversations list meanwhile (issue #672).)
	app:command("router.back")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/bot/umi")
	local before = app:tree("#bot-dashboard-kpi-chats-num")
	expect(before:find("2", 1, true) ~= nil).to_be(true)
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	app:command("router.back")
	app:frames(30)
	app:command("fixture.bot_chat_used")
	app:frames(30)
	local after = app:tree("#bot-dashboard-kpi-chats-num")
	expect(after:find("3", 1, true) ~= nil).to_be(true)
	local n, at = 0, 1
	while true do
		local found = (app:state("calls") :: string):find("new_bot_chat:umi", at, true)
		if not found then
			break
		end
		n += 1
		at = found + 1
	end
	expect(n).to_be(1)
	local after_again = app:tree("#bot-dashboard-kpi-chats-num")
	expect(after_again:find("3", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Dashboard's `+` and the sidebar's make one chat between them", function()
	local app = dashboard(open())
	-- (An empty chat already made — by either surface — is what both open:
	-- one rule, `bot_sections.empty_chat`.)
	app:command("fixture.bot_empty_chat")
	app:frames(30)
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-empty")
	expect(app:state("calls") ~= nil and (app:state("calls") :: string):find("new_bot_chat", 1, true) ~= nil).to_be(false)
	app:command("router.back")
	app:frames(30)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-empty")
	expect(app:error()).to_be(nil)
end)

test("an empty chat a bot opened counts in Conversations, a person's empty one does not (issue #894)", function()
	local app = dashboard(open())
	local function chats_num(): any
		return app:tree("#bot-dashboard-kpi-chats-num")
	end
	-- (Umi's two chats, as the KPI counts them.)
	expect(chats_num():find("2", 1, true) ~= nil).to_be(true)
	-- (A bot opened this one (`new_bot_conversation`, `created_by_chat`
	-- stamped): `visible_chats_of` counts it even with nothing said in it
	-- yet, so the person can find the conversation the bot told them
	-- about — in Conversations and in the count alike.)
	app:command("fixture.bot_opened_empty_chat")
	app:frames(30)
	expect(chats_num():find("3", 1, true) ~= nil).to_be(true)
	-- (The person's own empty chat — made by `+`, no opener — still takes
	-- no row until its first message (issue #672): the count holds.)
	app:command("fixture.bot_empty_chat")
	app:frames(30)
	expect(chats_num():find("3", 1, true) ~= nil).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-umi-empty")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a `+` never reuses another device's empty chat (issue #605)", function()
	local app = open()
	-- (The Settings shape: one bot id on two devices. Umi's chats here are
	-- Umi's row's own, none of them empty; the only empty one is another
	-- device's, archived. `+` must make a new chat on this device instead
	-- of opening the foreign one.)
	app:command("fixture.bot_foreign_empty_chat")
	app:frames(30)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	expect(app:state("calls")).to_contain("new_bot_chat:umi")
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	-- (The Dashboard's `+` keeps the same rule: the chat just made, on this
	-- device, is the empty one it reopens — still not the foreign chat.)
	app:command("router.back")
	app:frames(30)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:error()).to_be(nil)
end)

test("the Dashboard's `+` does not reuse an archived empty chat, and makes a fresh one (issue #863)", function()
	local app = dashboard(open())
	-- (The sidebar's `+` and the Dashboard's share one reuse rule
	-- (`bot_sections.empty_chat`): an archived empty chat is not reused by
	-- either, so both make a new chat instead of reopening it.)
	app:command("fixture.bot_own_archived_empty_chat")
	app:frames(30)
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("calls")).to_contain("new_bot_chat:umi")
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	expect(app:error()).to_be(nil)
end)

test("another device's chat stays out of a Settings-shaped bot's lists (issue #618)", function()
	local app = open()
	-- (The Settings shape: one bot id on two devices. Umi's row is on "mac";
	-- this chat and its thread and task are on "box". Neither the sidebar
	-- branch nor the Dashboard's Conversations, threads or tasks — `scope_of`
	-- — may list them.)
	app:command("fixture.bot_foreign_chat")
	app:frames(30)
	expect(app:has("#bot-chat-bot-umi-foreign")).to_be(false)
	expect(app:has('~"Foreign device chat"')).to_be(false)
	local listed = table.concat((app:state("shell_sidebar_chats") :: any) or {}, ",")
	expect(listed).to_contain("bot-umi,bot-umi-2")
	expect(listed:find("bot-umi-foreign", 1, true)).to_be(nil)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	local num = app:tree("#bot-dashboard-kpi-chats-num")
	expect(num:find("2", 1, true) ~= nil).to_be(true)
	expect(app:has('#bot-dashboard-kpi-card >> ~"Foreign device chat"')).to_be(false)
	expect(app:has("#bot-dashboard-open-task-k-foreign")).to_be(false)
	expect(app:has('#bot-dashboard-board >> ~"Foreign task"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a legacy bot row with no device keeps reading its chats unscoped (issue #618)", function()
	local app = open()
	app:command("fixture.bot_foreign_chat")
	app:command("fixture.bot_legacy_row")
	app:frames(30)
	-- (A row whose device is empty predates the device scope: the old read
	-- stays, both in the sidebar branch and on the Dashboard.)
	expect(app:has("#bot-chat-bot-umi-foreign")).to_be(true)
	app:click(`{SIDE} >> role:button "Umi"`)
	app:frames(30)
	local num = app:tree("#bot-dashboard-kpi-chats-num")
	expect(num:find("3", 1, true) ~= nil).to_be(true)
	expect(app:has("#bot-dashboard-open-task-k-foreign")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("no chat leads the list by rule: the KPI chat cell opens the chat that moved last", function()
	local app = open()
	app:command("fixture.bot_chat_order")
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Umi"')
	app:frames(30)
	-- (Issue #425's Phase 3: the order is by when each chat last moved, the id
	-- as the tiebreak — nothing is pinned first for being "main".)
	app:click("#bot-dashboard-kpi-chats")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi")
	app:command("router.back")
	app:frames(30)
	app:command("fixture.bot_chat_order_moved")
	app:frames(30)
	app:click("#bot-dashboard-kpi-chats")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-1")
	expect(app:error()).to_be(nil)
end)

test("edit mode reorders, resizes, hides and re-adds widgets, and Done saves across relaunch", function()
	local app = dashboard(open())
	local function box(target: string): any
		local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
		return { x = tonumber(x), y = tonumber(y), w = tonumber(w), h = tonumber(h) }
	end
	-- (Normal display has no edit chrome; only the header's way in.)
	expect(app:has("#bot-dashboard-edit")).to_be(true)
	expect(app:has("#bot-dashboard-editbar")).to_be(false)
	expect(app:has("#bot-dashboard-widget-kpi-ctl")).to_be(false)
	expect(app:has("#bot-dashboard-widget-kpi-resize")).to_be(false)
	-- Enter editing: bar, palette toggle and per-widget controls appear.
	app:click("#bot-dashboard-edit")
	app:frames(30)
	expect(app:has("#bot-dashboard-editbar")).to_be(true)
	expect(app:has("#bot-dashboard-widget-kpi-ctl")).to_be(true)
	expect(app:has("#bot-dashboard-widget-kpi-resize")).to_be(true)
	-- Reorder by dragging Automations over Overview's left half: it goes first.
	app:drag("#bot-dashboard-widget-automations", "#bot-dashboard-widget-kpi")
	app:frames(30)
	expect(box("#bot-dashboard-widget-automations").y < box("#bot-dashboard-widget-kpi").y).to_be(true)
	-- Resize Tasks to half width: it narrows to Automations' span.
	local wide_tasks = box("#bot-dashboard-widget-tasks").w
	app:click("#bot-dashboard-widget-tasks-size-3")
	app:frames(30)
	local half_tasks = box("#bot-dashboard-widget-tasks").w
	expect(half_tasks < wide_tasks - 20).to_be(true)
	-- Hide Automations, then add it back from the palette.
	app:click("#bot-dashboard-widget-automations-hide")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-automations")).to_be(false)
	app:click("#bot-dashboard-widget-add")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-palette")).to_be(true)
	app:click("#bot-dashboard-widget-add-automations")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-automations")).to_be(true)
	-- Reset returns order, sizes and visibility to the defaults (not saved yet).
	app:click("#bot-dashboard-widget-reset")
	app:frames(30)
	expect(box("#bot-dashboard-widget-kpi").y < box("#bot-dashboard-widget-tasks").y).to_be(true)
	expect(math.abs(box("#bot-dashboard-widget-tasks").w - wide_tasks) < 4).to_be(true)
	-- Make one change and save it with Done: Tasks moves before Overview and
	-- Automations is hidden. Edit chrome goes away in normal display.
	app:click("#bot-dashboard-widget-tasks-up")
	app:frames(30)
	app:click("#bot-dashboard-widget-automations-hide")
	app:frames(30)
	app:click("#bot-dashboard-widget-done")
	app:frames(30)
	expect(app:has("#bot-dashboard-editbar")).to_be(false)
	expect(app:has("#bot-dashboard-widget-kpi-ctl")).to_be(false)
	expect(box("#bot-dashboard-widget-tasks").y < box("#bot-dashboard-widget-kpi").y).to_be(true)
	expect(app:has("#bot-dashboard-widget-automations")).to_be(false)
	-- A second mount is the next launch: the saved layout is still there.
	local again = dashboard(open())
	expect(again:has("#bot-dashboard-editbar")).to_be(false)
	expect(again:has("#bot-dashboard-widget-automations")).to_be(false)
	local ty = tonumber(again:tree("#bot-dashboard-widget-tasks"):match("^%s*@%d+[^\n]- [%-%d.]+,([%-%d.]+)"))
	local ky = tonumber(again:tree("#bot-dashboard-widget-kpi"):match("^%s*@%d+[^\n]- [%-%d.]+,([%-%d.]+)"))
	expect(ty < ky).to_be(true)
	expect(again:error()).to_be(nil)
end)

test("the Usage widget shows cache-read-excluded tokens, cached input and API-equivalent cost", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-usage-card")).to_be(true)
	expect(app:has("#bot-dashboard-usage-active-num")).to_be(true)
	local num = app:tree("#bot-dashboard-usage-active-num")
	expect(num:find("16.0k", 1, true) ~= nil).to_be(true)
	local total = app:tree("#bot-dashboard-usage-total")
	expect(total:find("Total processed 64.0k", 1, true) ~= nil).to_be(true)
	expect(total:find("Cached input 48.0k", 1, true) ~= nil).to_be(true)
	local cost = app:tree("#bot-dashboard-usage-cost")
	expect(cost:find("0.1234", 1, true) ~= nil).to_be(true)
	local card = app:tree("#bot-dashboard-usage-card")
	expect(card:find("USD API-equivalent estimate", 1, true) ~= nil).to_be(true)
	expect(cost:find("USD API-equivalent estimate", 1, true)).to_be(nil)
	-- (The period buttons are the widget's own range control.)
	expect(app:has("#bot-dashboard-usage-range-7")).to_be(true)
	expect(app:has("#bot-dashboard-usage-range-30")).to_be(true)
	expect(app:has("#bot-dashboard-usage-range-90")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Usage widget says No cost estimate when nothing could be priced", function()
	local app = dashboard(open())
	app:command("fixture.usage_unpriced")
	app:frames(30)
	local cost = app:tree("#bot-dashboard-usage-cost")
	expect(cost:find("No cost estimate", 1, true) ~= nil).to_be(true)
	local num = app:tree("#bot-dashboard-usage-active-num")
	expect(num:find("560", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("widget height caps keep long content in an inner scroll, and edit mode saves a taller cap across relaunch", function()
	local function box(app: any, target: string): any
		local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
		return { x = tonumber(x), y = tonumber(y), w = tonumber(w), h = tonumber(h) }
	end
	local function many(): any
		local app = open()
		app:command("fixture.bot_many_tasks")
		app:frames(30)
		return dashboard(app)
	end
	local app = many()
	-- (Each widget has its own inner scroll; with many done tasks the Tasks
	-- board stops at its default cap instead of stretching the Dashboard.)
	expect(app:has("#bot-dashboard-widget-kpi-scroll")).to_be(true)
	expect(app:has("#bot-dashboard-widget-tasks-scroll")).to_be(true)
	expect(app:has("#bot-dashboard-widget-automations-scroll")).to_be(true)
	local scroll = box(app, "#bot-dashboard-widget-tasks-scroll")
	expect(scroll.h <= 421).to_be(true)
	expect(scroll.h > 300).to_be(true)
	-- (The last done card starts past the visible part, and scrolling inside
	-- the widget brings it into view.)
	local bottom = box(app, "#bot-dashboard-card-k-done-16")
	expect(bottom.y > scroll.y + scroll.h).to_be(true)
	app:scroll("#bot-dashboard-widget-tasks-scroll", 2000)
	app:frames(30)
	local revealed = box(app, "#bot-dashboard-card-k-done-16")
	expect(revealed.y < bottom.y).to_be(true)
	expect(revealed.y < scroll.y + scroll.h).to_be(true)
	-- (Normal display has no height controls; edit mode has them.)
	expect(app:has("#bot-dashboard-widget-tasks-height-taller")).to_be(false)
	expect(app:has("#bot-dashboard-widget-tasks-height-shorter")).to_be(false)
	app:click("#bot-dashboard-edit")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-tasks-height-taller")).to_be(true)
	expect(app:has("#bot-dashboard-widget-tasks-height-shorter")).to_be(true)
	-- (Taller grows the cap; reset returns it to the default.)
	local before = box(app, "#bot-dashboard-widget-tasks-scroll").h
	app:click("#bot-dashboard-widget-tasks-height-taller")
	app:frames(30)
	local taller = box(app, "#bot-dashboard-widget-tasks-scroll").h
	expect(taller > before + 20).to_be(true)
	-- (The dashboard now holds the Usage widget too, so the taller Tasks widget
	-- can scroll the edit bar out of view; bring it back before Reset.)
	app:scroll("#bot-dashboard-widget-tasks-grip", -2000)
	app:frames(30)
	app:click("#bot-dashboard-widget-reset")
	app:frames(30)
	local reset_h = box(app, "#bot-dashboard-widget-tasks-scroll").h
	expect(math.abs(reset_h - 420) < 4).to_be(true)
	-- (Two steps taller, then Done saves it; the next launch reads it back.)
	app:click("#bot-dashboard-widget-tasks-height-taller")
	app:frames(30)
	app:click("#bot-dashboard-widget-tasks-height-taller")
	app:frames(30)
	local saved_h = box(app, "#bot-dashboard-widget-tasks-scroll").h
	expect(saved_h > reset_h + 60).to_be(true)
	-- (The taller widget moved the page's scroll; bring the edit bar back by
	-- wheeling over the widget's overlay rather than its inner scroll.)
	app:scroll("#bot-dashboard-widget-tasks-grip", -2000)
	app:frames(30)
	app:click("#bot-dashboard-widget-done")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-tasks-height-taller")).to_be(false)
	local again = many()
	local again_h = box(again, "#bot-dashboard-widget-tasks-scroll").h
	expect(math.abs(again_h - saved_h) < 4).to_be(true)
	expect(again:has("#bot-dashboard-widget-tasks-height-taller")).to_be(false)
	expect(again:error()).to_be(nil)
end)

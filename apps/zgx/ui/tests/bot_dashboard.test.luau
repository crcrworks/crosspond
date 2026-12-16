-- The Bot Dashboard (issue #425): a bot's row in the sidebar opens
-- `/bot/:id` — the bot's operational home, not a chat — and that page shows
-- its conversations (each openable, with a `+` that makes one more), the
-- threads it started, its tasks (as a list, or a Kanban board grouped by
-- status), its automations, and its settings. Phase 3 leaves it with no main
-- conversation to link to: its chats are the ones the person talks to it in,
-- read from each chat's own kind, and its background chat takes no row.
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

test("the Dashboard lists the bot's conversations, and each opens that chat", function()
	local app = dashboard(open())
	-- (Both chats the person talks to Umi in, newest first: the same rule the
	-- sidebar's branch reads them by. Neither is marked "main" — issue #425's
	-- Phase 3 removed the role — and the bot's background chat is not one.)
	expect(app:has("#bot-dashboard-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-umi-2")).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-inbox-umi")).to_be(false)
	expect(app:has('#bot-dashboard-conversations-card >> ~"Main conversation"')).to_be(false)
	expect(app:has('#bot-dashboard-chat-bot-umi-2 >> ~"2"')).to_be(true)
	-- (A click opens that chat's own route, and its row is picked out as any
	-- session's is.)
	app:click("#bot-dashboard-chat-bot-umi-2")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-2")
	expect(app:state("shell_selected")).to_be("bot-umi-2")
	expect(app:state("shell_route_path")).to_be("/session/bot-umi-2")
	expect(app:error()).to_be(nil)
end)

test("the background chat has its own way in, without becoming a conversation", function()
	local app = dashboard(open())
	-- (Issue #580: #425's Phase 3 keeps it out of the conversation list and the
	-- sidebar, but what the bot did there — automations, mail, mentions — must
	-- be reachable. A quiet card of its own is that way in.)
	expect(app:has("#bot-dashboard-background-card")).to_be(true)
	expect(app:has('#bot-dashboard-background >> ~"Background work"')).to_be(true)
	expect(app:has("#bot-dashboard-inbox-umi")).to_be(true)
	expect(app:has('#bot-dashboard-inbox-umi >> ~"Background"')).to_be(true)
	-- (Still not one of the person's conversations.)
	expect(app:has("#bot-dashboard-chat-bot-inbox-umi")).to_be(false)
	app:click("#bot-dashboard-inbox-umi")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-inbox-umi")
	expect(app:state("shell_route_path")).to_be("/session/bot-inbox-umi")
	expect(app:error()).to_be(nil)
end)

test("there is no main-conversation link: the chats are opened from their own rows", function()
	local app = dashboard(open())
	-- (Issue #425's Phase 3 removes the role the link existed for: a bot's
	-- work runs in its background chat, so no chat is "the one" any more.)
	expect(app:has("#bot-dashboard-main-chat")).to_be(false)
	app:click("#bot-dashboard-chat-bot-umi")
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

test("the Dashboard lists the threads the bot started, and a thread opens its chat", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-threads-card")).to_be(true)
	expect(app:has("#bot-dashboard-thread-t1")).to_be(true)
	expect(app:has("#bot-dashboard-thread-t2")).to_be(true)
	expect(app:has('#bot-dashboard-thread-t1 >> ~"Working"')).to_be(true)
	expect(app:has('#bot-dashboard-thread-t2 >> ~"Done"')).to_be(true)
	app:click("#bot-dashboard-thread-t1")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-t1")
	expect(app:error()).to_be(nil)
end)

test("the tasks are a list by default, each opening its detail in the Dashboard", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-tasks-card")).to_be(true)
	expect(app:has("#bot-dashboard-task-k1")).to_be(true)
	expect(app:has("#bot-dashboard-task-k3")).to_be(true)
	-- (The board is off until asked for: a list of rows, one per task.)
	expect(app:has("#bot-dashboard-board")).to_be(false)
	app:click("#bot-dashboard-task-k2")
	app:frames(30)
	-- (Its detail is the Dashboard's own page, not a popup: where it stands,
	-- its acceptance criteria, its threads, and the way back to the tasks.)
	expect(app:has("#bot-dashboard-task")).to_be(true)
	expect(app:has('#bot-dashboard-task >> ~"Read the wiki"')).to_be(true)
	expect(app:has("#bot-dashboard-task-criteria")).to_be(true)
	expect(app:has('#bot-dashboard-task >> ~"Every page is read"')).to_be(true)
	app:click("#bot-dashboard-task-back-label")
	app:frames(30)
	expect(app:has("#bot-dashboard-task")).to_be(false)
	expect(app:has("#bot-dashboard-tasks-card")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the board groups the bot's tasks by status, one column each", function()
	local app = dashboard(open())
	app:click("#bot-dashboard-tasks-view")
	app:frames(30)
	expect(app:has("#bot-dashboard-board")).to_be(true)
	-- (Written down, in flight, waiting on the person, and closed: the order
	-- work moves in, each column holding its own tasks and nothing else.)
	for _, column in { "open", "in_progress", "waiting_user", "done", "cancelled" } do
		expect(app:has(`#bot-dashboard-column-{column}`)).to_be(true)
	end
	expect(app:has("#bot-dashboard-column-open >> #bot-dashboard-card-k1")).to_be(true)
	expect(app:has("#bot-dashboard-column-in_progress >> #bot-dashboard-card-k2")).to_be(true)
	expect(app:has("#bot-dashboard-column-waiting_user >> #bot-dashboard-card-k3")).to_be(true)
	expect(app:has("#bot-dashboard-column-done >> #bot-dashboard-card-k4")).to_be(true)
	-- (A card is the task's, and a click still opens its detail.)
	app:click("#bot-dashboard-waiting_user-task-k3")
	app:frames(30)
	expect(app:has('#bot-dashboard-task >> ~"Answer the reviewer"')).to_be(true)
	-- (Back, and the shape chosen stands: a reload of the scripts keeps it,
	-- the board is a kept choice.)
	app:click("#bot-dashboard-task-back-label")
	app:frames(30)
	expect(app:has("#bot-dashboard-board")).to_be(true)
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
	expect(app:has("#bot-dashboard-conversations-card")).to_be(false)
	app:click("#bot-dashboard-back-label")
	app:frames(30)
	expect(app:has("#bot-dashboard-settings")).to_be(false)
	expect(app:has("#bot-dashboard-conversations-card")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the Dashboard lists the bot's automations with their state", function()
	local app = dashboard(open())
	expect(app:has("#bot-dashboard-automations-card")).to_be(true)
	expect(app:has("#automation-a1")).to_be(true)
	expect(app:has('#automation-a1 >> ~"Read the nightly notes"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot with no conversation still reads its automations", function()
	local app = open()
	-- (Issue #425's Phase 3: `CreateBot` makes no chat and
	-- `OpenBotConversation` makes none on demand, so a bot's row may name no
	-- `conversation` at all. Its automations still run — in its background
	-- chat — and the card has to read them by the bot, not by the legacy chat.)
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
	expect(app:has("#bot-dashboard-conversations-card")).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-umi-2")).to_be(true)
	-- (And it stays right as more bots come and go.)
	app:command("fixture.new_bot")
	app:frames(30)
	expect(app:has("#bot-dashboard-conversations-card")).to_be(true)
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
	expect(app:has("#bot-dashboard-chat-bot-umi-new-1")).to_be(false)
	app:click("#bot-dashboard-new-chat")
	app:frames(30)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-new-1")
	app:command("router.back")
	app:frames(30)
	app:command("fixture.bot_chat_used")
	app:frames(30)
	expect(app:has("#bot-dashboard-chat-bot-umi-new-1")).to_be(true)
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
	expect(app:has("#bot-dashboard-chat-bot-umi-new-2")).to_be(false)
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

test("a `+` still reuses this device's own archived empty chat (issue #605)", function()
	local app = open()
	app:command("fixture.bot_own_archived_empty_chat")
	app:frames(30)
	app:click("#bot-new-chat-umi")
	app:frames(30)
	-- (Pinned behavior: an empty chat on the bot row's own device is reused
	-- archived or not — only another device's chat is refused.)
	expect(app:state("fixture_open_chat")).to_be("bot-umi-own-archived-empty")
	expect(app:state("calls") ~= nil and (app:state("calls") :: string):find("new_bot_chat", 1, true) ~= nil).to_be(false)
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
	expect(app:has("#bot-dashboard-chat-bot-umi")).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-umi-2")).to_be(true)
	expect(app:has("#bot-dashboard-chat-bot-umi-foreign")).to_be(false)
	expect(app:has('#bot-dashboard-conversations-card >> ~"Foreign device chat"')).to_be(false)
	expect(app:has("#bot-dashboard-thread-t-foreign")).to_be(false)
	expect(app:has("#bot-dashboard-task-k-foreign")).to_be(false)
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
	expect(app:has("#bot-dashboard-chat-bot-umi-foreign")).to_be(true)
	expect(app:has("#bot-dashboard-thread-t-foreign")).to_be(true)
	expect(app:has("#bot-dashboard-task-k-foreign")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("no chat leads the list by rule: a chat that moved is the first row", function()
	local app = open()
	app:command("fixture.bot_chat_order")
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Umi"')
	app:frames(30)
	-- (Issue #425's Phase 3: the list is by when each chat last moved, the id
	-- as the tiebreak — nothing is pinned first for being "main".)
	local rows = app:tree("#bot-dashboard-conversations-card")
	local newest = rows:find('button "Open Q&A 6"', 1, true) or 0
	local oldest = rows:find('button "Open Q&A 2"', 1, true) or 0
	expect(newest > 0).to_be(true)
	expect(oldest > 0).to_be(true)
	expect(newest < oldest).to_be(true)
	app:command("fixture.bot_chat_order_moved")
	app:frames(30)
	rows = app:tree("#bot-dashboard-conversations-card")
	local moved = rows:find('button "Open Q&A 2"', 1, true) or 0
	local other = rows:find('button "Open Q&A 6"', 1, true) or 0
	expect(moved > 0).to_be(true)
	expect(moved < other).to_be(true)
	expect(app:error()).to_be(nil)
end)

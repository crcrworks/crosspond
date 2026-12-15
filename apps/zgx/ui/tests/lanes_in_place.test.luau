-- A session's lanes (screens/chat/lanes, ds/session_lanes) and their panel
-- tabs (screens/chat/lane_tab): the side chats newest first, the subagents
-- from the transcript's spawn chips (running first, the finished folded),
-- each opening a tab of its own (a side chat with a composer, a subagent to
-- read), and the shipping app's New side chat and Fork chat. On the page in
-- ui/lanes_fixture.luau. (Its panel's home lists the same lanes under the
-- same names, tests/panel_home.test.luau: the card's are named by
-- `#session-lanes`.)

local function open(): any
	local app = mount("lanes_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function calls(app: any): string
	return tostring(app:state("calls") or "")
end

-- A node's top in the window, by its kind and label.
local function top(app: any, what: string): number?
	for line in app:tree("#session-lanes"):gmatch("[^\n]+") do
		if line:find(what, 1, true) then
			return tonumber(line:match(" %-?%d+,(%-?%d+) "))
		end
	end
	return nil
end

test("side chats list newest first, subagents running first with the finished folded", function()
	local app = open()
	expect(app:has('#session-lanes >> "Side chats"')).to_be(true)
	local newer, older = top(app, 'button "Open side chat Looking at the tests"'), top(app, 'button "Open side chat New side chat"')
	expect(newer ~= nil and older ~= nil and newer < older).to_be(true)
	-- With side chats, New and Fork are the heading's buttons.
	expect(app:has('#session-lanes >> role:button "Fork chat"')).to_be(true)
	expect(app:has('#session-lanes >> "Subagents"')).to_be(true)
	expect(app:has('#session-lanes >> role:button \"Open subagent scan the repo"')).to_be(true)
	-- The finished one, folded.
	expect(app:has('#session-lanes >> role:button \"Open subagent read the docs"')).to_be(false)
	expect(app:has('role:button "Expand 1 finished subagents"')).to_be(true)
	app:click('role:button "Expand 1 finished subagents"')
	app:frames(20)
	expect(app:has('#session-lanes >> role:button \"Open subagent read the docs"')).to_be(true)
	expect(app:text("#subagent-count")).to_be("2")
end)

test("a subagent finishing folds into the finished, its row kept until then", function()
	local app = open()
	app:command("finish")
	app:frames(20)
	expect(app:has('#session-lanes >> role:button \"Open subagent scan the repo"')).to_be(false)
	expect(app:has('role:button "Expand 2 finished subagents"')).to_be(true)
end)

test("a side chat opens as a tab with its transcript and a composer of its own", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:side-a")
	expect(app:tree()).to_contain("This is side-a")
	expect(app:has(".side-chat-tab")).to_be(true)
	app:type('.side-chat-tab >> role:textbox', "hello there")
	app:key("Enter")
	app:frames(10)
	expect(calls(app)).to_contain("send:side-a:hello there")
	-- Opened again: the same tab.
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(20)
	local n = 0
	for _ in calls(app):gmatch("watch:side%-a") do
		n += 1
	end
	expect(n).to_be(1)
end)

test("a subagent opens as a tab to read, with no composer", function()
	local app = open()
	app:click('#session-lanes >> role:button \"Open subagent scan the repo"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--1")
	expect(app:tree()).to_contain("This is chat-1--sub--1")
	expect(app:has(".subagent-tab")).to_be(true)
	expect(app:has(".subagent-tab >> role:textbox")).to_be(false)
end)

test("a thread's lane opens its own desktop only while its machine runs", function()
	-- Issues #515/#518: a bot thread can start a GUI machine, but its lane had
	-- no way to its live Desktop view — opening Desktop in the parent
	-- conversation showed the parent's (or none). The lane's footer action
	-- opens the tab for the thread's chat, so the engine resolves that
	-- thread's task; and it exists only while that machine runs, because the
	-- viewer never starts one.
	local app = open()
	app:command("subbot_lane")
	app:frames(30)
	-- No machine: no action to press for one.
	expect(app:has("#lane-tab1 >> #thread-desktop-sub-rev")).to_be(false)
	-- A runtime being fetched for somebody else answers an opened pane with a
	-- machine-less `provisioning` placeholder, not a machine: this thread's
	-- action stays hidden through it (issue #518; found in review).
	app:command("thread_runtime_fetch")
	-- (Past a poll: the lane asks again and must still not offer it.)
	app:wait('"never shown, only waited past"', { timeout_ms = 3300 })
	expect(app:has("#lane-tab1 >> #thread-desktop-sub-rev")).to_be(false)
	app:command("thread_machine")
	expect(app:wait("#lane-tab1 >> #thread-desktop-sub-rev", { timeout_ms = 15000 })).to_be(true)
	app:click("#lane-tab1 >> #thread-desktop-sub-rev")
	app:frames(30)
	expect(app:has('role:tab "Desktop"')).to_be(true)
	expect(app:state("test_desktop_calls")).to_contain("open:sub-rev")
	expect(app:state("test_desktop_calls")).never.to_contain("open:chat-1")
	-- The lane's action opened one tab, for this thread's own chat.
	expect(app:count('#panel-strip >> role:tab "Desktop"')).to_be(1)
	-- Opened again from the lane: the same tab, not a second one (the reuse
	-- branch of `Panel.open_desktop`).
	app:click('#panel-strip >> role:tab "Review · review · the pond fix"')
	app:frames(10)
	app:click("#lane-tab1 >> #thread-desktop-sub-rev")
	app:frames(10)
	expect(app:count('#panel-strip >> role:tab "Desktop"')).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("a thread's connected machine draws in its own desktop tab", function()
	local app = open()
	app:command("subbot_lane")
	app:frames(30)
	app:command("thread_machine")
	expect(app:wait("#lane-tab1 >> #thread-desktop-sub-rev", { timeout_ms = 15000 })).to_be(true)
	app:click("#lane-tab1 >> #thread-desktop-sub-rev")
	app:frames(30)
	expect(app:state("test_desktop_calls")).to_contain("open:sub-rev")
	expect(app:state("test_desktop_calls")).never.to_contain("open:chat-1")
	expect(app:has('"Connected"')).to_be(true)
	expect(app:has('role:switch "Operate"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a collaboration thread in a lane names every member, never \"A bot\"", function()
	local app = open()
	app:command("collab_thread")
	app:frames(20)
	app:click('#session-lanes >> role:button "Open side chat Fix the pond parser"')
	app:frames(30)
	-- A member's answer arrives as an entry naming its speaker by id alone
	-- (chat.rs: the engine's `speakerBotId`, issue #159): the lane names it
	-- from the bot rows, as the chat page does. It read as "A bot" here.
	expect(app:has('.message-bot-speech >> "Bo"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(true)
	-- The invitation, Bo's answer, Ada's addressed turn and Ada's answer: four
	-- cards, one voice each.
	expect(app:count('.message-bot-speech')).to_be(4)
	expect(app:tree()).never.to_contain("A bot")
	expect(app:error()).to_be(nil)
end)

test("a lane of a thread running as a subbot names it, has a read-only footer and no composer", function()
	local app = open()
	app:command("subbot_lane")
	app:frames(30)
	-- The thread's own identity over its words (issue #385): the reviewer,
	-- never the bot whose thread it is.
	expect(app:has('.message-bot-speech >> "Ada\'s reviewer"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(false)
	expect(app:tree()).never.to_contain("A bot")
	expect(app:has(".subagent-tab >> role:textbox")).to_be(false)
	expect(app:has(".subagent-tab >> .thread-readonly-footer")).to_be(true)
	expect(app:has('.subagent-tab >> #thread-footer-access-sub-rev >> "Supervised"')).to_be(true)
	expect(app:has('.subagent-tab >> #thread-footer-location-sub-rev >> "Mac › atlas › main"')).to_be(true)
	expect(app:has('.subagent-tab >> #thread-footer-model-sub-rev >> "Opus 5.5"')).to_be(true)
	expect(app:has('.subagent-tab >> #thread-footer-model-sub-rev >> "High"')).to_be(true)
	expect(app:has('.subagent-tab >> #thread-footer-context-sub-rev')).to_be(true)
	-- The footer's details are display-only; its one action is Desktop
	-- (issues #515/#518), and it shows because this thread's machine runs.
	app:command("thread_machine")
	expect(app:wait('.subagent-tab >> #thread-desktop-sub-rev', { timeout_ms = 15000 })).to_be(true)
	expect(app:has('.subagent-tab >> role:button "Access"')).to_be(false)
	expect(app:has('.subagent-tab >> role:button "Branch"')).to_be(false)
	expect(app:has('.subagent-tab >> role:button "Model"')).to_be(false)
	expect(app:has('.subagent-tab >> role:slider')).to_be(false)
	expect(app:has('.subagent-tab >> role:switch')).to_be(false)
	expect(app:has('.subagent-tab >> #thread-footer-context-sub-rev >> role:button')).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- A node's box in the window, by a pattern on its line: { x, y, w, h }.
local function box(app: any, target: string): { number }?
	for line in app:tree(target):gmatch("[^\n]+") do
		local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
		if x then
			return { tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number }
		end
	end
	return nil
end

test("a thread's read-only footer keeps its own band: the conversation ends above it", function()
	-- (Issue #478: the footer was drawn over the conversation and over the
	-- jump-to-latest pill, both of which read straight through it. The
	-- transcript's viewport now ends at the footer's line, so nothing it
	-- draws can read through the footer, and the band above that line
	-- fades what scrolls toward it. Issue #586.)
	local app = open()
	app:command("subbot_lane")
	app:frames(30)
	app:command("thread_long")
	app:frames(40)
	local lane, footer = box(app, "#lane-tab1"), box(app, "#thread-footer-sub-rev")
	expect(lane).never.to_be_nil()
	expect(footer).never.to_be_nil()
	assert(lane and footer)
	-- Its band: the page's foot less the footer and the 8 under it.
	expect(footer[2] + footer[4] + 8).to_be(lane[2] + lane[4])
	-- The list's viewport ends at the footer's line: it clips what its rows
	-- draw, so no row is ever read through the footer.
	local list = box(app, "#transcript")
	expect(list).never.to_be_nil()
	assert(list)
	expect(list[2] + list[4]).to_be(footer[2])
	-- At its end, the conversation's last row rests above the footer: what
	-- the footer says is never read through the words it covers.
	local last = nil
	for line in app:tree("#transcript[1]"):gmatch("[^\n]+") do
		local _, y, _, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
		if y and line:find('article "', 1, true) then
			last = { tonumber(y) :: number, tonumber(h) :: number }
		end
	end
	expect(last).never.to_be_nil()
	assert(last)
	expect(last[1] + last[2] <= footer[2]).to_be(true)
	-- Scrolled up, the way back to the latest stands above the footer.
	app:scroll("#transcript", -600)
	app:frames(40)
	local pill = box(app, '.subagent-tab >> role:button "Jump to latest"')
	expect(pill).never.to_be_nil()
	assert(pill)
	expect(pill[2] + pill[4] <= footer[2]).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a thread lane's streaming working row stands above its read-only footer", function()
	-- (Issue #586: at the foot of a running thread the working row ("Puzzling…
	-- 51s") was drawn in the footer's own row and read through its words.
	-- The transcript's viewport now ends at the footer's line, so the row
	-- rests above it as the settled rows do.)
	local app = open()
	app:command("subbot_lane")
	app:frames(30)
	local many = {}
	for i = 1, 12 do
		table.insert(many, { id = `long{i}`, role = "assistant", text = `Row {i} of the thread, long enough to wrap around the lane's column and take two lines of its own.` })
	end
	table.insert(many, {
		id = "live",
		role = "assistant",
		text = "",
		streaming = true,
		started = os.time() - 51,
		tools = {
			{ id = "t1", kind = "read", verb = "Read", target = "input.js" },
			{ id = "t2", kind = "read", verb = "Read", target = "input.js" },
		},
	})
	app:set_state("chat.lane.tab1.messages", many)
	app:frames(40)
	local footer = box(app, "#thread-footer-sub-rev")
	expect(footer).never.to_be_nil()
	assert(footer)
	-- At its end, its tools and its working row are above the footer's top,
	-- not in its band.
	for _, target in { '.subagent-tab >> "input.js"[1]', '.subagent-tab >> "Working"' } do
		local at = box(app, target)
		expect(at).never.to_be_nil()
		assert(at)
		expect(at[2] + at[4] <= footer[2]).to_be(true)
	end
	-- Scrolled up from the running turn (the way back, beside the running
	-- dot): the viewport itself still ends at the footer's line, so no scroll
	-- position can draw a row behind the footer. (The lane's list ran to the
	-- lane's bottom before #586: the row read through the footer's words.)
	app:scroll("#transcript", -900)
	app:frames(40)
	local list = box(app, "#transcript")
	expect(list).never.to_be_nil()
	assert(list)
	expect(list[2] + list[4]).to_be(footer[2])
	local pill = box(app, '.subagent-tab >> role:button "Jump to latest"') or box(app, '.subagent-tab >> role:button "New reply"')
	expect(pill).never.to_be_nil()
	assert(pill)
	expect(pill[2] + pill[4] <= footer[2]).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a lane of a worker thread says worker, not the bot", function()
	local app = open()
	app:command("worker_lane")
	app:frames(30)
	-- A thread that names no other subbot runs its bot's `worker` (ADR 0046),
	-- and its lane says that — never the bot, whose name would read as the
	-- conversation itself speaking (issue #385).
	expect(app:has('.message-bot-speech >> "worker"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(false)
	expect(app:tree()).never.to_contain("A bot")
	expect(app:error()).to_be(nil)
end)

test("New side chat opens at once and is made by its first message, not before", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	expect(app:has(".side-chat-tab")).to_be(true)
	-- Nothing written, nothing watched yet.
	expect(calls(app)).never.to_contain("create:")
	expect(calls(app)).never.to_contain("watch:")
	app:type('.side-chat-tab >> role:textbox', "first words")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)")
	expect(made).never.to_be_nil()
	expect(calls(app)).to_contain(`send:{made}:first words:fresh`)
	expect(calls(app)).to_contain(`watch:{made}`)
end)

test("Fork chat opens a Forking… tab at once, then its chat", function()
	local app = open()
	app:command("fork_hold")
	app:click('#session-lanes >> role:button "Fork chat"')
	app:frames(30)
	expect(app:tree()).to_contain("Forking…")
	local id = calls(app):match("fork:chat%-1:([%w%-]+)")
	expect(id).never.to_be_nil()
	expect(calls(app)).never.to_contain("watch:")
	app:command("fork_settle")
	app:frames(30)
	expect(app:tree()).never.to_contain("Forking…")
	expect(calls(app)).to_contain(`watch:{id}`)
end)

test("a fork that fails says why in its tab, and Retry is the same fork again", function()
	local app = open()
	app:command("fork_fails")
	app:click('#session-lanes >> role:button "Fork chat"')
	app:frames(30)
	expect(app:tree()).to_contain("Couldn't fork this chat")
	expect(app:tree()).to_contain("Wait for a completed response before starting a side chat")
	local id = calls(app):match("fork:chat%-1:([%w%-]+)")
	app:command("fork_ok")
	app:click('role:button "Retry"')
	app:frames(30)
	local n = 0
	for _ in calls(app):gmatch(`fork:chat%-1:{id:gsub("%-", "%%-")}`) do
		n += 1
	end
	expect(n).to_be(2)
	expect(calls(app)).to_contain(`watch:{id}`)
end)

test("a finished subagent is read from its upload; a running one watched live", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open subagent scan the repo"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--1")
	expect(calls(app)).never.to_contain("watch:chat-1--sub--1:frozen")
	app:click('role:button "Expand 1 finished subagents"')
	app:frames(20)
	app:click('#session-lanes >> role:button "Open subagent read the docs"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--2:frozen")
end)

test("a spawn chip in the transcript opens its subagent's tab", function()
	local app = open()
	expect(app:has('#fixture-chips >> role:button "Open subagent scan the repo"')).to_be(true)
	app:click('#fixture-chips >> role:button "Open subagent scan the repo"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--1")
	expect(app:has(".subagent-tab")).to_be(true)
	-- Any other tool row opens as before (no lane).
	expect(app:has('#fixture-chips >> role:button "Open subagent a.rs"')).to_be(false)
end)

test("a long list shows 8, then the rest a page at a time", function()
	local app = open()
	app:command("many")
	app:frames(20)
	-- 12 side chats: 8 shown.
	expect(app:has('#session-lanes >> role:button "Open side chat Side 7"')).to_be(false)
	expect(app:has('#session-lanes >> role:button "Show 4 more"')).to_be(true)
	app:click('#session-lanes >> role:button "Show 4 more"')
	app:frames(20)
	expect(app:has('#session-lanes >> role:button "Open side chat Side 10"')).to_be(true)
	expect(app:has('#session-lanes >> role:button "Show 4 more"')).to_be(false)
end)

-- Where a node's top is in the window.
local function y_of(app: any, target: string): number?
	for line in app:tree(target):gmatch("[^\n]+") do
		local y = line:match(" %-?%d+,(%-?%d+) %d+x%d+")
		if y then
			return tonumber(y)
		end
	end
	return nil
end

test("a new side chat starts on its parent's agent and model, and its first message goes with them", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> role:button "Model" >> "Opus 5.5"')).to_be(true)
	app:type('.side-chat-tab >> role:textbox', "first words")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)")
	expect(made).never.to_be_nil()
	expect(calls(app)).to_contain(`send:{made}:first words:fresh`)
	expect(calls(app)).to_contain(`pick:{made}:claude-code/opus-5.5:claude-code:high`)
	expect(app:has('.side-chat-tab >> "Your message didn\'t send"')).to_be(false)
end)

test("a side chat's own model shows in its picker; a changed pick goes with its next message", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	-- (Its own: Codex's GPT-6.1, never its parent's.)
	expect(app:has('.side-chat-tab >> role:button "Model" >> "GPT-6.1"')).to_be(true)
	app:click('.side-chat-tab >> role:button "Model"')
	app:frames(30)
	-- (It lists the side chat's agent's models.)
	expect(app:has('role:option "GPT-6.1 mini"')).to_be(true)
	app:key("Escape")
	app:frames(10)
	-- Another picked (the picker's pick, kept by the chat).
	app:set_state("chat_lane_model_side-a", "codex/gpt-6.1-mini")
	app:frames(20)
	-- (Its label rolls in a letter at a time: read whole.)
	local label = {}
	for t in app:tree('.side-chat-tab >> role:button "Model"'):gmatch('text "([^"]*)"') do
		table.insert(label, t)
	end
	expect(table.concat(label)).to_be("GPT-6.1 mini")
	app:type('.side-chat-tab >> role:textbox', "again")
	app:key("Enter")
	app:frames(20)
	expect(calls(app)).to_contain("pick:side-a:codex/gpt-6.1-mini:codex:medium")
end)

test("a message that didn't go says so above the side chat's composer, never over it, and keeps its words", function()
	local app = open()
	app:command("send_fails")
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	app:type('.side-chat-tab >> role:textbox', "lost words")
	app:key("Enter")
	-- An alert of the composer's deck: in its pill, opened to read.
	local alerts = '.side-chat-tab >> role:button "Open Alerts"'
	-- The presence node exists on its first, transparent enter frame.
	-- Advance the test clock until it shows before trying to press it.
	local shown = false
	for _ = 1, 180 do -- At most the same three seconds, at 60 Hz.
		app:frames(1)
		if app:has(alerts) then
			local first = app:tree(alerts):match("[^\n]+") or ""
			if not first:find(" hidden", 1, true) then
				shown = true
				break
			end
		end
	end
	expect(shown).to_be(true)
	app:click(alerts)
	app:frames(30)
	expect(app:has('.side-chat-tab >> "Your message didn\'t send"')).to_be(true)
	-- Above the composer's box, not a toast over it.
	expect(calls(app)).never.to_contain("toast:")
	local said = y_of(app, '.side-chat-tab >> "Your message didn\'t send"') :: number
	local box = y_of(app, '.side-chat-tab >> role:textbox') :: number
	expect(said < box - 20).to_be(true)
	expect(app:text('.side-chat-tab >> role:textbox')).to_contain("lost words")
end)

-- The side chat composer's footer, read whole (labels roll in a letter at
-- a time).
local function footer_words(app: any): string
	local out = {}
	for t in app:tree(".side-chat-tab"):gmatch('text "([^"]*)"') do
		table.insert(out, t)
	end
	return table.concat(out)
end

test("a new side chat's footer is the chat page's: access, where it works, the model, all as its parent", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	-- The parent's access, and where it works as a picker (it isn't made yet).
	expect(app:has('.side-chat-tab >> role:button "Access"')).to_be(true)
	expect(footer_words(app)).to_contain("Supervised")
	expect(app:has('.side-chat-tab >> role:button "Branch"')).to_be(true)
	expect(footer_words(app)).to_contain("atlas")
	expect(footer_words(app)).to_contain("main")
	-- In the chat page's order: access, place, then the model.
	local function x(target: string): number
		return tonumber((app:tree(target):match(" (%-?%d+),%-?%d+ %d+x%d+"))) or -1
	end
	local a, b, m = x('.side-chat-tab >> role:button "Access"'), x('.side-chat-tab >> role:button "Branch"'), x('.side-chat-tab >> role:button "Model"')
	expect(a < b and b < m).to_be(true)
	-- Sent as it stands: made where its parent is (no place of its own), with
	-- the parent's access.
	app:type('.side-chat-tab >> role:textbox', "hi")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)") :: string
	expect(calls(app)).never.to_contain(`place:{made}`)
	expect(calls(app)).to_contain(`pick:{made}:claude-code/opus-5.5:claude-code:high:supervised`)
end)

test("a new side chat keeps its parent's existing worktree without a place override", function()
	local app = open()
	app:command("parent_in_worktree")
	app:frames(20)
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	expect(footer_words(app)).to_contain("feature")
	-- Rebuilding the tab must keep the inherited branch too.
	app:command("panel_home")
	app:frames(10)
	app:command("panel_back")
	app:frames(30)
	expect(footer_words(app)).to_contain("feature")
	app:type('.side-chat-tab >> role:textbox', "stay in this worktree")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)") :: string
	expect(made).never.to_be_nil()
	-- No explicit place: sessions.create inherits the parent's exact cwd.
	expect(calls(app)).never.to_contain(`place:{made}`)
	expect(calls(app)).to_contain(`send:{made}:stay in this worktree:fresh`)
	expect(calls(app)).never.to_contain(`pick:{made}:claude-code/opus-5.5:claude-code:high:supervised:worktree`)
end)

test("a side chat can explicitly leave its parent's worktree for the main checkout", function()
	local app = open()
	app:command("parent_in_worktree")
	app:frames(20)
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	local chat = ""
	for id, parent in ((app:state("chat_lanes_unsent") :: any) or {}) do
		if parent == "chat-1" then
			chat = id
		end
	end
	expect(chat).never.to_be("")
	app:set_state(`chat_lane_branch_{chat}`, "main")
	app:frames(20)
	app:type('.side-chat-tab >> role:textbox', "use main instead")
	app:key("Enter")
	app:frames(30)
	expect(calls(app)).to_contain(`place:{chat}:p1:d:main:/proj:`)
end)

test("a side chat's access and place picks stick per chat and go with its first message; then it's fixed", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	local chat = ""
	for key, v in ((app:state("chat_lanes_unsent") :: any) or {}) do
		if v == "chat-1" then
			chat = key
		end
	end
	expect(chat).never.to_be("")
	-- Picked: auto-accept edits, the other project, a new worktree off feature.
	app:set_state(`chat_lane_access_{chat}`, "edits")
	app:set_state(`chat_lane_project_{chat}`, "p2")
	app:frames(20)
	app:set_state(`chat_lane_checkout_{chat}`, "worktree")
	app:set_state(`chat_lane_branch_{chat}`, "feature")
	app:frames(20)
	expect(footer_words(app)).to_contain("Auto-accept edits")
	expect(footer_words(app)).to_contain("zephyr")
	-- Kept by the chat: its tab closed to the panel's home and back, the same.
	app:command("panel_home")
	app:frames(10)
	app:command("panel_back")
	app:frames(30)
	expect(footer_words(app)).to_contain("Auto-accept edits")
	expect(footer_words(app)).to_contain("zephyr")
	app:type('.side-chat-tab >> role:textbox', "over there")
	app:key("Enter")
	app:frames(30)
	expect(calls(app)).to_contain(`place:{chat}:p2:d:feature:/zephyr:`)
	expect(calls(app)).to_contain(`pick:{chat}:claude-code/opus-5.5:claude-code:high:edits:worktree`)
	-- Made: where it works is said, no longer picked.
	expect(app:has('.side-chat-tab >> role:button "Branch"')).to_be(false)
	expect(app:has('.side-chat-tab >> "Branch feature"')).to_be(true)
end)

test("a side chat that's made shows where it works, fixed, and its own access", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> role:button "Branch"')).to_be(false)
	expect(app:has('.side-chat-tab >> "Branch feature"')).to_be(true)
	expect(footer_words(app)).to_contain("Auto-accept edits")
	app:type('.side-chat-tab >> role:textbox', "next")
	app:key("Enter")
	app:frames(20)
	expect(calls(app)).to_contain("pick:side-a:codex/gpt-6.1:codex:medium:edits")
end)

test("a side chat's composer has the chat page's context ring, from its own numbers", function()
	local app = open()
	-- New, it has run nothing: no ring.
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> #composer-context')).to_be(false)
	-- One that has run: its ring ("Context used"), at the footer's end
	-- after the model, as the chat page's.
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> #composer-context')).to_be(true)
	expect(app:has('.side-chat-tab >> "Context used"')).to_be(true)
	local function x(target: string): number
		return tonumber((app:tree(target):match(" (%-?%d+),%-?%d+ %d+x%d+"))) or -1
	end
	expect(x('.side-chat-tab >> #composer-context') > x('.side-chat-tab >> role:button "Model"')).to_be(true)
end)

test("a side chat's tab has the sidebar's menu for its chat: rename, copy, archive, delete; no pin or move", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	app:set_state("test_menu_of", "side-a")
	app:command("tab_menu")
	local labels = tostring(app:state("test_menu_labels"))
	for _, item in { "Rename", "Copy", "Archive", "Delete…" } do
		expect(labels).to_contain(item)
	end
	expect(labels).never.to_contain("Pin")
	expect(labels).never.to_contain("Move to")
	app:set_state("test_menu_pick", "Archive")
	app:command("tab_menu_pick")
	app:frames(20)
	expect(calls(app)).to_contain("archive:side-a")
end)

test("a new side chat's tab, not made yet, has only the tab's own menu", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	local made = ""
	for key in ((app:state("chat_lanes_unsent") :: any) or {}) do
		made = key
	end
	app:set_state("test_menu_of", made)
	app:command("tab_menu")
	expect(tostring(app:state("test_menu_labels"))).to_be("")
end)

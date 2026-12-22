--!strict
-- A conversation's tasks, as a tab of the composer's deck (issue #162): the
-- work the conversation is achieving, listed beside the threads that run it.
-- The task first — what is being achieved — and the threads doing it under it,
-- each its own row, so both layers are visible at once and never collapsed
-- into one ambiguous row. The task is the primary row; its threads are quiet
-- ones beneath it.
--
-- A click on a task opens its detail in the right sidepane (`panel/bot_view`,
-- the pane's `ops`/`settings`/task view), opening the pane if it was shut. A
-- click on a thread opens its child chat, as the tray's rows and the archive's
-- do (`lanes.open`). A finished task is not listed: `tasks.active` lists only
-- what is still owed.
--
--   local bound = Bind { chat = <a chat id> }   -- the deck's `work` props
--
-- The tasks and threads are read again as the conversation moves
-- (`account/tasks`, `account/bot_threads`), never on a timer. What the deck
-- draws is `ds/composer_dock`'s `Work` rows: this module only says which they
-- are, how they read, and where a click goes.

local locale = require("@ds/locale")
local status = require("@ds/status")
-- (Its `Work` rows: what the deck draws, which this module only fills in.)
local dock = require("@ds/composer_dock")
local BotThreadsStore = require("@account/bot_threads")
local TasksStore = require("@account/tasks")
local BotView = require("@app/screens/panel/bot_view")
local PanelState = require("@app/screens/panel/state")
local lanes = require("@app/screens/chat/lanes")

local M = {}

-- The task's own state as the pane's glyphs read it: waiting on the person is
-- input, work in flight is working, written down but not begun is queued (a
-- still glyph, not the working ring).
local function task_kind(t: TasksStore.Task): status.Kind
	if t.status == "waitingUser" then
		return "input"
	elseif t.status == "inProgress" then
		return "working"
	end
	return "queued"
end

local function task_word(t: TasksStore.Task): string
	if t.status == "waitingUser" then
		return locale.s("ds.task_chip.status.waiting_user")
	elseif t.status == "inProgress" then
		return locale.s("ds.task_chip.status.in_progress")
	elseif t.status == "done" then
		return locale.s("ds.task_chip.status.done")
	elseif t.status == "cancelled" then
		return locale.s("ds.task_chip.status.cancelled")
	end
	return locale.s("ds.task_chip.status.open")
end

-- A thread's state as the pane's rows read it (screens/panel/bot_threads).
local function thread_kind(t: BotThreadsStore.Thread): status.Kind
	if t.status == "running" then
		return "working"
	elseif t.status == "awaitingInput" then
		return "input"
	elseif t.status == "failed" then
		return "failed"
	elseif t.status == "completed" then
		return "done"
	end
	return "waiting"
end

local function thread_word(t: BotThreadsStore.Thread): string
	if t.status == "running" then
		return locale.s("ds.status.working")
	elseif t.status == "awaitingInput" then
		return locale.s("ds.status.input_long")
	elseif t.status == "failed" then
		return locale.s("ds.status.failed")
	elseif t.status == "completed" then
		return locale.s("ds.status.done")
	elseif t.status == "cancelled" then
		return locale.s("chat.child_strip.cancelled")
	end
	return locale.s("chat.child_strip.queued")
end

-- Open a task's detail in the right sidepane, opening it if it was shut. The
-- view is kept per conversation, and also for the chat it is clicked from: a
-- thread's lane beside a pane has that pane keyed by its own chat (ADR 0029).
-- Whatever tab is in front of the pane — a lane's, a browser's, a terminal's,
-- the archive's, a plugin's — is stepped aside for it: the panel draws a tab
-- over the pane, so a task clicked with one in front would otherwise set a
-- view nobody sees. Stepped aside, not closed: the tab keeps its place and its
-- state, a click away, and the pane is what shows (issue #130).
local function open_task(chat: string, id: string)
	local conversation = TasksStore.conversation_of(chat) or chat
	BotView.show(chat, BotView.task(id))
	BotView.show(conversation, BotView.task(id))
	for _, key in { `chat:{chat}`, `chat:{conversation}` } do
		if PanelState.of(key).active ~= nil then
			PanelState.activate(key, nil)
		end
	end
	require("@app/screens/shell/view").set_files(true)
end

-- Open a thread's child chat, as the archive's rows do.
local function open_thread(session: string, child: string, title: string)
	lanes.open(session, { kind = "subagent", id = child, title = title, data = { parent = session } })
end

export type Props = {
	-- The chat shown (a lane's id, the session's): read as it draws, so a
	-- composer that stays as the route moves follows the conversation.
	chat: () -> string?,
	-- A held thread's Stop or answer did not reach its chat (said as the
	-- composer's own notice).
	failed: ((key: string) -> ())?,
}

-- What a composer hands the deck: the tasks still owed (newest first, each
-- with its threads), and where a task's or a thread's click goes. Stop and an
-- answer are the strip's own (it is the surface that draws what needs them),
-- so every composer that binds it gets them: the chat page's, a side chat's,
-- a split pane's, a template's.
export type Bound = {
	work: State<{ dock.Work }>,
	on_open_work: (id: string) -> (),
	on_open_thread: (chat: string, title: string) -> (),
	on_stop_thread: (chat: string) -> (),
	on_answer_thread: (chat: string, answer: string) -> (),
}

-- The conversation's tasks as the deck's rows. Called from the composer's
-- build, so a route moved keeps them on the chat shown.
function M.bind(props: Props): Bound
	-- The threads of a task, newest first: the row that says what each is
	-- doing. Every thread the task holds is a row, settled or not (issue #232:
	-- while a task is still owed its threads stay visible, and they leave with
	-- the task) -- the tray no longer draws them (issue #424), so dropping a
	-- settled one here would hide it from the deck altogether.
	--
	-- Each reads as the row the tray drew for it (`lanes.child_row`, the one
	-- reading both surfaces share): a live thread keeps its elapsed time, its
	-- Stop and the card that answers what it asks, which is why a task's
	-- cancelled-but-running thread can still be stopped.
	local function threads_of(t: TasksStore.Task): { dock.WorkThread }
		local rows = BotThreadsStore.of(t.chat)
		local out: { dock.WorkThread } = {}
		for i = #t.threads, 1, -1 do
			local held = t.threads[i]
			local row: BotThreadsStore.Thread? = nil
			for _, r in rows do
				if r.chat == held.chat then
					row = r
					break
				end
			end
			-- (A thread the thread read has not brought yet is still the task's
			-- work: the chat's own row says what it is doing.)
			local read = lanes.child_row(t.chat, held.chat)
			local live = read ~= nil and read.live == true
			local kind: status.Kind = "waiting"
			local title = locale.s("ds.task_chip.a_thread")
			local note = ""
			if read ~= nil then
				if read.title ~= nil and read.title ~= "" then
					title = read.title
				end
				if live then
					kind = if read.state == "input" or read.state == "approval" then "input" elseif read.state == "waiting" then "waiting" else "working"
					-- (Working is what the dot says; waiting or asking is what it
					-- doesn't.)
					if read.state == "input" or read.state == "approval" then
						note = locale.s("ds.status.input_long")
					elseif read.state == "waiting" then
						note = locale.s("ds.status.waiting")
					end
				elseif read.ended == "failed" then
					kind = "failed"
					note = locale.s("ds.status.failed")
				else
					kind = "done"
					note = locale.s("ds.status.done")
				end
			elseif row ~= nil then
				kind = thread_kind(row)
				title = if row.title ~= "" then row.title else title
				note = if row.status ~= "running" then thread_word(row) else ""
			end
			table.insert(out, {
				chat = held.chat,
				title = title,
				kind = kind,
				note = note,
				since = if live then read.since else nil,
				stops = if live then true else nil,
				ask = if live then read.ask else nil,
			})
		end
		return out
	end
	-- The tasks still owed, newest first, read again as the conversation's
	-- rows move (a thread starting, working, settling).
	local work = ui.computed(function(): { dock.Work }
		local chat = props.chat()
		local c = TasksStore.conversation_of(chat)
		if c == nil then
			return {}
		end
		TasksStore.follow(c, TasksStore.stamp(c))
		BotThreadsStore.follow(c, BotThreadsStore.stamp(c))
		local out: { dock.Work } = {}
		for _, t in TasksStore.active(c) do
			-- Where it stands: the workflow's stage when it walks one, else its
			-- status word.
			local stage = t.stage
			table.insert(out, {
				id = t.id,
				title = t.title,
				where = if stage ~= nil and stage ~= "" then stage else task_word(t),
				kind = task_kind(t),
				issue = t.issue,
				proposal = if t.run ~= nil and t.run.proposal ~= nil then t.run.proposal.url else nil,
				threads = threads_of(t),
				link_threads = TasksStore.link_threads(t),
			})
		end
		return out
	end)
	return {
		work = work,
		on_open_work = function(id: string)
			local c = props.chat()
			if c then
				open_task(c, id)
			end
		end,
		on_open_thread = function(chat: string, title: string)
			local c = TasksStore.conversation_of(props.chat())
			if c then
				open_thread(c, chat, title)
			end
		end,
		-- (A live thread's Stop, and the card that answers what it asks: the
		-- strip draws the thread, so the strip answers for it -- issue #424's
		-- review, where only one of the four composers that bind this was
		-- wired and the others drew a Stop that reached nothing.)
		on_stop_thread = function(chat: string)
			lanes.stop_child(chat, function()
				if props.failed then
					props.failed("chat.delegates.stop_failed")
				end
			end)
		end,
		on_answer_thread = function(chat: string, answer: string)
			local c = TasksStore.conversation_of(props.chat()) or props.chat()
			if c then
				lanes.answer_task(c, lanes.child_ref(chat), answer, function()
					if props.failed then
						props.failed("chat.delegates.failed")
					end
				end)
			end
		end,
	}
end

return M

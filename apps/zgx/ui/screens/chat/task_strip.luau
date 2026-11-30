--!strict
-- A conversation's tasks, as chips over the composer's pill (issue #117): the
-- task first — what work is being achieved — and the threads doing it after
-- it, each its own chip, so both layers are visible at once and never
-- collapsed into one ambiguous row. The task is the primary chip (the pill's
-- own fill and ink); its threads are quiet ones beside it.
--
-- A click on a task opens its detail in the right sidepane (`panel/bot_view`,
-- the pane's `ops`/`settings`/task view), opening the pane if it was shut. A
-- click on a thread opens its child chat, as the tray's rows and the archive's
-- do (`lanes.open`). A finished task is not a chip: `tasks.active` lists only
-- what is still owed.
--
--   Strip { chat = <a chat id> }
--
-- The tasks and threads are read again as the conversation moves
-- (`account/tasks`, `account/bot_threads`), never on a timer.

local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local BotThreadsStore = require("@account/bot_threads")
local TasksStore = require("@account/tasks")
local BotView = require("@app/screens/panel/bot_view")
local PanelState = require("@app/screens/panel/state")
local lanes = require("@app/screens/chat/lanes")

local M = {}

local CHIP_H = 26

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
-- over the pane, so a chip clicked with one in front would otherwise set a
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
}

function M.Strip(props: Props): Node
	local function conversation(): string?
		return TasksStore.conversation_of(props.chat())
	end
	-- The tasks still owed, newest first, read again as the conversation's
	-- rows move (a thread starting, working, settling).
	local active = ui.computed(function(): { TasksStore.Task }
		local c = conversation()
		if c == nil then
			return {}
		end
		TasksStore.follow(c, TasksStore.stamp(c))
		BotThreadsStore.follow(c, BotThreadsStore.stamp(c))
		return TasksStore.active(c)
	end)
	-- The open threads of a task, newest first: the row that says what each is
	-- doing (a thread the read has not brought yet is still the task's work).
	local function open_threads(t: TasksStore.Task): { { thread: BotThreadsStore.Thread?, chat: string, title: string } }
		local rows = BotThreadsStore.of(t.chat)
		local out = {}
		for i = #t.threads, 1, -1 do
			local held = t.threads[i]
			local row: BotThreadsStore.Thread? = nil
			for _, r in rows do
				if r.chat == held.chat then
					row = r
					break
				end
			end
			if row == nil or BotThreadsStore.is_open(row) then
				table.insert(out, { thread = row, chat = held.chat, title = if row then row.title else "" })
			end
		end
		return out
	end
	-- The task: its state's glyph, its title, and where it stands — the
	-- workflow's stage when it walks one, else its status. The primary chip:
	-- the composer's own chip fill and ink, so it reads as the work being
	-- achieved rather than as another running row.
	local function task_chip(t: TasksStore.Task): Node
		return ui.button {
			id = `composer-task-{t.id}`,
			class = "composer-task-chip",
			h = CHIP_H,
			shrink = 1,
			min_w = 0,
			px = "$space.2",
			gap = "$zeron.space.tight",
			items = "center",
			rounded = "$radius.full",
			bg = "$zeron.chip.bg",
			border = 1,
			border_color = "$border",
			color = "$text.primary",
			cursor = "pointer",
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = control.ring,
			label = locale.s("ds.task_chip.open", { title = t.title }),
			tooltip = t.title,
			on_click = function()
				local c = props.chat()
				if c then
					open_task(c, t.id)
				end
			end,
			ui.div { w = 14, h = 14, shrink = 0, items = "center", justify = "center", status.StatusIcon { kind = task_kind(t), size = 13 } },
			ui.text {
				t.title,
				min_w = 0,
				truncate = true,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				function(): string
					local stage = t.stage
					return if stage ~= nil and stage ~= "" then stage else task_word(t)
				end,
				shrink = 0,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		}
	end
	-- A thread doing the task's work: the secondary chip — no fill, quiet ink,
	-- its state's dot and its name (and the word where it is not simply
	-- working, which is what the dot already says).
	local function thread_chip(t: TasksStore.Task, held: { thread: BotThreadsStore.Thread?, chat: string, title: string }): Node
		local row = held.thread
		local title = if held.title ~= "" then held.title else locale.s("ds.task_chip.a_thread")
		return ui.button {
			id = `composer-task-thread-{held.chat}`,
			class = "composer-task-thread-chip",
			h = CHIP_H,
			shrink = 1,
			min_w = 0,
			px = "$space.2",
			gap = "$zeron.space.tight",
			items = "center",
			rounded = "$radius.full",
			bg = "#00000000",
			color = "$text.tertiary",
			cursor = "pointer",
			hover = { bg = "$hover", color = "$text.secondary" },
			active = { bg = "$pressed", color = "$text.secondary" },
			focus = control.ring,
			label = locale.s("ds.task_chip.open_thread", { title = title }),
			tooltip = title,
			on_click = function()
				open_thread(t.chat, held.chat, title)
			end,
			ui.div {
				w = 10,
				h = 10,
				shrink = 0,
				items = "center",
				justify = "center",
				status.StatusDot { kind = if row then thread_kind(row) else "waiting", size = 7 },
			},
			ui.text {
				title,
				min_w = 0,
				truncate = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
			ui.show(function(): boolean
				return row ~= nil and row.status ~= "running"
			end, ui.text {
				function(): string
					return if row then thread_word(row) else ""
				end,
				shrink = 0,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			}),
		}
	end
	return ui.show(function(): boolean
		return #active:get() > 0
	end, ui.row {
		id = "composer-tasks",
		class = "composer-tasks",
		w_full = true,
		px = "$space.2",
		py = "$space.1",
		gap = "$zeron.space.tight",
		items = "center",
		flex_wrap = true,
		role = "toolbar",
		label = locale.t("ds.task_chip.strip"),
		ui.each(active, function(t: TasksStore.Task, _: number): Node
			local held = ui.computed(function(): any
				return open_threads(t)
			end)
			local children: { Node } = { task_chip(t) }
			for _, h in held:get() do
				table.insert(children, thread_chip(t, h))
			end
			return ui.row {
				w_full = true,
				gap = "$zeron.space.tight",
				items = "center",
				flex_wrap = true,
				table.unpack(children),
			}
		end, {
			key = function(t: TasksStore.Task): string
				return t.id
			end,
		}),
	})
end

return M

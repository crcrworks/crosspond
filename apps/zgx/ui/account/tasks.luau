-- A bot conversation's tasks, as the engine's ledger has them (`ListTasks`:
-- crates/engine/src/rpc/tasks.rs, ADR 0022), kept here for what shows them:
-- the Tasks tab of the composer's deck above the pill, and the bot's pane
-- (its Tasks section and one task's detail, issues #117 and #162).
--
--   tasks.follow(chat, stamp)   read them once now, and again whenever
--                               `stamp` changes (a thread moving, a status
--                               moving): the engine has no stream for tasks,
--                               and a timer would be the polling this UI
--                               doesn't do
--   tasks.of(chat)              every task the conversation holds, newest
--                               first, settled ones too (a read)
--   tasks.active(chat)          the ones still owed (`open`, `inProgress`,
--                               `waitingUser`), newest first: what the
--                               composer's Tasks tab and the pane's Tasks
--                               section list
--   tasks.get(chat, id)         one, or nil
--   tasks.seed(chat, list)      what a fixture (or a gallery page) is given:
--                               a seeded conversation reads nothing more
--
-- A task is `{ id, bot, chat, title, status, open, workflow?, stage?,
-- criteria, threads, created, updated, closed? }` (`chat`: the bot's
-- conversation it belongs to; `threads`: `{ id, chat, added }` — the engine's
-- thread and the child chat it is; `stage`: a workflow task's stage, else
-- nil). `criteria` is the acceptance criteria frozen with the task.

local sessions = require("@account/sessions")
local threads = require("@account/bot_threads")

local M = {}

export type Thread = {
	id: string,
	chat: string,
	added: number,
}

export type Task = {
	id: string,
	bot: string,
	chat: string,
	title: string,
	status: string,
	open: boolean,
	workflow: string?,
	stage: string?,
	criteria: { string },
	threads: { Thread },
	created: number,
	updated: number,
	closed: number?,
}

local tasks = ui.state("tasks", {} :: { [string]: { Task } })
-- The stamp each conversation's tasks were last read (or asked for) at: a
-- plain table, since nothing drawn reads it (the rows published do).
local asked: { [string]: string } = {}

-- Whether a task is still owed: its status has not closed it.
function M.is_open(t: Task): boolean
	return t.status ~= "done" and t.status ~= "cancelled"
end

-- Every task, newest first.
function M.of(chat: string?): { Task }
	if chat == nil then
		return {}
	end
	return tasks:get()[chat] or {}
end

-- The ones still owed, newest first: what the composer's Tasks tab and the
-- pane's Tasks section list. (A finished task keeps its row; it is not active
-- work.)
function M.active(chat: string?): { Task }
	local out = {}
	for _, t in M.of(chat) do
		if M.is_open(t) then
			table.insert(out, t)
		end
	end
	return out
end

function M.get(chat: string?, id: string?): Task?
	if chat == nil or id == nil then
		return nil
	end
	for _, t in M.of(chat) do
		if t.id == id then
			return t
		end
	end
	return nil
end

-- The tasks of `chat`, written as the engine would list them, for a fixture
-- (or a gallery page) with no engine behind it.
function M.seed(chat: string, list: { Task })
	local stamped: { Task } = {}
	for _, t in ipairs(list) do
		table.insert(stamped, t)
	end
	-- (Newest first, as a read keeps them: `of` and the pane read it so.)
	table.sort(stamped, function(a: Task, b: Task): boolean
		return a.created > b.created
	end)
	tasks:set_key(chat, stamped)
	asked[chat] = M.stamp(chat)
end

-- Read `chat`'s tasks (once per `stamp`), and keep what comes back.
function M.follow(chat: string?, stamp: string)
	if chat == nil or chat == "" then
		return
	end
	if asked[chat] == stamp then
		return
	end
	asked[chat] = stamp
	-- (A host without the action — a fixture's, a test's — reads nothing: the
	-- tab and the section stay empty rather than the page failing.)
	local ok, promise = pcall(ui.call, "sessions.tasks", { chat = chat })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local list: { Task } = {}
		if type(answer) == "table" and type(answer.tasks) == "table" then
			for _, t in answer.tasks do
				table.insert(list, t)
			end
		end
		table.sort(list, function(a: Task, b: Task): boolean
			return a.created > b.created
		end)
		tasks:set_key(chat, list)
	end, function()
		-- (A read that failed reads again when the conversation moves next:
		-- what was already shown is not lost.)
		if asked[chat] == stamp then
			asked[chat] = ""
		end
	end)
end

-- The stamp a conversation's tasks are read at: its own row and its children's
-- as the sidebar has them — a task's thread starting, working or settling
-- moves one — and the last turn its agent finished. A bot's `update_task`
-- lands inside a turn, so a turn ending reads the list again even where no
-- row's second moved (issue #124: a chip that went stale at a task's end).
function M.stamp(chat: string?): string
	local mark = threads.stamp(chat)
	if chat == nil or chat == "" then
		return mark
	end
	local turn = ""
	for _, c in sessions.now:get().chats or {} do
		if c.id == chat then
			turn = c.turn or ""
		end
	end
	return `{mark}|{turn}`
end

-- The conversation a chat's tasks belong to: a bot's own conversation is its
-- own, and a thread it started answers with its parent's (`parent` on a
-- child's row, ADR 0009 — the task's own `parentChatId`; a child chat is a
-- child row, `children` in `sessions.now`). A chat the list has not brought yet
-- (a side chat just opened) holds its own.
function M.conversation_of(chat: string?): string?
	if chat == nil or chat == "" then
		return nil
	end
	local now = sessions.now:get()
	for _, c in now.chats or {} do
		if c.id == chat then
			local parent = (c :: any).parent
			if type(parent) == "string" and parent ~= "" then
				return parent
			end
			return chat
		end
	end
	-- (A thread's chat: the conversation that started it.)
	for _, list in now.children or {} do
		for _, c in list do
			if c.id == chat then
				return c.parent
			end
		end
	end
	return chat
end

return M

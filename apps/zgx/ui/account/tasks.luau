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
-- A task is `{ id, bot, chat, title, status, open, workflow?, stage?, run?,
-- issue?, criteria, threads, created, updated, closed? }` (`chat`: the bot's
-- conversation it belongs to; `threads`: `{ id, chat, added }` — the engine's
-- thread and the child chat it is; `issue`: `{ url, number }` — the GitHub
-- issue linked to the task, when one is (issue #861); `stage`: a workflow
-- task's stage, else nil; `run`: the workflow run the task walks, else nil —
-- where it stands, who says done, and what the last judgment on its stage was).
-- `criteria` is the acceptance criteria frozen with the task.
--
-- The run is what the pane reads to ask the person for their word (issue
-- #341, ADR 0058): a `confirm` workflow's merge proposal is certified by its
-- reviewer and finished by nobody until the person decides, and `decide` is
-- how the app records that decision (`RecordWorkflowVerdict` as
-- `judge: "person"`).
--
--   tasks.decide(run, verdict, reason, chat?)
--                               the person's own judgment of the stage a run is
--                               in: `advance` finishes the task, `loopBack`
--                               asks the work for another round, `escalate`
--                               leaves it undecided; `chat` names the
--                               conversation whose device hosts the run

local sessions = require("@account/sessions")
local threads = require("@account/bot_threads")

local M = {}

export type Thread = {
	id: string,
	chat: string,
	added: number,
}

export type RunThread = {
	role: string,
	chatId: string,
}

export type RunStep = {
	from: string?,
	to: string,
}

export type RunPath = {
	name: string,
	entry: string?,
	stages: { string }?,
}

export type RunTransition = {
	from: string,
	to: string,
	on: string?,
	outcome: string?,
	path: string?,
}

export type RunTemplate = {
	id: string?,
	title: string?,
	entry: string?,
	terminal: string?,
	stages: { string }?,
	paths: { RunPath }?,
	transitions: { RunTransition }?,
}

export type Run = {
	id: string,
	chatId: string?,
	threads: { RunThread }?,
	-- (Where the run walks: its named route, the stages it has crossed, and the
	-- template frozen with the run — what the task detail's graph draws.)
	path: string?,
	history: { RunStep }?,
	template: RunTemplate?,
	stage: string,
	summary: string,
	-- (Whether the run reached its terminal stage: a finished run keeps its
	-- graph in the detail, but has no decision to offer.)
	finished: boolean?,
	-- Who says done (ADR 0058): `confirm` waits for the person's own verdict
	-- before the run enters `terminal`, `auto` takes the reviewer's.
	mergeMode: string,
	terminal: string,
	nextStages: { string },
	-- The words this stage's template lets the person give (issue #341
	-- review): an `advance` the template takes into its terminal stage, a
	-- `loopBack` it declares, and always leaving the run undecided.
	decisions: { advance: boolean, loopBack: boolean, escalate: boolean },
	-- The reviewer's own judgment on the stage the run is in, while no move has
	-- spent it: its certification of the proposal, or the question it
	-- escalated.
	certification: Verdict?,
	-- The person's own last word on the stage, while no move has spent it:
	-- what a `confirm` run already holds from them (an `escalate` left
	-- undecided, say), so it is never shown as the reviewer's.
	decision: Verdict?,
	-- What the engine could not do and left on the run, when the step it waits
	-- for is one only a person can take.
	attention: Attention?,
	-- The last forge write that landed a pull request: what the person opens
	-- before deciding.
	proposal: Proposal?,
}

export type Verdict = {
	id: string,
	verdict: string,
	-- (Issue #419: the named outcome a judged stage's verdict used, when its
	-- contract lists `outcomes` — the word the template's route took.)
	outcome: string?,
	reason: string,
	judge: string,
	-- (The person's own word: a verdict written from no thread at all.)
	person: boolean,
	at: number,
}

export type Attention = { stage: string, reason: string, at: number }

export type Proposal = { url: string, step: string, detail: string }

export type Issue = { url: string, number: number }

export type Task = {
	id: string,
	bot: string,
	chat: string,
	title: string,
	status: string,
	open: boolean,
	workflow: string?,
	stage: string?,
	run: Run?,
	issue: Issue?,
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

-- The chats a closed task (done or cancelled) holds, as a set keyed by chat
-- id: the sidebar reads it so a closed task's thread does not raise its pending
-- request on the conversation above it (issue #1041).
function M.closed_threads(): { [string]: boolean }
	local out: { [string]: boolean } = {}
	for _, list in tasks:get() do
		for _, t in list do
			if not M.is_open(t) then
				for _, row in t.threads or {} do
					if type(row.chat) == "string" then
						out[row.chat] = true
					end
				end
			end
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

-- The task that holds a thread chat, when one does (issue #861): its PRs
-- and issue are shown on the task, not repeated on the thread's own row.
function M.owner_of_thread(chat: string?): Task?
	if chat == nil or chat == "" then
		return nil
	end
	for _, list in tasks:get() do
		for _, t in list do
			for _, held in t.threads or {} do
				if held.chat == chat then
					return t
				end
			end
		end
	end
	return nil
end

-- Whether a thread chat belongs to a task: the thread's own PR chip is then
-- left to the task row (the fallback is for a loose single thread).
function M.holds_thread(chat: string?): boolean
	return M.owner_of_thread(chat) ~= nil
end

-- The task's work thread chats whose pull requests belong on its links
-- (issue #950): a workflow run's decision threads (reviewer/decision) are
-- excluded, while work threads — including ones the run does not list, like
-- a fan-out or a plain task's — stay.
function M.link_threads(t: Task): { string }
	local decision: { [string]: boolean } = {}
	local run = t.run
	if run ~= nil and type(run.threads) == "table" then
		for _, thread in ipairs(run.threads) do
			local chat = thread.chatId
			if type(chat) == "string" and chat ~= "" and chat ~= run.chatId then
				decision[chat] = true
			end
		end
	end
	local chats: { string } = {}
	for _, row in t.threads or {} do
		if not decision[row.chat] then
			table.insert(chats, row.chat)
		end
	end
	return chats
end

-- What a task's GitHub links (issue + aggregated PRs) need, as a plain snapshot
-- for the `zeron.task.links` slot: its linked issue, its work thread chat ids
-- and the workflow's published pull request URL, when one exists (issue #861).
function M.links(t: Task): any
	return {
		id = t.id,
		issue = t.issue,
		proposal = if t.run ~= nil and t.run.proposal ~= nil then t.run.proposal.url else nil,
		threads = M.link_threads(t),
	}
end

-- The person's own word on what a task's run is waiting for (issue #341,
-- ADR 0058): `RecordWorkflowVerdict` over the app's own connection, which the
-- engine records as `judge: "person"` — the identity its `confirm` gate asks
-- for, and the only one that finishes a `confirm` task. `reason` is what the
-- ledger keeps as the person's words about it.
function M.decide(run: string, verdict: string, reason: string, chat: string?): any
	return ui.call("sessions.workflow_verdict", { run = run, verdict = verdict, reason = reason, chat = chat })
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
	M.read(chat)
end

-- Read `chat`'s tasks now, whatever the stamp says: what a decision asks for
-- once the engine has moved the run on the person's verdict (issue #341).
function M.refresh(chat: string?)
	M.read(chat)
end

-- The read itself: the tasks the conversation holds, newest first.
function M.read(chat: string?)
	if chat == nil or chat == "" then
		return
	end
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
		if asked[chat] == M.stamp(chat) then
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

-- Backstage coordination in a bot's conversation (issue #57): a thread's
-- result, Crosspond's wake of settled children, an automation firing, a promise
-- come due — routine machine traffic that is the machinery's, never the bot
-- speaking to the person. (Mail from another bot is not here: it is that bot's
-- own speech, drawn as their speaker card by default — issue #112.)
--
-- One compact row says who or what produced it and when, with the summary
-- that names it (the thread's title, the automation). A thread that finished is
-- read in its own chat, through the row's `Open thread` action: what Crosspond
-- woke the bot with — its own prompt around the child's result — is never
-- unfolded here (issue #434). The machinery whose body a person does read (a
-- decline's reason, a bot's open question) keeps its details a click away.
--
-- What needs the person is never folded away unseen (issue #57): a row marked
-- `attention` — a message that did not land, a thread that failed, a child
-- asking something — starts open, in the warning ink, saying so.
--
-- A run of one producer's events arrives as one row (`chat.rs`
-- `coalesce_backstage`): its newest event's words and time, a count, and
-- every event under it once opened.
--
-- The fields are the engine's, never read from the words (`chat.rs`
-- `message_in`): `notice = { kind, about?, chat?, to?, name?, tasks?, open? }`,
-- `detail`, `attention`, `events`.
--
--   Backstage { m, open_thread }

local Icon = require("@self/icon")
local FoldButton = require("@self/fold_button")
local locale = require("@self/locale")

local M = {}

-- The row's height as a list first estimates it, before it is measured.
M.HEIGHT = 28

export type Task = { id: string?, title: string?, chat: string?, status: string? }
export type Notice = {
	kind: string,
	about: string?,
	-- The thread a finished result reports on: its child chat, which the row's
	-- action opens (`chat.rs` reads it off the result block the engine wrote).
	chat: string?,
	to: string?,
	name: string?,
	tasks: { Task }?,
	open: number?,
	-- A bot that was asked and declined to answer (issue #79), and one that
	-- declined a collaboration's invitation (issue #159).
	from: string?,
	-- A collaboration thread that paused after its turn budget (issue #159).
	thread: string?,
	-- A question this conversation's bot asked and is still waiting on
	-- (issue #79): the question in one line, and how long it has waited.
	subject: string?,
	waiting: string?,
}
export type Message = {
	id: string,
	role: string?,
	text: string?,
	at: string?,
	notice: Notice?,
	detail: string?,
	attention: boolean?,
	events: { Message }?,
}

-- What the reader opened, by row id: one map, not a state a row. (A row that
-- needs the person opens by itself until the reader says otherwise.)
local OPEN = ui.state("backstage_open", {} :: { [string]: boolean })

local function events(m: Message): { Message }
	return m.events or { m }
end

local function opened(m: Message): boolean
	local chosen = OPEN:get()[m.id]
	return if chosen ~= nil then chosen else m.attention == true
end

local function toggle(m: Message)
	OPEN:set_key({ m.id }, not opened(m))
end

-- The word a delegated task's state needs.
local TASK: { [string]: string } = {
	done = "ds.backstage.task.done",
	failed = "ds.backstage.task.failed",
	stopped = "ds.backstage.task.stopped",
	input = "ds.backstage.task.input",
	queued = "ds.backstage.task.queued",
	running = "ds.backstage.task.running",
}

local function title(task: Task): string
	local said = task.title or ""
	return if said ~= "" then said else locale.s("ds.backstage.a_thread")
end

-- One event's summary, from its own fields.
local function words(m: Message): string
	local n = m.notice or { kind = "" }
	if n.kind == "result" then
		local about = n.about or ""
		return locale.s("ds.transcript.notice.result", {
			about = if about ~= "" then about else locale.s("ds.backstage.a_thread"),
		})
	elseif n.kind == "mention" then
		return if (n.chat or "") ~= ""
			then locale.s("ds.transcript.notice.mention", { chat = n.chat })
			else locale.s("ds.transcript.notice.mentioned")
	elseif n.kind == "owed" then
		return locale.s("ds.transcript.notice.owed")
	elseif n.kind == "undelivered" then
		return locale.s("ds.transcript.notice.undelivered", {
			to = if (n.to or "") ~= "" then n.to else locale.s("ds.backstage.a_bot"),
		})
	elseif n.kind == "automation" then
		return locale.s("ds.transcript.notice.automation", {
			name = if (n.name or "") ~= "" then n.name else locale.s("ds.backstage.an_automation"),
		})
	elseif n.kind == "declined" then
		return locale.s("ds.transcript.notice.declined", {
			from = if (n.from or "") ~= "" then n.from else locale.s("ds.backstage.a_bot"),
		})
	elseif n.kind == "invite_declined" then
		return locale.s("ds.transcript.notice.invite_declined", {
			from = if (n.from or "") ~= "" then n.from else locale.s("ds.backstage.a_bot"),
		})
	elseif n.kind == "over_budget" then
		return locale.s("ds.transcript.notice.over_budget", {
			thread = if (n.thread or "") ~= "" then n.thread else locale.s("ds.backstage.a_thread"),
		})
	elseif n.kind == "collab_closed" then
		return locale.s("ds.transcript.notice.collab_closed", {
			thread = if (n.thread or "") ~= "" then n.thread else locale.s("ds.backstage.a_thread"),
		})
	elseif n.kind == "waiting" then
		return locale.s("ds.backstage.waiting", {
			to = if (n.to or "") ~= "" then n.to else locale.s("ds.backstage.a_bot"),
		})
	elseif n.kind == "delegation" or n.kind == "results" or n.kind == "question" then
		local tasks = n.tasks or {}
		if #tasks == 1 then
			local task = tasks[1]
			local key = TASK[task.status or ""]
			return if key then locale.s(key, { title = title(task) }) else title(task)
		elseif #tasks > 1 then
			return locale.s("ds.backstage.threads", { n = #tasks })
		end
		return locale.s("ds.backstage.delegation")
	end
	return locale.s("ds.transcript.notice.other")
end

-- What the row says it is, in one line, from its newest event's own fields
-- (`ds/transcript` reads it for the excerpt a reply to a notice carries,
-- issue #293).
function M.summary(m: Message): string
	local list = events(m)
	return words(list[#list])
end

-- The glyph that says which machine event it is, in the row's own ink.
local function glyph(m: Message): string
	local kind = (m.notice or {}).kind
	if kind == "result" then
		return "check-circle"
	elseif kind == "mention" then
		return "bot"
	elseif kind == "owed" then
		return "clock-circle"
	elseif kind == "undelivered" then
		return "danger-triangle"
	elseif kind == "automation" then
		return "calendar"
	elseif kind == "declined" then
		return "close-circle"
	elseif kind == "invite_declined" then
		return "close-circle"
	elseif kind == "over_budget" then
		return "clock-circle"
	elseif kind == "collab_closed" then
		return "check-circle"
	elseif kind == "waiting" then
		return "chat-round-line"
	elseif kind == "delegation" or kind == "results" or kind == "question" then
		return "side-chat"
	end
	return "bell"
end

-- What the row needs the person to do, said in its own ink: nothing for the
-- routine, the event itself for what does.
local function needs(m: Message): boolean
	return m.attention == true
end

-- What this row reports on: a thread's result, or Crosspond's wake of a
-- settled child (issue #57). What the bot was given to read under it is
-- Crosspond's own prompt around the child's result — not a person's reading —
-- so it is never drawn, and a run of them has nothing to unfold either. The
-- thread is read in its own chat (`Open thread`, issue #434).
local function thread_row(m: Message): boolean
	local kind = (m.notice or {}).kind
	return kind == "result" or kind == "delegation" or kind == "results" or kind == "question"
end

-- Whether opening the row would show anything a person reads: more events
-- than the one the row already says, or the machinery's own body. A thread's
-- row has neither (issue #434): what sits under it is Crosspond's prompt to
-- the bot, and the thread itself is what is opened. A run of them says how
-- many came back in its own line, and unfolds nothing.
local function opens(m: Message): boolean
	if thread_row(m) then
		return false
	end
	if #events(m) > 1 then
		return true
	end
	return (m.detail or "") ~= ""
end

-- The thread a row reports on, when there is one to open: one finished result's
-- own chat, or a wake that brought exactly one task back. A run of results is
-- not one thread — its words say how many came back — and a result without a
-- chat (an older row, a body Crosspond didn't write) has nowhere to go.
local function finished_thread(m: Message): { chat: string, title: string }?
	-- (One report of one thread: a run of them is a history the row keeps, not
	-- a thread to open — its newest event is not the run. This is the row's own
	-- `events` that must be tested, never an event's.)
	if #events(m) > 1 then
		return nil
	end
	local n = m.notice
	if n == nil then
		return nil
	end
	if n.kind == "result" then
		local chat = n.chat or ""
		if chat == "" then
			return nil
		end
		return { chat = chat, title = n.about or "" }
	end
	if (n.kind == "delegation" or n.kind == "results" or n.kind == "question") and #(n.tasks or {}) == 1 then
		local task = (n.tasks or {})[1]
		local chat = task.chat or ""
		if chat == "" then
			return nil
		end
		return { chat = chat, title = title(task) }
	end
	return nil
end

-- The thread a row's action opens, for its caller: nil where the row folds
-- instead (a result with no chat, a run of them, a row with no opener).
function M.thread_of(m: Message): { chat: string, title: string }?
	return finished_thread(m)
end

-- One event's details, under the row's line: what it was, and the body a
-- person reads (a decline's reason). A thread's body is never one of them: it
-- is Crosspond's prompt to the bot (issue #434).
local function detail(m: Message, named: boolean): Node?
	if thread_row(m) then
		return nil
	end
	local text = m.detail or ""
	if text == "" then
		return nil
	end
	return ui.column {
		w_full = true,
		mt = "$space.1",
		gap = ui.raw(4, "a backstage row's event and its words"),
		ui.show(function(): boolean
			return named
		end, ui.text {
			function(): string
				return words(m)
			end,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = "$text.secondary",
		}),
		ui.text {
			text,
			w_full = true,
			wrap = true,
			text_size = "$font.size.xs",
			color = "$text.secondary",
			selectable = true,
		},
	}
end

local Row = ui.component(function(props: { m: Message, open_thread: ((chat: string, title: string) -> ())? }): Node
	local m = props.m
	local function all(): { Message }
		return events(m)
	end
	-- The run's newest event is the one the collapsed row says; the events
	-- under it are in the order they happened.
	local function latest(): Message
		local list = all()
		return list[#list]
	end
	-- The thread the row reports on, when its action opens it: only with
	-- somewhere to open it (a transcript without the sidepane's opener keeps
	-- the fold, so nothing becomes unreadable).
	local function finished(): { chat: string, title: string }?
		if props.open_thread == nil then
			return nil
		end
		-- (The row, not its newest event: the run guard reads the row's own
		-- `events`.)
		return finished_thread(m)
	end
	-- One block per event the run keeps, in the order they happened. (A thread's
	-- event keeps none: its body is the prompt's, issue #434.)
	local rows = {}
	for _, event in all() do
		table.insert(rows, detail(event, #all() > 1))
	end
	return ui.column {
		role = "group",
		label = locale.t("ds.backstage.label"),
		-- What it is, for a plugin's selector (and the message it is in).
		class = "message message-backstage",
		provide = { message = m.id },
		w_full = true,
		gap = ui.raw(0, "the row and the details it opens"),
		ui.row {
			w_full = true,
			items = "center",
			gap = ui.raw(6, "Crosspond's caption gap"),
			selectable = false,
			Icon {
				name = glyph(m),
				size = 12,
				color = if needs(m) then "$zeron.status.failed" else "$text.tertiary",
			},
			ui.text {
				function(): string
					return words(latest())
				end,
				truncate = true,
				text_size = "$font.size.xs",
				color = if needs(m) then "$zeron.status.failed" else "$text.tertiary",
			},
			-- What was asked, in one line: the wait's own preview (issue #79).
			ui.show(function(): boolean
				local n = latest().notice
				return n ~= nil and (n.waiting or "") ~= "" and (n.subject or "") ~= ""
			end, ui.text {
				function(): string
					local n = latest().notice
					return if n then (n.subject or "") else ""
				end,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				opacity = ui.raw(0.7, "the question, quieter than the row"),
				shrink = 1,
				truncate = true,
			}),
			ui.show(function(): boolean
				return #all() > 1
			end, ui.text {
				function(): string
					return locale.s("ds.backstage.more", { n = #all() - 1 })
				end,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				opacity = ui.raw(0.7, "the count, quieter than the event"),
			}),
			ui.show(function(): boolean
				return needs(m)
			end, ui.text {
				locale.t("ds.backstage.needs_you"),
				text_size = "$font.size.xs",
				weight = "$font.weight.medium",
				color = "$zeron.status.failed",
			}),
			-- A wait says how long, not when: the age sits where a time does.
			ui.show(function(): boolean
				local n = latest().notice
				return n ~= nil and (n.waiting or "") ~= ""
			end, ui.text {
				function(): string
					local n = latest().notice
					return if n then (n.waiting or "") else ""
				end,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				tabular = true,
			}),
			ui.show(function(): boolean
				return (latest().at or "") ~= ""
			end, ui.text {
				function(): string
					return latest().at or ""
				end,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				opacity = ui.raw(0.55, "Crosspond's timestamp: the muted ink at 55%"),
			}),
			ui.show(function(): boolean
				return finished() ~= nil
			end, FoldButton.FoldButton {
				-- (A thread that finished is opened, not unfolded: the result
				-- body is the thread's to show, in its own sidepane.)
				label = function(): string
					return locale.s("ds.backstage.open_thread")
				end,
				open = function(): boolean
					return false
				end,
				class = "backstage-open-thread",
				on_click = function()
					local at = finished()
					local open = props.open_thread
					if at and open then
						open(at.chat, at.title)
					end
				end,
			}),
			ui.show(function(): boolean
				-- (A thread's row has no fold at all: what the bot read is never
				-- unfolded here, and the thread is opened instead — issue #434.)
				return opens(m)
			end, FoldButton.FoldButton {
				label = function(): string
					return if opened(m)
						then locale.s("ds.backstage.hide")
						else locale.s("ds.backstage.show")
				end,
				open = function(): boolean
					return opened(m)
				end,
				class = "backstage-toggle",
				on_click = function()
					toggle(m)
				end,
			}),
		},
		ui.show(function(): boolean
			-- (A thread's body is Crosspond's prompt to the bot, never a person's
			-- reading, so no thread row unfolds (issue #434). What a person acts
			-- on is still said in the row itself.)
			return opened(m) and opens(m)
		end, ui.column {
			w_full = true,
			pl = ui.raw(18, "under the row's glyph, past its air"),
			pb = "$space.1",
			table.unpack(rows),
		}),
	}
end)
-- The row and, beside it, the line it says for the excerpt a reply to it
-- carries (issue #293): typed as what it is, a table called as a function.
-- `open_thread` is what a finished thread's action opens (a lane of its child
-- chat, as a thread chip's click does). Without it, the row says what happened
-- and opens nothing: a thread's prompt body is never unfolded here (#434).
type Backstage = typeof(M) & ((props: { m: Message, open_thread: ((chat: string, title: string) -> ())? }) -> Node)
local Backstage: Backstage = setmetatable(M, {
	__call = function(_, props: { m: Message, open_thread: ((chat: string, title: string) -> ())? }): Node
		return Row(props)
	end,
}) :: any -- (the checker doesn't see a `__call` table as a function)
return Backstage

-- Backstage coordination in a bot's conversation (issue #57): a thread's
-- result, a bot-to-bot message, Crosspond's wake of settled children, an
-- automation firing, a promise come due — routine machine traffic that is the
-- machinery's, never the bot speaking to the person.
--
-- One compact row says who or what produced it and when, with the summary
-- that names it (the thread's title, the counterpart bot, the automation),
-- and its details open on a click: what the bot was given to read, or — for
-- mail — the sender's speaker card, whole (issue #55's card, folded here).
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
-- `detail`, `attention`, `events`, and mail's `speaker`/`mail`.
--
--   Backstage { m }

local Icon = require("@self/icon")
local BotMessage = require("@self/bot_message")
local FoldButton = require("@self/fold_button")
local locale = require("@self/locale")

local M = {}

-- The row's height as a list first estimates it, before it is measured.
M.HEIGHT = 28

export type Task = { id: string?, title: string?, chat: string?, status: string? }
export type Notice = {
	kind: string,
	about: string?,
	chat: string?,
	to: string?,
	name: string?,
	tasks: { Task }?,
	open: number?,
	-- A bot that was asked and declined to answer (issue #79).
	from: string?,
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
	mail: string?,
	speaker: { kind: string?, id: string?, name: string? }?,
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
	if m.mail ~= nil then
		local name = (m.speaker or {}).name or ""
		local reply = m.mail == "reply"
		return if name ~= ""
			then locale.s(if reply then "ds.backstage.replied" else "ds.backstage.wrote", { name = name })
			else locale.s(if reply then "ds.backstage.replied_someone" else "ds.backstage.wrote_someone")
	end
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

-- The glyph that says which machine event it is, in the row's own ink.
local function glyph(m: Message): string
	if m.mail ~= nil then
		return "inbox"
	end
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

-- Whether opening the row would show anything: a body to read, a sender's
-- card, or more events than the one the row already says.
local function opens(m: Message): boolean
	if #events(m) > 1 then
		return true
	end
	return (m.detail or "") ~= "" or m.mail ~= nil
end

-- One event's details: what it was, under the row's line.
local function detail(m: Message, named: boolean): Node?
	if m.mail ~= nil then
		-- The sender's card, whole, as mail drew it before it folded.
		return ui.column {
			w_full = true,
			mt = if named then "$space.1" else nil,
			BotMessage { m = m },
		}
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

return ui.component(function(props: { m: Message }): Node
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
	-- One block per event the run keeps, in the order they happened.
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
			return opened(m) and opens(m)
		end, ui.column {
			w_full = true,
			pl = ui.raw(18, "under the row's glyph, past its air"),
			pb = "$space.1",
			table.unpack(rows),
		}),
	}
end)

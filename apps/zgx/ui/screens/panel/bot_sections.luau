--!strict
-- A bot's parts, as the bot's own surface draws them (ADR 0016, issue #38),
-- kept apart from the pane that first drew them so the Bot Dashboard route
-- (issue #425) and the right sidebar's pane can share one implementation:
--
--   BotSections.Conversations { bot = fn, opening = fn(id, title) }
--       the bot's user-facing chats (`Chat::is_bot_user_chat_of`): its main
--       conversation first, then the chats made under it, newest first.
--   BotSections.Threads { bot = fn, opening = fn(child, title) }
--       the threads its chats started, running and settled, newest first.
--   BotSections.Tasks { bot = fn, board = fn, opening = fn(task id) }
--       its tasks, each with the threads doing it; `board`: a Kanban board
--       grouped by status instead of the list.
--   BotSections.Automations { bot = fn }
--       what will wake it, with its rows read again as its conversation
--       moves (screens/panel/automations draws them).
--
--   BotSections.live_bot(id)          the bot's row as `WatchBots` has it now
--                                     (nil before its row has come)
--   BotSections.empty_chat(b)         the chat a `+` on its row opens: the
--                                     newest one with nothing said in it yet
--                                     (issue #212), never its main conversation
--   BotSections.visible_chats_of(b)   the chats its lists show: chats_of
--                                     without the person's empty ones still
--                                     waiting for their first message (#672);
--                                     a bot-opened empty chat shows (#894)
--
-- Every read is the store's (`account/sessions`, `account/bot_threads`,
-- `account/tasks`, `account/automations`), read again as the bot's rows move
-- and never on a timer — the same posture the pane keeps.

local badge = require("@ds/badge")
local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local material = require("@ds/material")
local BotThreadsStore = require("@account/bot_threads")
local TasksStore = require("@account/tasks")
local AutomationsStore = require("@account/automations")
local AutomationsSection = require("@app/screens/panel/automations")
local subbots = require("@account/subbots")
local sessions = require("@account/sessions")
local rooms = require("@account/rooms")

local M = {}

local CARD_PAD = "$space.2"
local ROW = 44
local SUB = "$font.size.xs"
local CARD = "$radius.lg"

-- A card: the settings pages' group surface — a quiet fill, a hairline edge
-- and a corner that clips what stands in it — at whatever width it is given.
function M.card(id: string, children: { Node }): Node
	return ui.column {
		id = id,
		class = "bot-section-card",
		w_full = true,
		rounded = CARD,
		bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
		border = 1,
		border_color = "$zeron.settings.edge",
		overflow = "hidden",
		table.unpack(children),
	}
end

-- A card's divider, from its edge to its edge.
function M.rule(): Node
	return ui.div {
		class = "bot-section-rule",
		h = 1,
		w_full = true,
		shrink = 0,
		bg = "$zeron.settings.rule",
		aria_hidden = true,
	}
end

-- What a card holds, in from its edge by the row inset.
function M.padded(n: Node): Node
	return ui.column { w_full = true, px = CARD_PAD, n }
end

-- A quiet line where a card has nothing yet.
function M.nothing(id: string, words: (string | () -> string)): Node
	return ui.row {
		id = id,
		w_full = true,
		py = "$space.2",
		ui.text { words, wrap = true, text_size = "$font.size.sm", color = "$text.tertiary" },
	}
end

-- A card's title row: what the part is, and how many it holds.
function M.heading(id: string, words: string, count: (() -> string)?): Node
	return ui.row {
		id = id,
		w_full = true,
		h = 30,
		px = CARD_PAD,
		items = "center",
		gap = "$space.2",
		ui.text { words, grow = 1, min_w = 0, truncate = true, text_size = SUB, weight = "$font.weight.medium", color = "$text.tertiary" },
		if count
			then ui.text { count :: any, text_size = SUB, color = "$text.tertiary", tabular = true }
			else nil,
	}
end

-- When something moved, as the locale says a time; nothing for a stamp the
-- read has not brought.
function M.at_word(at: number?): string?
	if at == nil or at <= 0 then
		return nil
	end
	return status.ago(status.since(at))
end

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
	elseif t.status == "open" then
		return locale.s("ds.status.open")
	end
	return locale.s("chat.child_strip.queued")
end

local function thread_tone(t: BotThreadsStore.Thread): badge.Tone
	if t.status == "failed" then
		return "danger"
	elseif t.status == "awaitingInput" then
		return "warning"
	elseif t.status == "completed" then
		return "success"
	end
	return "neutral"
end

local function thread_when(t: BotThreadsStore.Thread): string
	local at = if t.settled > 0 then t.settled else t.updated
	return status.ago(status.since(at))
end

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

local function task_tone(t: TasksStore.Task): badge.Tone
	if t.status == "done" then
		return "success"
	elseif t.status == "waitingUser" then
		return "warning"
	end
	return "neutral"
end

-- Where a task stands, in words: the workflow's stage while it walks one,
-- else its status.
local function task_where(t: TasksStore.Task): string
	if t.stage ~= nil and t.stage ~= "" then
		return t.stage
	end
	return task_word(t)
end

-- The threads doing a task's work, newest first.
function M.threads_of(t: TasksStore.Task): { BotThreadsStore.Thread }
	local wanted: { [string]: boolean } = {}
	for _, row in t.threads do
		wanted[row.chat] = true
	end
	local rows = BotThreadsStore.of(t.chat)
	local out: { BotThreadsStore.Thread } = {}
	for i = #rows, 1, -1 do
		if wanted[rows[i].chat] then
			table.insert(out, rows[i])
		end
	end
	return out
end

-- The identity a thread's row names (issue #717): the subbot it runs as, or
-- its parent bot when it names no subbot (issue #639).
local function thread_identity(t: BotThreadsStore.Thread): string
	local said = sessions.chat_speaker(t.bot, t.subbot)
	return sessions.speaker_name(said, locale.s("ds.bot_row.a_bot"))
end

-- One thread's row: its state, its title, its identity and when it last moved.
function M.thread_row(prefix: string, t: BotThreadsStore.Thread, opening: (child: string, title: string) -> ()): Node
	pcall(subbots.ensure)
	return ui.button {
		id = `{prefix}-thread-{t.id}`,
		class = "bot-section-thread",
		w_full = true,
		h = ROW,
		px = CARD_PAD,
		py = "$space.1",
		gap = "$zeron.space.tight",
		items = "start",
		bg = "#00000000",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		cursor = "pointer",
		label = locale.s("chat.child_strip.open", { title = t.title }),
		on_click = function()
			opening(t.chat, t.title)
		end,
		ui.div {
			y = 2,
			status.StatusIcon { kind = thread_kind(t), size = 14 },
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			ui.text {
				t.title,
				w_full = true,
				truncate = true,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.row {
				gap = "$zeron.space.tight",
				items = "center",
				-- (A collaboration is not the host bot's own work: its row names
				-- no host, as `bot_threads`/`bot_info` already read it.)
				ui.show(function(): boolean
					return t.kind ~= "collaboration"
				end, ui.row {
					gap = "$zeron.space.tight",
					items = "center",
					ui.text {
						function(): string
							return thread_identity(t)
						end,
						shrink = 0,
						text_size = SUB,
						color = "$text.tertiary",
					},
					ui.text { "·", text_size = SUB, color = "$text.tertiary" },
				}),
				ui.text {
					function(): string
						return thread_when(t)
					end,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
		},
		badge.Badge {
			function(): string
				return thread_word(t)
			end,
			tone = thread_tone(t),
			size = "sm",
			shape = "pill",
		},
	}
end

-- One task's row: its state, its title, where it stands, when it last moved.
function M.task_row(prefix: string, t: TasksStore.Task, opening: (id: string) -> ()): Node
	local task_links = ui.computed(function(): any
		local current = TasksStore.get(t.chat, t.id) or t
		return TasksStore.links(current)
	end)
	return ui.button {
		id = `{prefix}-task-{t.id}`,
		class = "bot-section-task",
		provide = { task = task_links },
		w_full = true,
		h = ROW,
		px = CARD_PAD,
		py = "$space.1",
		gap = "$zeron.space.tight",
		items = "start",
		bg = "#00000000",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		cursor = "pointer",
		label = locale.s("ds.task_chip.open", { title = t.title }),
		on_click = function()
			opening(t.id)
		end,
		ui.div {
			y = 2,
			status.StatusIcon { kind = task_kind(t), size = 14 },
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			ui.text {
				t.title,
				w_full = true,
				truncate = true,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.row {
				gap = "$zeron.space.tight",
				items = "center",
				ui.text {
					task_where(t),
					truncate = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
				ui.slot("zeron.task.links", { direction = "row", shrink = 0, items = "center", gap = "$zeron.space.hair" }),
			},
		},
		badge.Badge { task_word(t), tone = task_tone(t), size = "sm", shape = "pill" },
	}
end

-- The bot `id` as its row now reads, tracked: what a surface showing that
-- bot reads each render, so a row that comes late (a relaunch onto its
-- Dashboard, before `WatchBots` has streamed it) or changes (a rename, a new
-- linked project) reaches the surface that shows it.
function M.live_bot(id: string?): sessions.Bot?
	if id == nil or id == "" then
		return nil
	end
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b
		end
	end
	return nil
end

-- Whether a chat stands on the bot row's own device (issue #618): a bot id can
-- be shared across devices — the built-in Settings bot is `settings` on every
-- one — so another device's chats are not this row's. A row whose device is
-- not stated (modern rows always state it; a legacy row may not) keeps the
-- unscoped read.
local function on_bot_device(c: sessions.Chat, b: sessions.Bot): boolean
	return b.device == nil or b.device == "" or c.device == b.device
end

-- Whether a chat row is one the person talks to the bot in: the engine's
-- `bot_kind = "chat"`, or — for a row written before a bot could own more than
-- one chat — the chat the bot row still names as its old conversation. Never a
-- thread (`"thread"`).
local function is_person_chat(c: sessions.Chat, b: sessions.Bot): boolean
	local kind = (c :: any).bot_kind
	if kind == "chat" then
		return true
	end
	return kind == nil and b.conversation ~= nil and c.id == b.conversation
end

-- Whether a chat row is one of this bot row's own user-face chats: its bot,
-- one the person talks to it in, and on the row's own device when it names one
-- (issues #618, #863).
local function bot_chat(c: sessions.Chat, b: sessions.Bot): boolean
	return (c :: any).bot == b.id and is_person_chat(c, b) and on_bot_device(c, b)
end

-- The chat a `+` on a bot opens (issue #212): the newest of the chats it
-- made that has nothing said in it yet, nil when there is none to reuse. One
-- implementation for the sidebar's `+` and the Dashboard's, so pressing either
-- twice in a row makes one chat, not two. Since issue #425's Phase 3 there is
-- no main conversation to leave out: only the ones the person talks to the bot
-- in count, and an empty one of those is exactly what `+` reuses.
--
-- Only a live chat is reused (issue #863): a chat put away in the archive is
-- retired from reuse, and `+` makes a new chat rather than pulling it back up
-- (which would also open a chat the tree hides, issue #672).
--
-- Only a chat on the bot row's own device (`b.device`) can be reused (issues
-- #605, #618): a bot id can be shared across devices — the built-in Settings
-- bot is `settings` on every one — so another device's empty chat must never
-- be opened from this row. A row whose device is not stated keeps the old
-- unscoped read.
function M.empty_chat(b: sessions.Bot?): sessions.Chat?
	if b == nil then
		return nil
	end
	local newest: sessions.Chat? = nil
	local newest_at = -1
	-- (`now.chats` alone: `chats_of` merges the archived list too.)
	for _, c in sessions.now:get().chats or {} do
		if bot_chat(c, b) and c.empty == true then
			local at = c.created or 0
			if newest == nil or at > newest_at then
				newest, newest_at = c, at
			end
		end
	end
	return newest
end

-- The bot's chats as its lists show them: `chats_of` without the chats with
-- nothing said in them yet made by the person (issue #672). An empty chat
-- still exists and is what `+` reuses (`empty_chat`), but a person's takes
-- no row until its first message. A chat a bot opened
-- (`new_bot_conversation`, its `created_by_chat` stamped) does take a row
-- even while empty: the bot told the person about it, so it must be
-- findable (issue #894).
function M.visible_chats_of(b: sessions.Bot): { sessions.Chat }
	local out: { sessions.Chat } = {}
	for _, c in M.chats_of(b) do
		if c.empty ~= true or c.created_by_chat ~= nil then
			table.insert(out, c)
		end
	end
	return out
end

-- The bot's chats the person talks to it in: each newest first by when it last
-- moved (the id as the tiebreak) — the rule the sidebar's branch reads them by
-- (issue #259), reused here so the Dashboard and the tree agree. There is no
-- main conversation among them (issue #425's Phase 3): the row is the bot, and
-- what its own chats are is said by each chat's kind. When the bot row names a
-- device, only that device's chats are its own (issue #618); a row with no
-- device keeps the unscoped read.
function M.chats_of(b: sessions.Bot): { sessions.Chat }
	local now = sessions.now:get()
	local out: { sessions.Chat } = {}
	local seen: { [string]: boolean } = {}
	local function add(c: sessions.Chat)
		if not seen[c.id] then
			seen[c.id] = true
			table.insert(out, c)
		end
	end
	for _, c in now.chats or {} do
		if bot_chat(c, b) then
			add(c)
		end
	end
	for _, c in now.archived or {} do
		if bot_chat(c, b) then
			add(c)
		end
	end
	table.sort(out, function(a: sessions.Chat, bchat: sessions.Chat): boolean
		local au = a.updated or 0
		local bu = bchat.updated or 0
		if au == bu then
			return a.id < bchat.id
		end
		return au > bu
	end)
	return out
end

-- The chats a bot's work is read from: the rooms it is an active participant
-- of (issue #917) and any legacy user-facing chats it still owns.
function M.scope_of(b: sessions.Bot): { string }
	local out: { string } = {}
	local seen: { [string]: boolean } = {}
	local function add(id: string)
		if not seen[id] then
			seen[id] = true
			table.insert(out, id)
		end
	end
	for _, room in rooms.of_bot(b.id) do
		add(room.chat.id)
	end
	for _, c in M.chats_of(b) do
		add(c.id)
	end
	return out
end

local function chat_kind(c: sessions.Chat): status.Kind?
	local s = c.status
	if s == "working" or s == "waiting" or s == "input" or s == "approval" or s == "done" or s == "failed" then
		return s :: status.Kind
	end
	return nil
end

export type ConversationsProps = {
	bot: () -> sessions.Bot?,
	opening: (id: string, title: string) -> (),
}

-- The bot's conversations: one row each, with its unread count and state.
function M.Conversations(props: ConversationsProps): Node
	local listed = ui.computed(function(): { sessions.Chat }
		local b = props.bot()
		return if b then M.visible_chats_of(b) else {}
	end)
	return M.card("bot-dashboard-conversations-card", {
		M.heading("bot-dashboard-conversations", locale.s("bot_dashboard.conversations"), function(): string
			return tostring(#listed:get())
		end),
		M.rule(),
		ui.show(function(): boolean
			return #listed:get() == 0
		end, M.padded(M.nothing("bot-dashboard-conversations-empty", locale.s("bot_dashboard.conversations_empty")))),
		ui.each(listed, function(c: sessions.Chat): Node
			return ui.button {
				id = `bot-dashboard-chat-{c.id}`,
				class = "bot-dashboard-chat",
				w_full = true,
				h = ROW,
				px = CARD_PAD,
				py = "$space.1",
				gap = "$zeron.space.tight",
				items = "center",
				bg = "#00000000",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				cursor = "pointer",
				label = locale.s("bot_dashboard.open_chat", { title = c.title }),
				on_click = function()
					props.opening(c.id, c.title)
				end,
				ui.presence(function(): string
					local k = chat_kind(c)
					return if k then k else "idle"
				end, function(k: string): Node
					if k == "idle" then
						return ui.div { w = 8, h = 8, shrink = 0 }
					end
					return status.StatusDot { kind = k :: status.Kind, size = 8 }
				end),
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ui.text {
						c.title,
						w_full = true,
						truncate = true,
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.row {
						gap = "$zeron.space.tight",
						items = "center",
						ui.text {
							function(): string
								return status.ago(status.since(c.updated or 0))
							end,
							text_size = SUB,
							color = "$text.tertiary",
						},
					},
				},
				ui.show(function(): boolean
					return (c.unread or 0) > 0
				end, function(): Node
					return badge.Badge {
						function(): string
							return tostring(c.unread)
						end,
						tone = "accent",
						size = "sm",
						shape = "pill",
					}
				end),
			}
		end, {
			key = function(c: sessions.Chat): string
				return c.id
			end,
			w_full = true,
		}),
	})
end

-- The rooms this bot takes part in (issue #917): the bot-owned Conversations
-- list is replaced by membership, each row opening the room itself.
export type RoomsProps = {
	bot: () -> sessions.Bot?,
	opening: (id: string, title: string) -> (),
}

function M.Rooms(props: RoomsProps): Node
	local listed = ui.computed(function(): { rooms.Room }
		local b = props.bot()
		if b == nil then
			return {}
		end
		local out: { rooms.Room } = {}
		for _, room in rooms.of_bot(b.id) do
			local c = room.chat
			if c.empty ~= true or (c :: any).created_by_chat ~= nil then
				table.insert(out, room)
			end
		end
		return out
	end)
	return M.card("bot-dashboard-rooms-card", {
		M.heading("bot-dashboard-rooms", locale.s("bot_dashboard.rooms"), function(): string
			return tostring(#listed:get())
		end),
		M.rule(),
		ui.show(function(): boolean
			return #listed:get() == 0
		end, M.padded(M.nothing("bot-dashboard-rooms-empty", locale.s("bot_dashboard.rooms_empty")))),
		ui.each(listed, function(room: rooms.Room): Node
			local c = room.chat
			return ui.button {
				id = `bot-dashboard-room-{c.id}`,
				class = "bot-dashboard-room",
				w_full = true,
				h = ROW,
				px = CARD_PAD,
				py = "$space.1",
				gap = "$zeron.space.tight",
				items = "center",
				bg = "#00000000",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				cursor = "pointer",
				label = locale.s("bot_dashboard.open_room", { title = c.title }),
				on_click = function()
					props.opening(c.id, c.title)
				end,
				ui.presence(function(): string
					local k = chat_kind(c)
					return if k then k else "idle"
				end, function(k: string): Node
					if k == "idle" then
						return ui.div { w = 8, h = 8, shrink = 0 }
					end
					return status.StatusDot { kind = k :: status.Kind, size = 8 }
				end),
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ui.text {
						c.title,
						w_full = true,
						truncate = true,
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.row {
						gap = "$zeron.space.tight",
						items = "center",
						ui.text {
							function(): string
								local parts: { string } = {}
								for _, p in room.active do
									table.insert(parts, p.name)
								end
								if #parts > 0 then
									return table.concat(parts, " · ")
								end
								return status.ago(status.since(c.updated or 0))
							end,
							truncate = true,
							text_size = SUB,
							color = "$text.tertiary",
						},
					},
				},
				ui.show(function(): boolean
					return (c.unread or 0) > 0
				end, function(): Node
					return badge.Badge {
						function(): string
							return tostring(c.unread)
						end,
						tone = "accent",
						size = "sm",
						shape = "pill",
					}
				end),
			}
		end, {
			key = function(room: rooms.Room): string
				return room.chat.id
			end,
			w_full = true,
		}),
	})
end

-- Every thread the bot's chats started, newest first, deduplicated: the same
-- rows the pane's Running card draws, read from each chat.
function M.threads_of_bot(b: sessions.Bot?): { BotThreadsStore.Thread }
	if b == nil then
		return {}
	end
	local out: { BotThreadsStore.Thread } = {}
	local seen: { [string]: boolean } = {}
	for _, chat in M.scope_of(b) do
		BotThreadsStore.follow(chat, BotThreadsStore.stamp(chat))
		for _, t in BotThreadsStore.all(chat) do
			if not seen[t.id] then
				seen[t.id] = true
				table.insert(out, t)
			end
		end
	end
	table.sort(out, function(a: BotThreadsStore.Thread, b2: BotThreadsStore.Thread): boolean
		local au = a.settled > 0 and a.settled or a.updated
		local bu = b2.settled > 0 and b2.settled or b2.updated
		if au == bu then
			return a.id < b2.id
		end
		return au > bu
	end)
	return out
end

export type ThreadsProps = {
	bot: () -> sessions.Bot?,
	opening: (child: string, title: string) -> (),
}

-- The threads it started: running and settled, newest first, each with what
-- it is doing.
function M.Threads(props: ThreadsProps): Node
	local listed = ui.computed(function(): { BotThreadsStore.Thread }
		return M.threads_of_bot(props.bot())
	end)
	return M.card("bot-dashboard-threads-card", {
		M.heading("bot-dashboard-threads", locale.s("bot_dashboard.threads"), function(): string
			return tostring(#listed:get())
		end),
		M.rule(),
		ui.show(function(): boolean
			return #listed:get() == 0
		end, M.padded(M.nothing("bot-dashboard-threads-empty", locale.s("bot_dashboard.threads_empty")))),
		ui.each(listed, function(t: BotThreadsStore.Thread): Node
			return M.thread_row("bot-dashboard", t, props.opening)
		end, {
			key = function(t: BotThreadsStore.Thread): string
				return t.id
			end,
			w_full = true,
		}),
	})
end

-- Every task the bot's chats hold, newest first, settled ones too.
function M.tasks_of_bot(b: sessions.Bot?): { TasksStore.Task }
	if b == nil then
		return {}
	end
	local out: { TasksStore.Task } = {}
	local seen: { [string]: boolean } = {}
	for _, chat in M.scope_of(b) do
		TasksStore.follow(chat, TasksStore.stamp(chat))
		for _, t in TasksStore.of(chat) do
			if not seen[t.id] then
				seen[t.id] = true
				table.insert(out, t)
			end
		end
	end
	table.sort(out, function(a: TasksStore.Task, b2: TasksStore.Task): boolean
		if (a.created or 0) == (b2.created or 0) then
			return a.id < b2.id
		end
		return (a.created or 0) > (b2.created or 0)
	end)
	return out
end

-- The columns a Kanban board reads, in the order work moves: written down,
-- in flight, waiting on the person, and closed.
local COLUMNS: { { status: string, key: string } } = {
	{ status = "open", key = "open" },
	{ status = "inProgress", key = "in_progress" },
	{ status = "waitingUser", key = "waiting_user" },
	{ status = "done", key = "done" },
	{ status = "cancelled", key = "cancelled" },
}

export type TasksProps = {
	bot: () -> sessions.Bot?,
	-- Whether the board (columns by status) is shown instead of the list.
	board: () -> boolean,
	opening: (id: string) -> (),
	-- An optional cap on the body's height, in points (issue #686): content
	-- taller than this scrolls inside the card instead of growing its host.
	max_h: (() -> number)?,
	scroll_id: string?,
}

-- A vertical scroll that is its content's height up to max_h (issue #686):
-- a short card stays short, while a long one stops at its cap and scrolls.
local CappedScroll = ui.component(function(props: { scroll_id: string, max_h: () -> number, [number]: any }): Node
	local content_h = ui.use_state(0)
	local children: { any } = {}
	for _, child in ipairs(props) do
		table.insert(children, child)
	end
	return ui.scroll {
		id = props.scroll_id,
		w_full = true,
		h = function(): number?
			local h = content_h:get()
			return if h > 0 then math.min(h, props.max_h()) else nil
		end,
		max_h = props.max_h,
		overscroll = "contain",
		fade = { 12, 12 },
		fade_overflow = true,
		ui.column {
			w_full = true,
			shrink = 0,
			on_resize = function(size: { w: number, h: number })
				if math.abs(content_h:peek() - size.h) > 0.5 then
					content_h:set(size.h)
				end
			end,
			table.unpack(children),
		},
	}
end)

-- Its tasks: a list (the pane's card) or a Kanban board grouped by status
-- (issue #425), so a bot holding many open tasks is readable at a glance.
function M.Tasks(props: TasksProps): Node
	local listed = ui.computed(function(): { TasksStore.Task }
		return M.tasks_of_bot(props.bot())
	end)
	local function rows(): Node
		return ui.each(listed, function(t: TasksStore.Task): Node
			return M.task_row("bot-dashboard", t, props.opening)
		end, {
			key = function(t: TasksStore.Task): string
				return t.id
			end,
			w_full = true,
		})
	end
	local function board(): Node
		local columns: { Node } = {}
		for _, column in COLUMNS do
			local mine = ui.computed(function(): { TasksStore.Task }
				local out: { TasksStore.Task } = {}
				for _, t in listed:get() do
					if t.status == column.status then
						table.insert(out, t)
					end
				end
				return out
			end)
			table.insert(columns, ui.column {
				id = `bot-dashboard-column-{column.key}`,
				class = "bot-dashboard-column",
				-- (A column of its own, at least as wide as a card's title
				-- needs, so five of them read side by side and scroll when the
				-- window is narrower.)
				w = 200,
				shrink = 0,
				gap = "$space.1",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.1",
					px = CARD_PAD,
					ui.text {
						locale.t(`bot_dashboard.status.{column.key}`),
						grow = 1,
						min_w = 0,
						truncate = true,
						text_size = SUB,
						weight = "$font.weight.medium",
						color = "$text.tertiary",
					},
					ui.text {
						function(): string
							return tostring(#mine:get())
						end,
						text_size = SUB,
						color = "$text.tertiary",
						tabular = true,
					},
				},
				ui.each(mine, function(t: TasksStore.Task): Node
					return M.card(`bot-dashboard-card-{t.id}`, {
						M.task_row(`bot-dashboard-{column.key}`, t, props.opening),
					})
				end, {
					key = function(t: TasksStore.Task): string
						return t.id
					end,
					w_full = true,
				}),
				ui.show(function(): boolean
					return #mine:get() == 0
				end, M.padded(M.nothing(`bot-dashboard-column-{column.key}-empty`, locale.s("bot_dashboard.column_empty")))),
			})
		end
		return ui.row {
			id = "bot-dashboard-board",
			w_full = true,
			gap = "$space.2",
			items = "start",
			align = "start",
			px = CARD_PAD,
			pb = "$space.2",
			table.unpack(columns),
		}
	end
	local function body(): Node
		return ui.column {
			w_full = true,
			ui.show(function(): boolean
				return #listed:get() == 0
			end, M.padded(M.nothing("bot-dashboard-tasks-empty", locale.s("bot_dashboard.tasks_empty")))),
			ui.show(function(): boolean
				return #listed:get() > 0
			end, ui.presence(function(): string
				return if props.board() then "board" else "list"
			end, function(which: string): Node
				if which == "board" then
					return ui.scroll_x {
						id = "bot-dashboard-board-scroll",
						w_full = true,
						board(),
					}
				end
				return ui.column { w_full = true, rows() }
			end, { w_full = true })),
		}
	end
	local content = if props.max_h ~= nil
		then CappedScroll {
			scroll_id = props.scroll_id or "bot-dashboard-tasks-scroll",
			max_h = props.max_h :: any,
			body(),
		}
		else body()
	return M.card("bot-dashboard-tasks-card", {
		M.heading("bot-dashboard-tasks", locale.s("bot_dashboard.tasks"), function(): string
			return tostring(#listed:get())
		end),
		M.rule(),
		content,
	})
end

export type AutomationsProps = {
	bot: () -> sessions.Bot?,
}

-- What will wake it, its rows read again as the bot's own chats move — never
-- gated on a legacy conversation (issue #425's Phase 3): a bot created without
-- one has automations too, and they run in its background chat.
function M.Automations(props: AutomationsProps): Node
	local listed = ui.computed(function(): { AutomationsStore.Row }
		local b = props.bot()
		if b == nil then
			return {}
		end
		AutomationsStore.follow(b.id, AutomationsStore.stamp_bot(b.id))
		return AutomationsStore.of(b.id)
	end)
	return M.card("bot-dashboard-automations-card", {
		M.heading("bot-dashboard-automations", locale.s("bot_dashboard.automations"), function(): string
			return tostring(#listed:get())
		end),
		M.rule(),
		ui.show(function(): boolean
			return #listed:get() == 0
		end, M.padded(M.nothing("bot-dashboard-automations-empty", locale.s("bot_dashboard.automations_empty")))),
		ui.show(function(): boolean
			return #listed:get() > 0
		end, ui.column {
			w_full = true,
			AutomationsSection.Automations {
				bot = function(): string?
					local b = props.bot()
					return if b then b.id else nil
				end,
			},
		}),
	})
end

return M

--!strict
-- The room panel (issue #917): a top-level chat with explicit room
-- participants shows who is in it (invite, leave, kick, open a bot's home)
-- and the room's work (its tasks and threads, with the way into all its
-- threads). Files, browser, terminal and desktop stay one click away in the
-- panel's strip; bot settings moved to the bot's own home.

local ds = require("@ds")
local badge = require("@ds/badge")
local control = require("@ds/control")
local Icon = require("@ds/icon")
local IconButton = require("@ds/icon_button").IconButton
local locale = require("@ds/locale")
local material = require("@ds/material")
local sessions = require("@account/sessions")
local rooms = require("@account/rooms")
local BotThreadsStore = require("@account/bot_threads")
local TasksStore = require("@account/tasks")
local sections = require("@app/screens/panel/bot_sections")
local route = require("@app/screens/shell/route")

local M = {}

local CARD_PAD = "$space.2"
local SUB = "$font.size.xs"
local GAP = "$space.2"
local ROW = 40

export type Context = { chat: sessions.Chat }

-- The room `chat` is, when it carries explicit participant rows (the Unit 1+
-- model). A legacy bot conversation (no participants yet) keeps the bot's pane
-- until the engine's migration lands its rows (`BotInfo.context`).
function M.context(chat: string?): Context?
	if chat == nil or chat == "" then
		return nil
	end
	local now = sessions.now:get()
	for _, list in { now.chats or {}, now.archived or {} } do
		for _, c in list do
			if c.id == chat and rooms.is_room(c) and rooms.is_explicit(c) then
				return { chat = c }
			end
		end
	end
	return nil
end

local function card(id: string, children: { Node }): Node
	return ui.column {
		id = id,
		class = "panel-room-card",
		w_full = true,
		rounded = "$radius.lg",
		bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
		border = 1,
		border_color = "$zeron.settings.edge",
		overflow = "hidden",
		table.unpack(children),
	}
end

local function rule(): Node
	return ui.div {
		class = "panel-room-rule",
		h = 1,
		w_full = true,
		shrink = 0,
		bg = "$zeron.settings.rule",
		aria_hidden = true,
	}
end

local function heading(id: string, words: string, count: (() -> string)?): Node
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

local function nothing(id: string, words: string): Node
	return ui.row {
		id = id,
		w_full = true,
		px = CARD_PAD,
		py = "$space.2",
		ui.text { words, wrap = true, text_size = "$font.size.sm", color = "$text.tertiary" },
	}
end

local function device_name(id: string?): string?
	for _, d in sessions.devices:get() do
		if d.id == id then
			return d.name
		end
	end
	return nil
end

local function status_word(status: string): string
	if status == "invited" or status == "member" or status == "left" or status == "kicked" then
		return locale.s(`panel.room.status_{status}`)
	end
	return status
end

local function status_tone(status: string): badge.Tone
	if status == "invited" then
		return "warning"
	elseif status == "kicked" then
		return "danger"
	end
	return "neutral"
end

export type Props = {
	chat: () -> string?,
	showing: (() -> boolean)?,
	opening: (child: string, title: string) -> (),
	open_kind: (kind: string) -> (),
}

function M.Pane(props: Props): Node
	local chat_id = ui.computed(function(): string?
		return props.chat()
	end)
	local ctx = ui.computed(function(): Context?
		return M.context(chat_id:get())
	end)
	local participants = ui.computed(function(): { rooms.Participant }
		local c = ctx:get()
		return if c then rooms.participants(c.chat) else {}
	end)
	local candidates = ui.computed(function(): { sessions.Bot }
		local c = ctx:get()
		local active: { [string]: boolean } = {}
		if c then
			for _, p in rooms.active(c.chat) do
				active[p.bot] = true
			end
		end
		local out: { sessions.Bot } = {}
		for _, b in sessions.bots:get() do
			if not active[b.id] then
				table.insert(out, b)
			end
		end
		table.sort(out, function(a: sessions.Bot, b: sessions.Bot): boolean
			return a.name < b.name
		end)
		return out
	end)
	local invite_open = ui.use_state(false)
	local tasks = ui.computed(function(): { TasksStore.Task }
		local id = chat_id:get()
		if id then
			TasksStore.follow(id, TasksStore.stamp(id))
			return TasksStore.of(id)
		end
		return {}
	end)
	local threads = ui.computed(function(): { BotThreadsStore.Thread }
		local id = chat_id:get()
		if id then
			BotThreadsStore.follow(id, BotThreadsStore.stamp(id))
			return BotThreadsStore.all(id)
		end
		return {}
	end)
	local function failed(err: any)
		ds.toast.show {
			title = locale.s("panel.room.failed"),
			body = if type(err) == "table" and type(err.message) == "string" then err.message else nil,
			tone = "danger",
		}
	end
	local function act(promise: any, done: (() -> ())?)
		if promise == nil or promise.after == nil then
			return
		end
		promise:after(function()
			if done then
				done()
			end
		end, failed)
	end

	local function header(): Node
		return ui.column {
			id = "panel-room-head",
			w_full = true,
			shrink = 0,
			gap = "$space.2",
			px = "$space.2",
			pt = "$space.2",
			pb = "$space.1",
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				ui.presence(function(): string
					local c = ctx:get()
					local list = participants:get()
					return if c then `{c.chat.id}:{#list}` else ""
				end, function(): Node
					local c = ctx:peek()
					local list = participants:peek()
					local seed = if list[1] then list[1].bot else if c then c.chat.id else "room"
					return ds.Avatar {
						seed = seed,
						size = 28,
						label = if c then c.chat.title else "",
					}
				end),
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ui.row {
						gap = "$zeron.space.tight",
						items = "center",
						ui.text {
							function(): string
								local c = ctx:get()
								return if c then c.chat.title else ""
							end,
							min_w = 0,
							truncate = true,
							text_size = "$font.size.md",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						badge.Badge { locale.t("panel.room.title"), tone = "neutral", size = "sm" },
					},
					ui.text {
						function(): string
							local c = ctx:get()
							if not c then
								return ""
							end
							local parts = { tostring(#rooms.active(c.chat)) }
							local device = device_name(c.chat.device)
							if device then
								table.insert(parts, device)
							end
							return table.concat(parts, " · ")
						end,
						grow = 1,
						min_w = 0,
						truncate = true,
						text_size = SUB,
						color = "$text.tertiary",
					},
				},
			},
			ui.row {
				id = "panel-room-actions",
				w_full = true,
				items = "center",
				justify = "end",
				gap = "$zeron.space.hair",
				IconButton {
					icon = "global",
					label = locale.s("panel.bot_info.browser"),
					size = "sm",
					tone = "quiet",
					on_click = function()
						props.open_kind("browser")
					end,
				},
				IconButton {
					icon = "terminal",
					label = locale.s("panel.bot_info.terminal"),
					size = "sm",
					tone = "quiet",
					on_click = function()
						props.open_kind("terminal")
					end,
				},
				IconButton {
					icon = "folder-with-files",
					label = locale.s("panel.bot_info.files"),
					size = "sm",
					tone = "quiet",
					on_click = function()
						props.open_kind("files")
					end,
				},
				IconButton {
					icon = "monitor",
					label = locale.s("panel.bot_info.desktop"),
					size = "sm",
					tone = "quiet",
					on_click = function()
						props.open_kind("desktop")
					end,
				},
			},
		}
	end

	local function participant_row(p: rooms.Participant): Node
		local active = p.status == "invited" or p.status == "member"
		local live = rooms.bot(p.bot)
		local description = if live and type((live :: any).description) == "string" then (live :: any).description else nil
		return ui.row {
			id = `room-participant-{p.bot}`,
			class = "panel-room-participant",
			w_full = true,
			h = ROW,
			px = CARD_PAD,
			gap = "$zeron.space.tight",
			items = "center",
			ui.button {
				id = `room-participant-open-{p.bot}`,
				class = "panel-room-participant-open",
				grow = 1,
				min_w = 0,
				h = 34,
				gap = "$zeron.space.tight",
				items = "center",
				bg = "#00000000",
				hover = { bg = "$hover" },
				focus = control.ring,
				cursor = "pointer",
				label = locale.s("panel.room.open_bot", { name = p.name }),
				on_click = function()
					route.open_bot(p.bot)
				end,
				ds.Avatar { seed = p.bot, size = 24, label = p.name },
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ui.text {
						p.name,
						w_full = true,
						truncate = true,
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.text {
						function(): string
							if description and description ~= "" then
								return description
							end
							return `@{p.bot}`
						end,
						w_full = true,
						truncate = true,
						text_size = SUB,
						color = "$text.tertiary",
					},
				},
			},
			badge.Badge { status_word(p.status), tone = status_tone(p.status), size = "sm", shape = "pill" },
			if active
				then ui.button {
					id = `room-leave-{p.bot}`,
					class = "panel-room-leave",
					h = 28,
					px = "$space.2",
					items = "center",
					rounded = "$radius.md",
					bg = "$zeron.settings.tint",
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					cursor = "pointer",
					label = locale.s("panel.room.leave"),
					on_click = function()
						local id = chat_id:peek()
						if id then
							act(rooms.leave(id, p.bot))
						end
					end,
					ui.text { locale.t("panel.room.leave"), text_size = SUB, weight = "$font.weight.medium", color = "$text.secondary" },
				}
				else nil,
			if active
				then ui.button {
					id = `room-kick-{p.bot}`,
					class = "panel-room-kick",
					h = 28,
					px = "$space.2",
					items = "center",
					rounded = "$radius.md",
					bg = "$zeron.settings.tint",
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					cursor = "pointer",
					label = locale.s("panel.room.kick"),
					on_click = function()
						local id = chat_id:peek()
						if id then
							act(rooms.kick(id, p.bot))
						end
					end,
					ui.text { locale.t("panel.room.kick"), text_size = SUB, weight = "$font.weight.medium", color = "$text.secondary" },
				}
				else nil,
		}
	end

	local function participants_card(): Node
		local listed = ui.computed(function(): { rooms.Participant }
			local out: { rooms.Participant } = {}
			for _, p in participants:get() do
				if p.status == "invited" or p.status == "member" then
					table.insert(out, p)
				end
			end
			return out
		end)
		return card("panel-room-participants-card", {
			heading("panel-room-participants", locale.s("panel.room.participants"), function(): string
				return tostring(#listed:get())
			end),
			rule(),
			ui.row {
				id = "panel-room-invite-row",
				w_full = true,
				px = CARD_PAD,
				py = "$space.1",
				items = "center",
				gap = "$space.2",
				ui.button {
					id = "panel-room-invite",
					class = "panel-room-invite",
					grow = 1,
					h = 30,
					px = "$space.2",
					gap = "$space.1",
					items = "center",
					rounded = "$radius.md",
					bg = "$zeron.settings.tint",
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					cursor = "pointer",
					label = locale.s("panel.room.invite"),
					on_click = function()
						invite_open:set(not invite_open:peek())
					end,
					ui.div { color = "$text.secondary", Icon { name = "plus", size = 12 } },
					ui.text { locale.t("panel.room.invite"), text_size = SUB, weight = "$font.weight.medium", color = "$text.secondary" },
				},
			},
			ui.show(function(): boolean
				return invite_open:get()
			end, ui.column {
				id = "panel-room-invite-list",
				w_full = true,
				ui.show(function(): boolean
					return #candidates:get() == 0
				end, nothing("panel-room-invite-empty", locale.s("panel.room.no_candidates"))),
				ui.each(candidates, function(b: sessions.Bot): Node
					return ui.button {
						id = `room-invite-bot-{b.id}`,
						class = "panel-room-invite-bot",
						w_full = true,
						h = 36,
						px = CARD_PAD,
						gap = "$zeron.space.tight",
						items = "center",
						bg = "#00000000",
						hover = { bg = "$hover" },
						active = { bg = "$pressed" },
						focus = control.ring,
						cursor = "pointer",
						label = locale.s("panel.room.invite_bot", { name = b.name }),
						on_click = function()
							local id = chat_id:peek()
							if id then
								act(rooms.invite(id, b.id), function()
									invite_open:set(false)
								end)
							end
						end,
						ds.Avatar { seed = b.id, size = 20, label = b.name },
						ui.column {
							grow = 1,
							min_w = 0,
							gap = "$zeron.space.hair",
							ui.text { b.name, w_full = true, truncate = true, text_size = "$font.size.sm", color = "$text.primary" },
							ui.text {
								function(): string
									local d = (b :: any).description
									return if type(d) == "string" and d ~= "" then d else `@{b.handle}`
								end,
								w_full = true,
								truncate = true,
								text_size = SUB,
								color = "$text.tertiary",
							},
						},
					}
				end, {
					key = function(b: sessions.Bot): string
						return b.id
					end,
					w_full = true,
				}),
			}),
			ui.show(function(): boolean
				return #listed:get() == 0
			end, nothing("panel-room-participants-empty", locale.s("panel.room.participants_empty"))),
			ui.each(listed, participant_row, {
				key = function(p: rooms.Participant): string
					return p.bot
				end,
				w_full = true,
			}),
		})
	end

	local function work_card(): Node
		local open_tasks = ui.computed(function(): { TasksStore.Task }
			local out: { TasksStore.Task } = {}
			for _, t in tasks:get() do
				if TasksStore.is_open(t) then
					table.insert(out, t)
				end
			end
			return out
		end)
		local open_threads = ui.computed(function(): { BotThreadsStore.Thread }
			local out: { BotThreadsStore.Thread } = {}
			for _, t in threads:get() do
				if t.status == "running" or t.status == "awaitingInput" or t.status == "open" then
					table.insert(out, t)
				end
			end
			return out
		end)
		local function opening_task(t: TasksStore.Task)
			local held = sections.threads_of(t)
			if #held > 0 then
				props.opening(held[1].chat, held[1].title)
				return
			end
			local id = chat_id:peek()
			if id then
				route.open_session(id)
			end
		end
		return card("panel-room-work-card", {
			heading("panel-room-work", locale.s("panel.room.work"), function(): string
				return tostring(#open_tasks:get() + #open_threads:get())
			end),
			rule(),
			ui.show(function(): boolean
				return #open_tasks:get() == 0 and #open_threads:get() == 0
			end, nothing("panel-room-work-empty", locale.s("panel.room.work_empty"))),
			ui.each(open_tasks, function(t: TasksStore.Task): Node
				return sections.task_row("panel-room", t, opening_task)
			end, {
				key = function(t: TasksStore.Task): string
					return t.id
				end,
				w_full = true,
			}),
			ui.each(open_threads, function(t: BotThreadsStore.Thread): Node
				return sections.thread_row("panel-room", t, function(child: string, title: string)
					props.opening(child, title)
				end)
			end, {
				key = function(t: BotThreadsStore.Thread): string
					return t.id
				end,
				w_full = true,
			}),
			rule(),
			ui.button {
				id = "panel-room-all-threads",
				class = "panel-room-all-threads",
				w_full = true,
				h = 34,
				px = CARD_PAD,
				items = "center",
				bg = "#00000000",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				cursor = "pointer",
				label = locale.s("panel.room.all_threads"),
				on_click = function()
					props.open_kind("bot_threads")
				end,
				ui.text { locale.t("panel.room.all_threads"), grow = 1, min_w = 0, truncate = true, text_size = "$font.size.sm", color = "$text.secondary" },
				ui.div { color = "$text.tertiary", Icon { name = "alt-arrow-right", size = 11 } },
			},
		})
	end

	return ui.column {
		id = "panel-room",
		class = "panel-room",
		w_full = true,
		h_full = true,
		min_h = 0,
		header(),
		ui.scroll {
			id = "panel-room-body",
			w_full = true,
			grow = 1,
			min_h = 0,
			fade = { 8, 8 },
			fade_overflow = true,
			ui.column {
				w_full = true,
				gap = GAP,
				px = "$space.1",
				pb = "$space.3",
				participants_card(),
				work_card(),
			},
		},
	}
end

return M

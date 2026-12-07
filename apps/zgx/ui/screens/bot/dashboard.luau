--!strict
-- The Bot Dashboard (issue #425): the bot whose row in the sidebar was
-- clicked, at `/bot/:id`. It is the bot's operational home — the places its
-- work is read and started from — rather than one chat: its conversations
-- (each with a way into it, and a `+` that makes one more), the threads it
-- started, its tasks (as a list, or a Kanban board grouped by status), its
-- automations, and, behind the gear, the settings the sidepane's own pane
-- draws.
--
-- The surface is the sidepane's (`screens/panel/bot_info`), promoted to a
-- route: the settings groups are read from there, so the two can never say
-- different things, and the cards the Dashboard adds are the pane's own
-- cards (screens/panel/bot_sections) at the page's width.
--
-- Phase 1 of issue #425 leaves the engine's routing alone: the main
-- conversation still receives what it receives today, and the Dashboard
-- lists it as one chat among the others, marked as the bot's main
-- conversation, with the row's own way into it. Nothing breaks, and the
-- conversation is no longer the identity of the bot's row.

local ds = require("@ds")
local Icon = require("@ds/icon")
local IconButton = require("@ds/icon_button").IconButton
local material = require("@ds/material")
local control = require("@ds/control")
local locale = require("@ds/locale")
local route = require("@app/screens/shell/route")
local view = require("@app/screens/shell/view")
local sessions = require("@account/sessions")
local sections = require("@app/screens/panel/bot_sections")
local dashboard = require("@app/screens/panel/bot_dashboard_state")
local BotInfo = require("@app/screens/panel/bot_info")


local PAD = "$space.2"
local GAP = "$space.3"
local SUB = "$font.size.xs"

-- The bot `id` as its row now reads (`WatchBots` moves it).
local function bot_of(id: string?): sessions.Bot?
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

-- A Dashboard row's back row: the chevron and the name are one control, as
-- the pane's own nested views have (issue #164).
local function back_row(id: string, icon_id: string, label_id: string, title: string, spoken: string, to: string, bot: string): Node
	return ui.row {
		id = id,
		class = "bot-dashboard-back-row",
		role = "button",
		focusable = true,
		w_full = true,
		items = "center",
		gap = "$space.1",
		px = PAD,
		py = "$space.1",
		cursor = "pointer",
		focus = control.ring,
		color = "$text.tertiary",
		hover = { color = "$text.primary" },
		label = spoken,
		on_click = function()
			dashboard.show(bot, to)
		end,
		on_key = function(e: any): boolean?
			if (e.key == "Enter" or e.key == " ") and not (e.cmd or e.ctrl or e.alt) then
				dashboard.show(bot, to)
				return true
			end
			return nil
		end,
		ui.div {
			id = icon_id,
			w = 22,
			h = 22,
			shrink = 0,
			items = "center",
			justify = "center",
			Icon { name = "alt-arrow-left", size = 14 },
		},
		ui.text { id = label_id, title, text_size = SUB, weight = "$font.weight.medium" },
	}
end

-- A Dashboard as the shell mounts it: the bot it is of, and how a thread's
-- child chat is opened from its rows.
export type Props = {
	bot: string,
	-- The view the Dashboard shows: its home, its settings, its archive, or
	-- one task's detail.
	opening: (child: string, title: string) -> (),
}

-- A chat opened from the Dashboard: it is the chat's own route, and the
-- panel stands beside it as it was left for that chat.
local function open_chat(id: string)
	route.open_session(id)
end

-- The gear, and the words beside it: the Dashboard's own settings, entered
-- and left by the same control the pane's gear is.
local function header(b: sessions.Bot): Node
	local function in_settings(): boolean
		return dashboard.of(b.id) == dashboard.SETTINGS
	end
	return ui.row {
		id = "bot-dashboard-head",
		w_full = true,
		items = "center",
		gap = "$space.2",
		px = PAD,
		pt = "$space.2",
		pb = "$space.1",
		ds.Avatar { seed = b.id, size = 32, label = b.name },
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			ui.text {
				b.name,
				w_full = true,
				truncate = true,
				text_size = "$font.size.lg",
				weight = "$font.weight.semibold",
				color = "$text.primary",
			},
			ui.text {
				function(): string
					local parts = { `@{b.handle}` }
					for _, d in sessions.devices:get() do
						if d.id == b.device then
							table.insert(parts, d.name)
						end
					end
					return table.concat(parts, " · ")
				end,
				w_full = true,
				truncate = true,
				text_size = SUB,
				color = "$text.tertiary",
			},
		},
		-- (Its main conversation, one link: the legacy chat Phase 1 keeps
		-- reachable until Phase 3 removes its role — issue #425.)
		ui.show(function(): boolean
			return b.conversation ~= nil and b.conversation ~= ""
		end, function(): Node
			return ui.button {
				id = "bot-dashboard-main-chat",
				class = "bot-dashboard-main-chat",
				h = 26,
				px = "$space.2",
				items = "center",
				gap = "$space.1",
				rounded = "$radius.md",
				bg = "$zeron.settings.tint",
				hover = { bg = "$hover" },
				focus = control.ring,
				cursor = "pointer",
				label = locale.s("bot_dashboard.open_main"),
				on_click = function()
					local id = b.conversation
					if id then
						open_chat(id)
					end
				end,
				ui.div { color = "$text.tertiary", Icon { name = "chat-round-line", size = 12 } },
				ui.text {
					locale.t("bot_dashboard.main_chat"),
					text_size = SUB,
					color = "$text.secondary",
				},
			}
		end),
		IconButton {
			id = "bot-dashboard-gear",
			icon = "settings",
			label = locale.s("panel.bot_info.gear"),
			size = "sm",
			tone = "quiet",
			lit = in_settings,
			on_click = function()
				dashboard.show(b.id, if in_settings() then dashboard.HOME else dashboard.SETTINGS)
			end,
		},
	}
end

-- One more conversation of the bot: `NewBotChat` (the sidebar's `+`), opened
-- on its own route once the engine has it.
local new_chat_making: { [string]: boolean } = {}
local function new_chat(bot: string)
	if new_chat_making[bot] then
		return
	end
	new_chat_making[bot] = true
	local function done()
		new_chat_making[bot] = nil
	end
	sessions.new_bot_chat(bot):after(function(chat: any)
		done()
		if type(chat) == "string" and chat ~= "" then
			open_chat(chat)
		end
	end, done)
end

-- The home: the bot's conversations, threads, tasks and automations, one
-- card each (the pane's own surface, at the page's width).
local function home(b: sessions.Bot): Node
	local function bot(): sessions.Bot?
		return b
	end
	return ui.column {
		id = "bot-dashboard-home",
		w_full = true,
		gap = GAP,
		-- (The `+`: one more conversation of it, the sidebar's own
		-- `NewBotChat` — issue #180 — so both make the same thing.)
		ui.row {
			id = "bot-dashboard-new-chat-row",
			w_full = true,
			items = "center",
			justify = "end",
			px = PAD,
			ui.button {
				id = "bot-dashboard-new-chat",
				class = "bot-dashboard-new-chat",
				h = 28,
				px = "$space.2",
				items = "center",
				gap = "$space.1",
				rounded = "$radius.md",
				bg = "$zeron.settings.tint",
				hover = { bg = "$hover" },
				focus = control.ring,
				cursor = "pointer",
				label = locale.s("bot_dashboard.new_chat"),
				on_click = function()
					new_chat(b.id)
				end,
				ui.div { color = "$text.secondary", Icon { name = "plus", size = 12 } },
				ui.text {
					locale.t("bot_dashboard.new_chat"),
					text_size = SUB,
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
			},
		},
		sections.Conversations {
			bot = bot,
			main = b.conversation,
			opening = function(id: string, _title: string)
				open_chat(id)
			end,
		},
		sections.Threads {
			bot = bot,
			opening = function(child: string, title: string)
				-- (A thread's child chat is the bot's own execution context:
				-- opening it opens that chat, as the pane's archive rows do
				-- through a lane tab. The Dashboard is where they are
				-- listed; the chat itself is a session route.)
				_ = title
				open_chat(child)
			end,
		},
		ui.row {
			id = "bot-dashboard-tasks-head",
			w_full = true,
			items = "center",
			justify = "end",
			px = PAD,
			gap = "$space.1",
			ui.button {
				id = "bot-dashboard-tasks-view",
				class = "bot-dashboard-tasks-view",
				h = 24,
				px = "$space.2",
				items = "center",
				gap = "$space.1",
				rounded = "$radius.md",
				bg = "$zeron.settings.tint",
				hover = { bg = "$hover" },
				focus = control.ring,
				cursor = "pointer",
				label = function(): string
					return if dashboard.board:get() then locale.s("bot_dashboard.show_list") else locale.s("bot_dashboard.show_board")
				end,
				on_click = function()
					dashboard.board:set(not dashboard.board:peek())
				end,
				ui.div {
					color = "$text.secondary",
					Icon {
						name = function(): Icon.Name
							return if dashboard.board:get() then "list" else "split-columns"
						end,
						size = 12,
					},
				},
				ui.text {
					function(): string
						return if dashboard.board:get() then locale.s("bot_dashboard.show_list") else locale.s("bot_dashboard.show_board")
					end,
					text_size = SUB,
					color = "$text.secondary",
				},
			},
		},
		sections.Tasks {
			bot = bot,
			board = function(): boolean
				return dashboard.board:get()
			end,
			opening = function(id: string)
				dashboard.show(b.id, dashboard.task(id))
			end,
		},
		sections.Automations { bot = bot },
	}
end

-- One task's detail, on the Dashboard's page: the pane's own card, read
-- from the bot's tasks, with the way back to them above it.
local function task_view(b: sessions.Bot, task_id: string): Node
	local found = ui.computed(function(): any
		for _, t in sections.tasks_of_bot(b) do
			if t.id == task_id then
				return t
			end
		end
		return nil
	end)
	local now = found:get()
	local rows: { Node } = {
		back_row(
			"bot-dashboard-task-back",
			"bot-dashboard-task-back-icon",
			"bot-dashboard-task-back-label",
			locale.s("panel.bot_info.tasks"),
			locale.s("panel.bot_info.task.back"),
			dashboard.HOME,
			b.id
		),
	}
	if now == nil then
		table.insert(rows, sections.card("bot-dashboard-task-card", {
			sections.padded(sections.nothing("bot-dashboard-task-gone", locale.s("panel.bot_info.task.gone"))),
		}))
		return ui.column { id = "bot-dashboard-task", w_full = true, gap = GAP, table.unpack(rows) }
	end
	local meta: { Node } = {}
	local function field(label: string, value: string): Node
		return ui.column {
			w_full = true,
			gap = "$zeron.space.hair",
			py = ui.raw(6, "a field stands a little taller than the rows around it"),
			ui.text { label, w_full = true, text_size = SUB, color = "$text.tertiary" },
			ui.text { value, w_full = true, wrap = true, text_size = "$font.size.sm", color = "$text.primary" },
		}
	end
	if now.workflow ~= nil and now.workflow ~= "" then
		table.insert(meta, field(locale.s("panel.bot_info.task.workflow"), now.workflow))
	end
	if now.stage ~= nil and now.stage ~= "" then
		table.insert(meta, field(locale.s("panel.bot_info.task.stage"), now.stage))
	end
	table.insert(meta, field(locale.s("panel.bot_info.task.started"), sections.at_word(now.created) or ""))
	table.insert(meta, field(locale.s("panel.bot_info.task.moved"), sections.at_word(now.updated) or ""))
	local criteria: { Node } = {}
	for i, line in now.criteria or {} do
		table.insert(criteria, ui.row {
			w_full = true,
			gap = "$zeron.space.tight",
			items = "start",
			py = ui.raw(2, "a line of the list"),
			ui.text { `{i}.`, shrink = 0, text_size = SUB, color = "$text.tertiary", tabular = true },
			ui.text { line, grow = 1, min_w = 0, wrap = true, text_size = SUB, color = "$text.primary" },
		})
	end
	local threads: { Node } = {}
	for _, t in sections.threads_of(now) do
		table.insert(threads, sections.thread_row("bot-dashboard-task", t, function(child: string)
			open_chat(child)
		end))
	end
	table.insert(rows, sections.card("bot-dashboard-task-card", {
		ui.column {
			w_full = true,
			px = PAD,
			py = "$space.2",
			gap = "$space.1",
			ui.text {
				now.title,
				w_full = true,
				wrap = true,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
		},
		sections.rule(),
		ui.column { w_full = true, px = PAD, table.unpack(meta) },
		sections.rule(),
		sections.heading("bot-dashboard-task-criteria", locale.s("panel.bot_info.task.criteria"), function(): string
			return tostring(#criteria)
		end),
		ui.show(function(): boolean
			return #criteria == 0
		end, sections.padded(sections.nothing("bot-dashboard-task-criteria-none", locale.s("panel.bot_info.task.criteria_none")))),
		ui.column { w_full = true, px = PAD, pb = "$space.2", table.unpack(criteria) },
		sections.rule(),
		sections.heading("bot-dashboard-task-threads", locale.s("panel.bot_info.task.threads"), function(): string
			return tostring(#threads)
		end),
		ui.show(function(): boolean
			return #threads == 0
		end, sections.padded(sections.nothing("bot-dashboard-task-threads-none", locale.s("panel.bot_info.task.threads_none")))),
		ui.column { w_full = true, table.unpack(threads) },
	}))
	return ui.column { id = "bot-dashboard-task", w_full = true, gap = GAP, table.unpack(rows) }
end

return function(props: Props): Node
	local b = bot_of(props.bot)
	if b == nil then
		return ui.column {
			id = "bot-dashboard",
			w_full = true,
			h_full = true,
			pt = ui.raw(44, "under the title bar's strip"),
			px = "$space.5",
			py = "$space.4",
			ds.EmptyState {
				icon = "users-group-rounded",
				size = "sm",
				fill = true,
				title = locale.t("bot_dashboard.missing"),
				body = locale.t("bot_dashboard.missing_body"),
			},
		}
	end
	-- (Which view the Dashboard shows is the store's, followed: a click on its
	-- gear or one of its tasks turns it where it stands — issue #425.)
	local function which(): string
		return dashboard.of(b.id)
	end
	local function content(now: string): Node
		local task_id = dashboard.task_id(now)
		if task_id then
			return task_view(b, task_id)
		end
		if now == dashboard.SETTINGS then
			return ui.column {
				id = "bot-dashboard-settings-view",
				w_full = true,
				gap = GAP,
				back_row(
					"bot-dashboard-back",
					"bot-dashboard-back-icon",
					"bot-dashboard-back-label",
					locale.s("panel.bot_info.settings"),
					locale.s("panel.bot_info.back"),
					dashboard.HOME,
					b.id
				),
				BotInfo.Settings { bot = b },
			}
		end
		return home(b)
	end
	return ui.column {
		id = "bot-dashboard",
		class = "bot-dashboard",
		w_full = true,
		h_full = true,
		-- (Under the title bar's strip, as every page is: the Dashboard is a
		-- page of its own, not a chat's.)
		pt = ui.raw(44, "under the title bar's strip"),
		ui.column {
			id = "bot-dashboard-page",
			w_full = true,
			h_full = true,
			gap = "$space.2",
			bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
			overflow = "hidden",
			header(b),
			ui.scroll {
				id = "bot-dashboard-body",
				w_full = true,
				grow = 1,
				min_h = 0,
				fade = { 8, 8 },
				fade_overflow = true,
				ui.column {
					w_full = true,
					gap = GAP,
					px = "$space.3",
					pb = "$space.4",
					ui.presence(which, content, { w_full = true }),
				},
			},
		},
	}
end

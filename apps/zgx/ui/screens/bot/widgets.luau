--!strict
-- The default Bot Dashboard as a responsive grid of widgets (issue #678,
-- phase 1): an overview of the whole bot rather than lists of its parts.
--
-- The widgets that current data can draw honestly:
--
--   kpi          counts and states of active threads, chats, tasks and
--                automations; each cell opens the thing it counts
--                when there is somewhere natural to go
--   tasks        the bot's tasks as the five-column Kanban board
--   automations  a summary of what wakes the bot, next run, and last result
--
-- Token/cost and GitHub widgets are later phases: no placeholder numbers are
-- drawn here. The layout (order, 1..6 column span, hidden) is the person's
-- device setting, kept per bot in ui.persist, and is edited live in edit mode
-- and committed on Done. The bot's own dashboard.luau (ADR 0074 #8) is a
-- separate seam and never sees this state.

local ds = require("@ds")
local Icon = require("@ds/icon")
local badge = require("@ds/badge")
local control = require("@ds/control")
local locale = require("@ds/locale")
local material = require("@ds/material")
local people = require("@ds/people")
local status = require("@ds/status")
local sections = require("@app/screens/panel/bot_sections")
local sessions = require("@account/sessions")
local AutomationsStore = require("@account/automations")
local UsageStore = require("@account/usage")
local SharedBotsStore = require("@account/shared_bots")
local dashboards = require("@account/dashboards")

local M = {}

type Entry = { id: string, span: number, hidden: boolean, height: number, plugin: string?, widget: string? }

local SUB = "$font.size.xs"
local COLUMNS = 6
local NARROW = 720
local GAP = "$space.3"
-- Each widget's cap on its body height, in points (issue #686): content taller
-- than this scrolls inside the widget instead of growing the Dashboard.
local MIN_HEIGHT = 160
local MAX_HEIGHT = 800
local HEIGHT_STEP = 40

local CATALOG: { { id: string, span: number, height: number } } = {
	{ id = "kpi", span = 6, height = 280 },
	{ id = "tasks", span = 6, height = 420 },
	{ id = "automations", span = 3, height = 300 },
	{ id = "usage", span = 3, height = 300 },
	{ id = "shared_members", span = 3, height = 480 },
}

local usage_range = ui.state("bot_dashboard_usage_days", 30)

local function clamp_height(height: number): number
	return math.clamp(math.floor(height), MIN_HEIGHT, MAX_HEIGHT)
end

local function plugin_key(plugin: string, widget: string): string
	return `plugin-{plugin}-{widget}`
end

-- When an automation next fires, in words: "in 2h", or "due now" when it is
-- under a minute away or overdue (never "in now").
local function next_when(at: number): string
	local ahead = at - os.time()
	if ahead < 60 then
		return locale.s("automations.due_now")
	end
	return locale.s("automations.in", { age = status.ago(ahead) })
end

local function known_builtin(id: string): boolean
	for _, w in CATALOG do
		if w.id == id then
			return true
		end
	end
	return false
end

local function default_list(): { Entry }
	local out: { Entry } = {}
	for _, w in CATALOG do
		table.insert(out, { id = w.id, span = w.span, hidden = false, height = w.height })
	end
	return out
end

-- Whatever was saved, made whole: built-in widgets this build knows, and
-- plugin widgets it kept (even while their plugin is off, so the person's
-- placement is there again when it comes back), each once, with any built-in
-- widget a later build adds filled in at its default place. Plugin widgets
-- are never added to the default layout.
local function normalize(list: any): { Entry }
	local out: { Entry } = {}
	local seen: { [string]: boolean } = {}
	if type(list) == "table" then
		for _, e in ipairs(list) do
			if type(e) == "table" and type(e.id) == "string" then
				local plugin: string? = nil
				local widget: string? = nil
				if type(e.plugin) == "string" and string.match(e.plugin, "^[%w%-_]+$") and type(e.widget) == "string" and string.match(e.widget, "^[%w%-_]+$") then
					plugin = e.plugin
					widget = e.widget
				elseif not known_builtin(e.id) then
					continue
				end
				local id = if plugin and widget then plugin_key(plugin, widget) else e.id
				if not seen[id] then
					seen[id] = true
					local span = tonumber(e.span) or 3
					local height = tonumber(e.height) or 300
					table.insert(out, {
						id = id,
						span = math.clamp(math.floor(span), 1, COLUMNS),
						hidden = e.hidden == true,
						height = clamp_height(height),
						plugin = plugin,
						widget = widget,
					})
				end
			end
		end
	end
	for _, w in CATALOG do
		if not seen[w.id] then
			table.insert(out, { id = w.id, span = w.span, hidden = false, height = w.height })
		end
	end
	return out
end

-- Each plugin widget in the Dashboard's add palette, as Crosspond's plugin
-- host lists them (`plugins.widgets`), read again as a plugin loads, changes
-- its words or turns off.
local plugin_widgets_shared = ui.shared("plugins.widgets", {} :: { any })
local plugin_widgets = ui.computed(function(): { { id: string, plugin: string, widget: string, title: string, description: string, plugin_name: string, span: number, height: number } }
	local out = {}
	for _, w in (plugin_widgets_shared:get() or {}) do
		if type(w) == "table" and type(w.plugin) == "string" and string.match(w.plugin, "^[%w%-_]+$") and type(w.id) == "string" and string.match(w.id, "^[%w%-_]+$") then
			table.insert(out, {
				id = plugin_key(w.plugin, w.id),
				plugin = w.plugin,
				widget = w.id,
				title = tostring(w.title or w.id),
				description = if type(w.description) == "string" then w.description else "",
				plugin_name = tostring(w.plugin_name or w.plugin),
				span = math.clamp(math.floor(tonumber(w.span) or 3), 1, COLUMNS),
				height = clamp_height(tonumber(w.height) or 300),
			})
		end
	end
	return out
end)

local function plugin_meta(id: string): any
	for _, w in plugin_widgets:get() do
		if w.id == id then
			return w
		end
	end
	return nil
end

local function default_height(id: string): number
	for _, w in CATALOG do
		if w.id == id then
			return w.height
		end
	end
	local plugin = plugin_meta(id)
	return if plugin then plugin.height else 300
end

local function title_of(id: string): string
	return locale.s(`bot_dashboard.widgets.title.{id}`)
end

local function title_of_entry(e: Entry): string
	if e.plugin then
		local meta = plugin_meta(e.id)
		return if meta then meta.title else e.id
	end
	return title_of(e.id)
end

-- Per bot on this device: saved layouts, plus the draft an edit session works
-- on. The draft is not persisted until Done.
local layouts = ui.persist("bot_dashboard_widget_layouts", {} :: { [string]: { Entry } })
local editing = ui.state("bot_dashboard_widget_editing", nil :: string?)
local drafts = ui.state("bot_dashboard_widget_drafts", {} :: { [string]: { Entry } })
local palette_open = ui.state("bot_dashboard_widget_palette", false)

local function saved_for(bot: string): { Entry }
	return normalize(layouts:get()[bot])
end

local function draft_for(bot: string): { Entry }
	return normalize(drafts:get()[bot] or layouts:get()[bot])
end

local function start_edit(bot: string)
	drafts:set_key(bot, normalize(layouts:peek()[bot]))
	editing:set(bot)
	palette_open:set(false)
end

local function finish_edit(bot: string)
	local now = normalize(drafts:peek()[bot] or layouts:peek()[bot])
	layouts:set_key(bot, now)
	editing:set(nil)
	palette_open:set(false)
end

local function update_draft(bot: string, fn: ({ Entry }) -> { Entry })
	local out = fn(draft_for(bot))
	drafts:set_key(bot, out)
end

local function set_entry(bot: string, id: string, fn: (Entry) -> Entry)
	update_draft(bot, function(list: { Entry }): { Entry }
		local out: { Entry } = {}
		for _, e in list do
			if e.id == id then
				table.insert(out, fn(e))
			else
				table.insert(out, e)
			end
		end
		return out
	end)
end

local function adjust_height(bot: string, id: string, delta: number)
	set_entry(bot, id, function(e: Entry): Entry
		return {
			id = e.id,
			span = e.span,
			hidden = e.hidden,
			height = clamp_height(e.height + delta),
			plugin = e.plugin,
			widget = e.widget,
		}
	end)
end

local function move_relative(list: { Entry }, from_id: string, to_id: string, after: boolean): { Entry }
	local out: { Entry } = {}
	local moved: Entry? = nil
	for _, e in list do
		if e.id == from_id then
			moved = e
		else
			table.insert(out, e)
		end
	end
	if moved == nil then
		return out
	end
	local at = #out + 1
	for i, e in out do
		if e.id == to_id then
			at = if after then i + 1 else i
			break
		end
	end
	table.insert(out, at, moved)
	return out
end

local function move_by(bot: string, id: string, dir: number)
	update_draft(bot, function(list: { Entry }): { Entry }
		local visible: { Entry } = {}
		for _, e in list do
			if not e.hidden then
				table.insert(visible, e)
			end
		end
		local at = 0
		for i, e in visible do
			if e.id == id then
				at = i
				break
			end
		end
		local target = visible[at + dir]
		if target == nil then
			return list
		end
		return move_relative(list, id, target.id, dir > 0)
	end)
end

-- A vertical scroll whose viewport is its content's height, up to max_h: a
-- short widget stays as tall as what it shows, while a long one stops at its
-- cap and scrolls the rest inside (issue #686). (ui.scroll itself defaults to
-- 240 points, so the content is measured and the viewport given that height.)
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

local function add_widget(bot: string, id: string)
	update_draft(bot, function(list: { Entry }): { Entry }
		local found = false
		local out: { Entry } = {}
		for _, e in list do
			if e.id == id then
				found = true
				table.insert(out, { id = e.id, span = e.span, hidden = false, height = e.height, plugin = e.plugin, widget = e.widget })
			else
				table.insert(out, e)
			end
		end
		if not found then
			local span, height, plugin, widget = 3, 300, nil, nil
			for _, w in CATALOG do
				if w.id == id then
					span, height = w.span, w.height
				end
			end
			local meta = plugin_meta(id)
			if meta then
				span, height, plugin, widget = meta.span, meta.height, meta.plugin, meta.widget
			end
			table.insert(out, { id = id, span = span, hidden = false, height = height, plugin = plugin, widget = widget })
		end
		return out
	end)
end

-- The Dashboard header's way into edit mode: next to the gear, and only
-- when the default Dashboard is the one showing (a bot's own script hides it).
function M.EditButton(props: { bot: string }): Node
	local function is_editing(): boolean
		return editing:get() == props.bot
	end
	local function shown(): boolean
		local now = dashboards.of(props.bot)
		return not (now ~= nil and now.state == "ready" and now.tree ~= nil)
	end
	return ui.show(shown, function(): Node
		return ui.button {
			id = "bot-dashboard-edit",
			class = "bot-dashboard-edit",
			h = 28,
			px = "$space.2",
			items = "center",
			gap = "$space.1",
			rounded = "$radius.md",
			bg = function(): string
				return if is_editing() then "$zeron.selected.flat.bg" else "$zeron.settings.tint"
			end,
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = control.ring,
			cursor = "pointer",
			label = function(): string
				return if is_editing() then locale.s("bot_dashboard.widgets.editing") else locale.s("bot_dashboard.widgets.edit")
			end,
			on_click = function()
				if editing:peek() == props.bot then
					finish_edit(props.bot)
				else
					start_edit(props.bot)
				end
			end,
			ui.div { color = "$text.secondary", Icon { name = "pen", size = 12 } },
			ui.text {
				function(): string
					return if is_editing() then locale.s("bot_dashboard.widgets.editing") else locale.s("bot_dashboard.widgets.edit")
				end,
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
		}
	end)
end

local function day_start(now: number): number
	local d: any = os.date("*t", now)
	return os.time({ year = d.year, month = d.month, day = d.day, hour = 0, min = 0, sec = 0 })
end

-- The bot's conversations as the KPI counts them: its person-facing chats
-- without the person's ones that still have nothing said in them (issue
-- #672's rule, kept here so this widget does not depend on that branch;
-- a bot-opened empty chat counts, issue #894).
local function visible_chats(b: sessions.Bot): { sessions.Chat }
	local out: { sessions.Chat } = {}
	local any: any = sections
	if type(any.visible_chats_of) == "function" then
		return any.visible_chats_of(b)
	end
	for _, c in sections.chats_of(b) do
		local chat: any = c
		if chat.empty ~= true or chat.created_by_chat ~= nil then
			table.insert(out, c)
		end
	end
	return out
end

local function kpi_cell(props: {
	id: string,
	title: string,
	number: () -> string,
	unit: () -> string,
	sub: () -> string,
	on_click: (() -> ())?,
}): Node
	local children: { Node } = {
		ui.text {
			props.title,
			w_full = true,
			truncate = true,
			text_size = SUB,
			weight = "$font.weight.medium",
			color = "$text.tertiary",
		},
		ui.row {
			w_full = true,
			items = "baseline",
			gap = "$space.1",
			ui.text {
				id = props.id .. "-num",
				props.number,
				text_size = "$font.size.xl",
				line_height = "$font.line.xl",
				weight = "$font.weight.semibold",
				tabular = true,
				color = "$text.primary",
			},
			ui.text {
				props.unit,
				text_size = SUB,
				color = "$text.secondary",
			},
		},
		ui.text {
			id = props.id .. "-sub",
			props.sub,
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
	}
	local out: { [any]: any } = {
		id = props.id,
		class = "bot-dashboard-kpi-cell",
		grow = 1,
		basis = 132,
		min_w = 120,
		direction = "column",
		items = "start",
		gap = "$zeron.space.hair",
		px = "$space.2",
		py = "$space.2",
		rounded = "$radius.md",
	}
	for i, ch in children do
		out[i] = ch
	end
	if props.on_click then
		out.bg = "#00000000"
		out.hover = { bg = "$hover" }
		out.active = { bg = "$pressed" }
		out.focus = control.ring
		out.cursor = "pointer"
		out.label = props.title
		out.on_click = props.on_click
		return ui.button(out)
	end
	out.bg = "#00000000"
	return ui.column(out)
end

local function kpi_widget(
	bot: string,
	new_chat: () -> (),
	opening_chat: (id: string, title: string) -> (),
	height: () -> number
): Node
	local m = ui.computed(function(): any
		local b = sections.live_bot(bot)
		if b == nil then
			return {
				threads = { active = 0, working = 0, input = 0, chat = nil, title = "" },
				chats = { count = 0, unread = 0, today = 0, first = nil },
				tasks = { total = 0, open = 0, progress = 0, waiting = 0, done = 0 },
				automations = { total = 0, active = 0, stopped = 0, next = locale.s("bot_dashboard.widgets.no_next") },
			}
		end

		local threads = sections.threads_of_bot(b)
		local active_threads, working, input = 0, 0, 0
		local first_thread: any = nil
		for _, t in threads do
			if t.status == "running" or t.status == "awaitingInput" then
				active_threads += 1
				if t.status == "running" then
					working += 1
				else
					input += 1
				end
				if first_thread == nil then
					first_thread = t
				end
			end
		end

		local chats = visible_chats(b)
		local unread, today = 0, 0
		local start = day_start(os.time())
		for _, c in chats do
			unread += c.unread or 0
			if (c.updated or 0) >= start then
				today += 1
			end
		end

		local tasks = sections.tasks_of_bot(b)
		local open, progress, waiting, done = 0, 0, 0, 0
		for _, t in tasks do
			if t.status == "open" or t.status == "inProgress" or t.status == "waitingUser" then
				open += 1
			end
			if t.status == "inProgress" then
				progress += 1
			elseif t.status == "waitingUser" then
				waiting += 1
			elseif t.status == "done" then
				done += 1
			end
		end

		AutomationsStore.follow(b.id, AutomationsStore.stamp_bot(b.id))
		local automations = AutomationsStore.of(b.id)
		local auto_active, auto_stopped = 0, 0
		local next_at = math.huge
		for _, a in automations do
			local live = a.status == "active" and not a.paused
			if live then
				auto_active += 1
				if a.next > 0 and a.next < next_at then
					next_at = a.next
				end
			else
				auto_stopped += 1
			end
		end
		local next_word = if next_at < math.huge
			then next_when(next_at)
			else locale.s("bot_dashboard.widgets.no_next")

		return {
			threads = {
				active = active_threads,
				working = working,
				input = input,
				chat = if first_thread then first_thread.chat else nil,
				title = if first_thread then first_thread.title else "",
			},
			chats = { count = #chats, unread = unread, today = today, first = chats[1] },
			tasks = { total = #tasks, open = open, progress = progress, waiting = waiting, done = done },
			automations = { total = #automations, active = auto_active, stopped = auto_stopped, next = next_word },
		}
	end)

	return sections.card("bot-dashboard-kpi-card", {
		sections.heading("bot-dashboard-kpi", title_of("kpi"), function(): string
			return locale.s("bot_dashboard.widgets.kpi_caption")
		end),
		sections.rule(),
		CappedScroll {
			scroll_id = "bot-dashboard-widget-kpi-scroll",
			max_h = height,
			ui.row {
					id = "bot-dashboard-kpi-cells",
					w_full = true,
					gap = 0,
					items = "stretch",
					flex_wrap = true,
			kpi_cell {
				id = "bot-dashboard-kpi-threads",
				title = locale.s("bot_dashboard.widgets.kpi.threads"),
				number = function(): string
					return tostring(m:get().threads.active)
				end,
				unit = function(): string
					return ""
				end,
				sub = function(): string
					local t = m:get().threads
					return locale.s("bot_dashboard.widgets.kpi.threads_sub", { working = t.working, input = t.input })
				end,
				on_click = function()
					local t = m:peek().threads
					if t.chat then
						opening_chat(t.chat, t.title)
					end
				end,
			},
			kpi_cell {
				id = "bot-dashboard-kpi-chats",
				title = locale.s("bot_dashboard.widgets.kpi.chats"),
				number = function(): string
					return tostring(m:get().chats.count)
				end,
				unit = function(): string
					return locale.s("bot_dashboard.widgets.kpi.chats_unit")
				end,
				sub = function(): string
					local c = m:get().chats
					return locale.s("bot_dashboard.widgets.kpi.chats_sub", { unread = c.unread, today = c.today })
				end,
				on_click = function()
					local c = m:peek().chats.first
					if c then
						opening_chat(c.id, c.title or "")
					end
				end,
			},
			kpi_cell {
				id = "bot-dashboard-kpi-tasks",
				title = locale.s("bot_dashboard.widgets.kpi.tasks"),
				number = function(): string
					return tostring(m:get().tasks.total)
				end,
				unit = function(): string
					return locale.s("bot_dashboard.widgets.kpi.tasks_unit", { open = m:get().tasks.open })
				end,
				sub = function(): string
					local t = m:get().tasks
					return locale.s("bot_dashboard.widgets.kpi.tasks_sub", { progress = t.progress, waiting = t.waiting, done = t.done })
				end,
			},
			kpi_cell {
				id = "bot-dashboard-kpi-automations",
				title = locale.s("bot_dashboard.widgets.kpi.automations"),
				number = function(): string
					return tostring(m:get().automations.total)
				end,
				unit = function(): string
					return locale.s("bot_dashboard.widgets.kpi.automations_unit")
				end,
				sub = function(): string
					local a = m:get().automations
					return locale.s("bot_dashboard.widgets.kpi.automations_sub", { active = a.active, stopped = a.stopped, next = a.next })
				end,
			},
		},
		sections.rule(),
		ui.row {
			id = "bot-dashboard-kpi-foot",
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = "$space.2",
			py = "$space.1",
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
				on_click = new_chat,
				ui.div { color = "$text.secondary", Icon { name = "plus", size = 12 } },
				ui.text {
					locale.t("bot_dashboard.new_chat"),
					text_size = SUB,
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
			},
		},
	},
	})
end

local function tasks_widget(bot: string, opening_task: (id: string) -> (), height: () -> number): Node
	return sections.Tasks {
		bot = function(): sessions.Bot?
			return sections.live_bot(bot)
		end,
		board = function(): boolean
			return true
		end,
		opening = opening_task,
		max_h = height,
		scroll_id = "bot-dashboard-widget-tasks-scroll",
	}
end

local function automation_widget(bot: string, height: () -> number): Node
	local listed = ui.computed(function(): { AutomationsStore.Row }
		local b = sections.live_bot(bot)
		if b == nil then
			return {}
		end
		AutomationsStore.follow(b.id, AutomationsStore.stamp_bot(b.id))
		return AutomationsStore.of(b.id)
	end)
	local function row(r: AutomationsStore.Row): Node
		local active = r.status == "active" and not r.paused
		local word = if r.status == "paused"
			then locale.s("automations.paused")
			elseif r.status == "held"
				then locale.s("automations.held")
				elseif r.status == "blocked"
					then locale.s("automations.blocked")
					else locale.s("automations.active")
		local tone: badge.Tone = if active
			then "success"
			elseif r.status == "blocked"
				then "danger"
				elseif r.status == "paused" or r.status == "held"
					then "warning"
					else "neutral"
		local kind: status.Kind = if active
			then "done"
			elseif r.status == "blocked"
				then "failed"
				else "queued"
		return ui.row {
			id = `automation-{r.id}`,
			class = "automation-row bot-dashboard-automation-summary",
			w_full = true,
			min_h = 44,
			px = "$space.2",
			py = "$space.1",
			items = "center",
			gap = "$space.2",
			ui.div { shrink = 0, status.StatusDot { kind = kind, size = 8 } },
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.text {
					r.name,
					w_full = true,
					truncate = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.text {
					function(): string
						local parts: { string } = { r.trigger }
						if r.next > 0 then
							local when = next_when(r.next)
							table.insert(parts, locale.s("bot_dashboard.widgets.automation_next", { when = when }))
						end
						if r.lastStatus == "completed" and r.lastAt > 0 then
							local when = locale.s("automations.ago", { age = status.ago(math.max(0, os.time() - r.lastAt)) })
							table.insert(parts, locale.s("bot_dashboard.widgets.automation_last_ok", { when = when }))
						elseif r.lastStatus == "failed" and r.lastAt > 0 then
							local when = locale.s("automations.ago", { age = status.ago(math.max(0, os.time() - r.lastAt)) })
							table.insert(parts, locale.s("automations.last_failed", { when = when }))
						end
						return table.concat(parts, " · ")
					end,
					w_full = true,
					truncate = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
			badge.Badge { word, tone = tone, size = "sm", shape = "pill" },
		}
	end
	return sections.card("bot-dashboard-automations-card", {
		sections.heading("bot-dashboard-automations", locale.s("bot_dashboard.automations"), function(): string
			return tostring(#listed:get())
		end),
		sections.rule(),
		CappedScroll {
			scroll_id = "bot-dashboard-widget-automations-scroll",
			max_h = height,
			ui.show(function(): boolean
				return #listed:get() == 0
			end, sections.padded(sections.nothing("bot-dashboard-automations-empty", locale.s("bot_dashboard.automations_empty")))),
			ui.show(function(): boolean
				return #listed:get() > 0
			end, ui.each(listed, row, {
				key = function(r: AutomationsStore.Row): string
					return r.id
				end,
				w_full = true,
			})),
		},
	})
end

-- A member's model as the shared profile reported it: the model name, with
-- its harness only when the model name does not already say it. A member who
-- has not reported a model is never guessed at.
local function shared_model_text(row: SharedBotsStore.Row): string
	if row.model == nil or row.model == "" then
		return locale.s("bot_dashboard.widgets.shared_members.model_unknown")
	end
	local harness = row.harness
	if harness ~= nil and harness ~= "" then
		local lower_model = string.lower(row.model)
		if string.find(lower_model, string.lower(harness), 1, true) == nil then
			return `{row.model} · {harness}`
		end
	end
	return row.model
end

local function shared_error_text(err: any): string
	if type(err) == "string" then
		return err
	end
	if type(err) == "table" then
		return err.message or err.error or tostring(err)
	end
	return tostring(err)
end

local function shared_track(result: any, ok: (any) -> (), bad: (any) -> ())
	if result ~= nil and type(result) == "table" and result.after ~= nil then
		result:after(ok, bad)
	else
		bad({ message = "shared bots: the engine did not answer" })
	end
end

local SharedMembersWidget = ui.component(function(props: {
	bot: string,
	height: () -> number,
	opening_chat: (id: string, title: string) -> (),
}): Node
	local bot = props.bot
	local doc = ui.computed(function(): SharedBotsStore.SharedBot?
		return SharedBotsStore.for_bot(bot)
	end)
	local active = ui.computed(function(): { SharedBotsStore.Row }
		return SharedBotsStore.rows(doc:get(), "active")
	end)
	local revoked = ui.computed(function(): { SharedBotsStore.Row }
		return SharedBotsStore.rows(doc:get(), "revoked")
	end)
	local rooms = ui.computed(function(): { SharedBotsStore.SharedRoom }
		return SharedBotsStore.rooms(doc:get())
	end)
	local selected_room = ui.use_state("")
	local current_room_id = ui.computed(function(): string
		local list = rooms:get()
		local chosen = selected_room:get()
		for _, room in list do
			if room.id == chosen then
				return room.id
			end
		end
		for _, room in list do
			if room.archivedAt == nil then
				return room.id
			end
		end
		return if list[1] then list[1].id else "shared"
	end)
	local log = ui.computed(function(): { SharedBotsStore.Message }
		return SharedBotsStore.room_messages(doc:get(), current_room_id:get())
	end)
	local pending = ui.computed(function(): { SharedBotsStore.OutboxItem }
		return SharedBotsStore.outbox_items(doc:get(), "pending")
	end)
	local blocked = ui.computed(function(): { SharedBotsStore.OutboxItem }
		return SharedBotsStore.outbox_items(doc:get(), "blocked")
	end)
	local links = ui.computed(function(): { SharedBotsStore.Link }
		local out: { SharedBotsStore.Link } = {}
		local d = doc:get()
		for _, link in (if d then d.links else nil) or {} do
			table.insert(out, link)
		end
		return out
	end)
	local show_revoked = ui.use_state(false)
	local draft = ui.use_state("")
	local room_error = ui.use_state("")
	local new_room_id = ui.use_state("")
	local new_room_title = ui.use_state("")
	local rename_room_title = ui.use_state("")
	local room_busy = ui.use_state(false)
	local device_error = ui.use_state("")
	local device_busy = ui.use_state("")
	-- Explicit post/confirm: the engine's redaction preview, then the person's
	-- confirmation. A blocked draft never queues and consumes no key.
	local preview_open = ui.use_state(false)
	local preview_loading = ui.use_state(false)
	local preview_result = ui.use_state(nil :: any)
	local preview_key = ui.use_state("")
	local preview_text = ui.use_state("")
	local posting = ui.use_state(false)
	local outbox_busy = ui.use_state(false)
	local link_open = ui.use_state(false)
	-- Shared memory: owner-only edit with explicit diff approval, retained
	-- revision history with rollback, read-only on member replicas.
	local memory_key = ui.use_state("")
	local memory_body = ui.use_state("")
	local memory_error = ui.use_state("")
	local memory_preview_open = ui.use_state(false)
	local memory_preview_loading = ui.use_state(false)
	local memory_preview_result = ui.use_state(nil :: any)
	local memory_preview_payload = ui.use_state(nil :: any)
	local memory_busy = ui.use_state(false)
	local rollback_open = ui.use_state(false)
	local rollback_loading = ui.use_state(false)
	local rollback_target = ui.use_state(nil :: any)
	local rollback_diff = ui.use_state(nil :: any)
	local proposal_key = ui.use_state("")
	local proposal_body = ui.use_state("")
	local proposal_note = ui.use_state("")
	local memory_entries = ui.computed(function(): { SharedBotsStore.SharedMemoryEntry }
		return SharedBotsStore.memory_entries(doc:get())
	end)
	local memory_history = ui.computed(function(): { SharedBotsStore.SharedMemoryRevision }
		return SharedBotsStore.memory_revisions(doc:get())
	end)
	local memory_proposals = ui.computed(function(): { SharedBotsStore.SharedMemoryProposal }
		return SharedBotsStore.memory_proposals(doc:get())
	end)
	local sync = ui.computed(function(): SharedBotsStore.SyncState
		return SharedBotsStore.sync(doc:get())
	end)
	local sync_verified = ui.computed(function(): { { at: number } }
		local at = sync:get().verifiedAt
		if at == nil then
			return {}
		end
		return { { at = at } }
	end)

	local function local_bot_name(id: string): string
		for _, b in sessions.bots:get() do
			if b.id == id then
				return b.name
			end
		end
		return id
	end

	local function revoke_device(member_id: string, device_id: string)
		local d = doc:peek()
		if d == nil then
			return
		end
		local key = member_id .. "\0" .. device_id
		if device_busy:peek() == key then
			return
		end
		device_busy:set(key)
		device_error:set("")
		local ok, promise = pcall(SharedBotsStore.revoke_device, d.id, member_id, device_id)
		if not ok then
			device_busy:set("")
			device_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			device_busy:set("")
		end, function(err: any)
			device_busy:set("")
			device_error:set(shared_error_text(err))
		end)
	end

	local function device_row(
		member_id: string,
		device_id: string,
		row_live: () -> SharedBotsStore.Row,
		device_live: () -> SharedBotsStore.MemberDevice,
		inline: boolean
	): Node
		local key = member_id .. "\0" .. device_id
		local function current(): SharedBotsStore.MemberDevice
			return device_live()
		end
		local function authoritative(): boolean
			return SharedBotsStore.is_authoritative_owner_device(doc:get(), current())
		end
		local function label(): string
			local text = if inline then device_id else SharedBotsStore.device_name(device_id)
			if not inline and text ~= device_id then
				text = `{text} · {device_id}`
			end
			return text
		end
		local function short_user(): string?
			return SharedBotsStore.short_user_id(current().userId)
		end
		local function can_revoke(): boolean
			return SharedBotsStore.can_revoke_device(doc:get(), current())
		end
		local function revoked(): boolean
			return current().state == "revoked"
		end
		return ui.row {
			id = `bot-dashboard-shared-member-device-{member_id}-{device_id}`,
			class = "bot-dashboard-shared-member-device",
			w_full = not inline,
			shrink = if inline then 0 else nil,
			h = if inline then 24 else 20,
			px = if inline then 0 else "$space.2",
			items = "center",
			gap = "$space.1",
			ui.text {
				label,
				class = "bot-dashboard-shared-member-device-name",
				shrink = 1,
				min_w = 0,
				truncate = true,
				text_size = SUB,
				weight = "$font.weight.medium",
				color = function(): string
					return if revoked() then "$text.tertiary" else "$text.secondary"
				end,
			},
			ui.show(authoritative, badge.Badge {
				locale.s("bot_dashboard.widgets.shared_members.authoritative_owner"),
				tone = "accent",
				size = "sm",
				shape = "pill",
				class = "bot-dashboard-shared-member-device-owner",
			}),
			ui.show(function(): boolean
				return not authoritative() and row_live().owner
			end, badge.Badge {
				locale.s("bot_dashboard.widgets.shared_members.read_only_replica"),
				tone = "neutral",
				size = "sm",
				shape = "pill",
				class = "bot-dashboard-shared-member-device-replica",
			}),
			ui.show(function(): boolean
				return current().legacy == true
			end, badge.Badge {
				locale.s("bot_dashboard.widgets.shared_members.legacy_device"),
				tone = "neutral",
				size = "sm",
				shape = "pill",
				class = "bot-dashboard-shared-member-device-legacy-badge",
			}),
			ui.show(revoked, badge.Badge {
				locale.s("bot_dashboard.widgets.shared_members.revoked_device"),
				tone = "danger",
				size = "sm",
				shape = "pill",
				class = "bot-dashboard-shared-member-device-revoked-badge",
			}),
			ui.show(function(): boolean
				return short_user() ~= nil and not inline
			end, ui.text {
				function(): string
					return short_user() or ""
				end,
				class = "bot-dashboard-shared-member-device-user",
				shrink = 0,
				text_size = SUB,
				color = "$text.tertiary",
			}),
			ui.show(can_revoke, ds.Button {
				locale.t("bot_dashboard.widgets.shared_members.revoke_device"),
				id = `bot-dashboard-shared-member-device-revoke-{member_id}-{device_id}`,
				class = "bot-dashboard-shared-member-device-revoke",
				tone = "ghost",
				size = "xs",
				shrink = 0,
				disabled = function(): boolean
					return device_busy:get() == key
				end,
				on_click = function()
					revoke_device(member_id, device_id)
				end,
			}),
		}
	end

	local function member_row(row_state: State<SharedBotsStore.Row>, is_revoked: boolean): Node
		local function row(): SharedBotsStore.Row
			return row_state:get()
		end
		local member_id = row().memberId
		local initial = row()
		local function timestamp_node(): Node
			local at = row().updatedAt
			return ui.row {
				class = "bot-dashboard-shared-member-updated",
				items = "center",
				gap = ui.raw(3, "a timestamp's label and its relative words"),
				ui.text {
					locale.s("bot_dashboard.widgets.shared_members.updated"),
					text_size = SUB,
					color = "$text.tertiary",
					opacity = ui.raw(0.55, "Crosspond's timestamp: the muted ink at 55%"),
				},
				if at ~= nil then
					people.Timestamp { at = at :: number, compact = false, size = "xs", tone = "tertiary" }
				else nil,
			}
		end
		local member_devices = ui.computed(function(): { SharedBotsStore.MemberDevice }
			return SharedBotsStore.devices(doc:get(), member_id)
		end)
		local inline_device = ui.computed(function(): SharedBotsStore.MemberDevice?
			local list = member_devices:get()
			return if #list == 1 then list[1] else nil
		end)
		local function inline_row(): Node
			local device = inline_device:get()
			if device == nil then
				return ui.row { h = 0 }
			end
			return device_row(member_id, device.deviceId, row, function(): SharedBotsStore.MemberDevice
				return inline_device:get() :: SharedBotsStore.MemberDevice
			end, true)
		end
		return ui.column {
			id = `bot-dashboard-shared-member-{member_id}`,
			class = if is_revoked
				then "bot-dashboard-shared-member bot-dashboard-shared-member-revoked"
				else "bot-dashboard-shared-member",
			w_full = true,
			min_h = 24,
			px = "$space.2",
			py = ui.raw(0, "member name, model and devices share the compact rows"),
			gap = ui.raw(0, "device lines sit flush under the member row"),
			ui.row {
				w_full = true,
				h = 24,
				items = "center",
				gap = "$space.1",
				ui.text {
					function(): string
						return row().displayName
					end,
					shrink = 1,
					min_w = 0,
					truncate = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.show(function(): boolean
					return row().owner
				end, badge.Badge {
					locale.s("bot_dashboard.widgets.shared_members.owner"),
					tone = "accent",
					size = "sm",
					shape = "pill",
					class = "bot-dashboard-shared-member-owner",
				}),
				ui.show(function(): boolean
					return row().stale and not is_revoked
				end, badge.Badge {
					locale.s("bot_dashboard.widgets.shared_members.stale"),
					tone = "warning",
					size = "sm",
					shape = "pill",
					class = "bot-dashboard-shared-member-stale",
					tooltip = if initial.offline
						then locale.s("bot_dashboard.widgets.shared_members.offline")
						else nil,
				}),
				ui.text {
					function(): string
						return shared_model_text(row())
					end,
					class = "bot-dashboard-shared-member-model",
					shrink = 1,
					min_w = 0,
					truncate = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
				ui.show(function(): boolean
					return row().updatedAt ~= nil
				end, ui.text { "·", text_size = SUB, color = "$text.tertiary" }),
				ui.show(function(): boolean
					return row().updatedAt ~= nil
				end, timestamp_node),
				ui.show(function(): boolean
					return inline_device:get() ~= nil
				end, inline_row),
			},
			ui.column {
				id = `bot-dashboard-shared-member-devices-{member_id}`,
				class = "bot-dashboard-shared-member-devices",
				w_full = true,
				gap = ui.raw(0, "device lines sit flush under the member row"),
				ui.show(function(): boolean
					local list = member_devices:get()
					return #list > 0 and #list ~= 1
				end, ui.each(member_devices, function(
					device: SharedBotsStore.MemberDevice,
					_i: number,
					device_state: State<SharedBotsStore.MemberDevice>
				): Node
					return device_row(member_id, device.deviceId, row, function(): SharedBotsStore.MemberDevice
						return device_state:get()
					end, false)
				end, {
					key = function(device: SharedBotsStore.MemberDevice): string
						return device.deviceId
					end,
					w_full = true,
				})),
			},
		}
	end

	local function trimmed_text(value: string): string
		return string.match(value, "^%s*(.-)%s*$") or ""
	end

	local function select_room(room: SharedBotsStore.SharedRoom)
		selected_room:set(room.id)
		rename_room_title:set(room.title or room.id)
		room_error:set("")
	end

	local function create_room()
		local d = doc:peek()
		if d == nil or room_busy:peek() then
			return
		end
		local room_id = trimmed_text(new_room_id:peek())
		local title = trimmed_text(new_room_title:peek())
		if room_id == "" then
			room_error:set(locale.s("bot_dashboard.widgets.shared_room.room_id_required"))
			return
		end
		if title == "" then
			title = room_id
		end
		room_busy:set(true)
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.create_room, d.id, room_id, title)
		if not ok then
			room_busy:set(false)
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function(res)
			room_busy:set(false)
			new_room_id:set("")
			new_room_title:set("")
			if type(res) == "table" and res.id then
				selected_room:set(res.id)
				rename_room_title:set(res.title or res.id)
			end
		end, function(err)
			room_busy:set(false)
			room_error:set(shared_error_text(err))
		end)
	end

	local function rename_selected_room()
		local d = doc:peek()
		if d == nil or room_busy:peek() then
			return
		end
		local room_id = current_room_id:peek()
		local title = trimmed_text(rename_room_title:peek())
		if title == "" then
			room_error:set(locale.s("bot_dashboard.widgets.shared_room.room_title_required"))
			return
		end
		room_busy:set(true)
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.rename_room, d.id, room_id, title)
		if not ok then
			room_busy:set(false)
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			room_busy:set(false)
		end, function(err)
			room_busy:set(false)
			room_error:set(shared_error_text(err))
		end)
	end

	local function set_selected_room_archived(archived: boolean)
		local d = doc:peek()
		if d == nil or room_busy:peek() then
			return
		end
		room_busy:set(true)
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.set_room_archived, d.id, current_room_id:peek(), archived)
		if not ok then
			room_busy:set(false)
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			room_busy:set(false)
		end, function(err)
			room_busy:set(false)
			room_error:set(shared_error_text(err))
		end)
	end

	local function open_preview()
		local d = doc:peek()
		if d == nil then
			return
		end
		local text = string.match(draft:peek(), "^%s*(.-)%s*$") or ""
		if text == "" then
			return
		end
		room_error:set("")
		posting:set(false)
		local key = SharedBotsStore.new_key()
		preview_key:set(key)
		preview_text:set(text)
		preview_result:set(nil)
		preview_loading:set(true)
		preview_open:set(true)
		local ok, promise = pcall(SharedBotsStore.preview, d.id, text, nil, nil, current_room_id:peek())
		if not ok then
			preview_loading:set(false)
			room_error:set(shared_error_text(promise))
			preview_open:set(false)
			return
		end
		shared_track(promise, function(res)
			preview_loading:set(false)
			preview_result:set(res)
		end, function(err)
			preview_loading:set(false)
			room_error:set(shared_error_text(err))
			preview_open:set(false)
		end)
	end

	local function confirm_post()
		local d = doc:peek()
		local result = preview_result:peek()
		if d == nil or result == nil or posting:peek() then
			return
		end
		if result.blocked == true or result.allowed == false then
			return
		end
		posting:set(true)
		room_error:set("")
		local payload = result.payload or {}
		local text = payload.text or result.preview or preview_text:peek()
		local kind = payload.kind or "user"
		local room_id = payload.roomId or current_room_id:peek()
		local key = preview_key:peek()
		local is_member = d.localMembership ~= nil
		local ok, promise
		if is_member then
			ok, promise = pcall(SharedBotsStore.enqueue, d.id, key, text, kind, nil, room_id)
		else
			ok, promise = pcall(SharedBotsStore.post_owner, d.id, key, text, kind, nil, room_id)
		end
		if not ok then
			posting:set(false)
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			local function done()
				posting:set(false)
				draft:set("")
				preview_open:set(false)
			end
			if is_member then
				local flushed, flush_promise = pcall(SharedBotsStore.flush, d.id)
				if flushed then
					-- An offline owner leaves the row pending in the outbox:
					-- closing here is honest, the pending row is the receipt.
					shared_track(flush_promise, done, done)
				else
					done()
				end
			else
				done()
			end
		end, function(err)
			posting:set(false)
			room_error:set(shared_error_text(err))
		end)
	end

	local function flush_outbox()
		local d = doc:peek()
		if d == nil or outbox_busy:peek() then
			return
		end
		outbox_busy:set(true)
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.flush, d.id)
		if not ok then
			outbox_busy:set(false)
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			outbox_busy:set(false)
		end, function(err)
			outbox_busy:set(false)
			room_error:set(shared_error_text(err))
		end)
	end

	local function discard_outbox(item: SharedBotsStore.OutboxItem)
		local d = doc:peek()
		if d == nil then
			return
		end
		local ok, promise = pcall(SharedBotsStore.discard, d.id, item.idempotencyKey)
		if not ok then
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function() end, function(err)
			room_error:set(shared_error_text(err))
		end)
	end

	local function link_bot(local_bot_id: string)
		local d = doc:peek()
		if d == nil then
			return
		end
		link_open:set(false)
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.link, d.id, local_bot_id)
		if not ok then
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function() end, function(err)
			room_error:set(shared_error_text(err))
		end)
	end

	local function unlink_bot(local_bot_id: string)
		local d = doc:peek()
		if d == nil then
			return
		end
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.unlink, d.id, local_bot_id)
		if not ok then
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function() end, function(err)
			room_error:set(shared_error_text(err))
		end)
	end

	local function use_in_bot(message: SharedBotsStore.Message)
		local d = doc:peek()
		if d == nil then
			return
		end
		room_error:set("")
		local ok, promise = pcall(SharedBotsStore.use_in_bot, d.id, message.id)
		if not ok then
			room_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function(res)
			if res and res.chatId and res.chatId ~= "" then
				props.opening_chat(res.chatId, d.title or "Shared")
			end
		end, function(err)
			room_error:set(shared_error_text(err))
		end)
	end

	local function memory_diff_line(l: any, index: number): Node
		if l.kind == "hunk" then
			return ui.text {
				id = `shared-bot-memory-diff-line-{index}`,
				class = "shared-bot-memory-diff-hunk",
				l.text or "",
				literal = true,
				h = 20,
				px = "$space.3",
				font = "$font.mono",
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			}
		end
		local wash = if l.kind == "+" then "$zeron.tone.success.wash" elseif l.kind == "-" then "$zeron.tone.danger.wash" else nil
		local ink = if l.kind == "+" then "$zeron.diff.added" elseif l.kind == "-" then "$zeron.diff.removed" else "$text.tertiary"
		local function num(n: number?): Node
			return ui.text {
				if n then tostring(n) else "",
				w = 34,
				shrink = 0,
				align = "right",
				font = "$font.mono",
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				tabular = true,
			}
		end
		return ui.row {
			id = `shared-bot-memory-diff-line-{index}`,
			class = `shared-bot-memory-diff-line shared-bot-memory-diff-{l.kind ~= " " and l.kind or "same"}`,
			w_full = true,
			h = 20,
			items = "center",
			bg = wash,
			num(l.old),
			num(l.new),
			ui.text { l.kind, w = 16, shrink = 0, align = "center", font = "$font.mono", text_size = "$font.size.sm", color = ink },
			ui.text {
				string.gsub(l.text or "", "\t", "    "),
				literal = true,
				shrink = 0,
				pr = "$space.3",
				font = "$font.mono",
				text_size = "$font.size.xs",
				color = "$text.primary",
			},
		}
	end

	local function memory_diff_view(d: any): Node
		local rows: { Node } = {}
		local lines = if type(d) == "table" and type(d.lines) == "table" then d.lines else {}
		for i, l in lines do
			table.insert(rows, memory_diff_line(l, i))
		end
		if type(d) == "table" and (d.more or 0) > 0 then
			table.insert(rows, ui.text {
				locale.s("bot_dashboard.widgets.shared_memory.more_lines", { count = d.more }),
				px = "$space.3",
				py = "$space.2",
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			})
		end
		return ui.column {
			id = "shared-bot-memory-diff",
			class = "shared-bot-memory-diff",
			w_full = true,
			rounded = "$radius.md",
			bg = "$zeron.code.wash",
			overflow = "hidden",
			py = "$space.1",
			ui.scroll {
				w_full = true,
				max_h = 220,
				fade = { 10, 10 },
				fade_overflow = true,
				ui.column { w_full = true, table.unpack(rows) },
			},
		}
	end

	local function open_memory_preview()
		local d = doc:peek()
		if d == nil or memory_busy:peek() then
			return
		end
		local key = string.match(memory_key:peek(), "^%s*(.-)%s*$") or ""
		if key == "" then
			memory_error:set(locale.s("bot_dashboard.widgets.shared_memory.key_required"))
			return
		end
		local body = memory_body:peek()
		memory_error:set("")
		memory_busy:set(false)
		memory_preview_result:set(nil)
		memory_preview_payload:set({ key = key, body = body })
		memory_preview_loading:set(true)
		memory_preview_open:set(true)
		local ok, promise = pcall(SharedBotsStore.preview_memory, d.id, key, body)
		if not ok then
			memory_preview_loading:set(false)
			memory_preview_open:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function(res)
			memory_preview_loading:set(false)
			memory_preview_result:set(res)
		end, function(err)
			memory_preview_loading:set(false)
			memory_preview_open:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function confirm_memory_edit()
		local d = doc:peek()
		local res = memory_preview_result:peek()
		local payload = memory_preview_payload:peek()
		if d == nil or res == nil or payload == nil or memory_busy:peek() then
			return
		end
		if res.hasChanges == false then
			return
		end
		memory_busy:set(true)
		memory_error:set("")
		local ok, promise = pcall(
			SharedBotsStore.apply_memory,
			d.id,
			payload.key,
			payload.body,
			res.baseRevision,
			payload.proposalId
		)
		if not ok then
			memory_busy:set(false)
			memory_preview_open:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			memory_busy:set(false)
			memory_preview_open:set(false)
			memory_preview_result:set(nil)
			memory_key:set("")
			memory_body:set("")
		end, function(err)
			memory_busy:set(false)
			memory_preview_open:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function open_proposal_preview(proposal: SharedBotsStore.SharedMemoryProposal)
		local d = doc:peek()
		if d == nil or memory_busy:peek() then
			return
		end
		memory_error:set("")
		memory_preview_result:set(nil)
		memory_preview_payload:set({
			key = proposal.key,
			body = proposal.body,
			proposalId = proposal.id,
			proposal = proposal,
		})
		memory_preview_loading:set(true)
		memory_preview_open:set(true)
		-- Recompute the diff against the current shared memory, not against
		-- the proposal's stale base text.
		local ok, promise = pcall(SharedBotsStore.preview_memory, d.id, proposal.key, proposal.body)
		if not ok then
			memory_preview_loading:set(false)
			memory_preview_open:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function(res)
			memory_preview_loading:set(false)
			memory_preview_result:set(res)
		end, function(err)
			memory_preview_loading:set(false)
			memory_preview_open:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function decline_proposal(proposal: SharedBotsStore.SharedMemoryProposal)
		local d = doc:peek()
		if d == nil or memory_busy:peek() then
			return
		end
		memory_busy:set(true)
		memory_error:set("")
		local ok, promise = pcall(SharedBotsStore.decline_memory_proposal, d.id, proposal.id)
		if not ok then
			memory_busy:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			memory_busy:set(false)
		end, function(err)
			memory_busy:set(false)
			memory_error:set(shared_error_text(err))
			memory_preview_open:set(false)
		end)
	end

	local function withdraw_proposal(proposal: SharedBotsStore.SharedMemoryProposal)
		local d = doc:peek()
		if d == nil or memory_busy:peek() then
			return
		end
		memory_busy:set(true)
		memory_error:set("")
		local ok, promise = pcall(SharedBotsStore.withdraw_memory_proposal, d.id, proposal.id)
		if not ok then
			memory_busy:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			memory_busy:set(false)
		end, function(err)
			memory_busy:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function submit_memory_proposal()
		local d = doc:peek()
		if d == nil or memory_busy:peek() then
			return
		end
		local key = string.match(proposal_key:peek(), "^%s*(.-)%s*$") or ""
		if key == "" then
			memory_error:set(locale.s("bot_dashboard.widgets.shared_memory.key_required"))
			return
		end
		local current = SharedBotsStore.memory_entry(d, key)
		local base_revision = if current then current.revision else nil
		memory_busy:set(true)
		memory_error:set("")
		local ok, promise = pcall(
			SharedBotsStore.submit_memory_proposal,
			d.id,
			SharedBotsStore.new_key(),
			key,
			proposal_body:peek(),
			base_revision,
			proposal_note:peek()
		)
		if not ok then
			memory_busy:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			memory_busy:set(false)
			proposal_key:set("")
			proposal_body:set("")
			proposal_note:set("")
		end, function(err)
			memory_busy:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function open_rollback(revision: SharedBotsStore.SharedMemoryRevision)
		local d = doc:peek()
		if d == nil or memory_busy:peek() then
			return
		end
		memory_error:set("")
		rollback_target:set(revision)
		rollback_diff:set(nil)
		rollback_loading:set(true)
		rollback_open:set(true)
		-- Show the exact change before approving the rollback (read-only
		-- preview; the rollback itself only runs after confirmation).
		local ok, promise = pcall(SharedBotsStore.preview_memory, d.id, revision.key, revision.body)
		if not ok then
			rollback_loading:set(false)
			rollback_open:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function(res)
			rollback_loading:set(false)
			rollback_diff:set(res.diff)
		end, function(err)
			rollback_loading:set(false)
			rollback_open:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function confirm_rollback()
		local d = doc:peek()
		local target = rollback_target:peek()
		if d == nil or target == nil or memory_busy:peek() then
			return
		end
		memory_busy:set(true)
		memory_error:set("")
		local ok, promise = pcall(SharedBotsStore.rollback_memory, d.id, target.key, target.revision)
		if not ok then
			memory_busy:set(false)
			rollback_open:set(false)
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function()
			memory_busy:set(false)
			rollback_open:set(false)
			rollback_diff:set(nil)
		end, function(err)
			memory_busy:set(false)
			rollback_open:set(false)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function use_memory_in_bot(entry: SharedBotsStore.SharedMemoryEntry)
		local d = doc:peek()
		if d == nil then
			return
		end
		memory_error:set("")
		local ok, promise = pcall(SharedBotsStore.use_memory_in_bot, d.id, entry.key)
		if not ok then
			memory_error:set(shared_error_text(promise))
			return
		end
		shared_track(promise, function(res)
			if res and res.chatId and res.chatId ~= "" then
				props.opening_chat(res.chatId, d.title or "Shared")
			end
		end, function(err)
			memory_error:set(shared_error_text(err))
		end)
	end

	local function log_row(message: SharedBotsStore.Message): Node
		local at = SharedBotsStore.time(message.createdAt)
		local has_link = #links:get() > 0
		return ui.row {
			id = `shared-bot-log-{message.id}`,
			class = "shared-bot-log-row",
			w_full = true,
			items = "start",
			gap = "$space.2",
			px = "$space.2",
			py = "$space.1",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.row {
					items = "center",
					gap = "$space.1",
					ui.text {
						function(): string
							return SharedBotsStore.sender_name(doc:get(), message.authorMemberId)
						end,
						text_size = SUB,
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					if message.kind == "botFinal" or message.kind == "bot_final" then
						badge.Badge {
							locale.s("bot_dashboard.widgets.shared_room.bot_final"),
							tone = "accent",
							size = "sm",
							shape = "pill",
							class = "shared-bot-log-bot-final",
						}
					else
						nil,
					if at then
						people.Timestamp { at = at, compact = false, size = "xs", tone = "tertiary" }
					else
						nil,
				},
				ui.text {
					message.text,
					class = "shared-bot-log-text",
					literal = true,
					wrap = true,
					text_size = SUB,
					color = "$text.secondary",
				},
			},
			if has_link then
				ds.Button {
					locale.s("bot_dashboard.widgets.shared_room.use_in_bot"),
					id = `shared-bot-use-{message.id}`,
					tone = "ghost",
					size = "xs",
					on_click = function()
						use_in_bot(message)
					end,
				}
			else
				nil,
		}
	end

	local preview_view = ui.column {
		id = "shared-bot-preview-dialog-body",
		w_full = true,
		gap = "$space.2",
		ui.show(function(): boolean
			return preview_loading:get()
		end, ui.text {
			id = "shared-bot-preview-loading",
			locale.t("bot_dashboard.widgets.shared_room.preview_loading"),
			text_size = SUB,
			color = "$text.secondary",
		}),
		ui.show(function(): boolean
			return not preview_loading:get() and preview_result:get() ~= nil
		end, function(): Node
			local res = preview_result:get()
			return ui.column {
				w_full = true,
				gap = "$space.2",
				ui.text {
					id = "shared-bot-preview-text",
					class = "shared-bot-preview-text",
					function(): string
						return res.preview or preview_text:get()
					end,
					literal = true,
					wrap = true,
					text_size = "$font.size.sm",
					color = "$text.primary",
				},
				ui.show(function(): boolean
					return res.redacted == true
				end, ui.text {
					id = "shared-bot-preview-redacted",
					locale.t("bot_dashboard.widgets.shared_room.preview_redacted"),
					text_size = SUB,
					color = "$text.secondary",
				}),
				ui.show(function(): boolean
					return res.notice ~= nil and res.notice ~= ""
				end, ui.text {
					id = "shared-bot-preview-notice",
					class = "shared-bot-preview-notice",
					res.notice or "",
					literal = true,
					wrap = true,
					text_size = SUB,
					color = "$text.secondary",
				}),
				ui.show(function(): boolean
					return res.blocked == true or res.allowed == false
				end, ui.text {
					id = "shared-bot-preview-blocked",
					class = "shared-bot-preview-blocked",
					function(): string
						local error_text = res.error or ""
						return locale.s("bot_dashboard.widgets.shared_room.preview_blocked", { error = error_text })
					end,
					literal = true,
					wrap = true,
					text_size = SUB,
					color = "$danger",
				}),
			}
		end),
		ui.show(function(): boolean
			return room_error:get() ~= ""
		end, ui.text {
			id = "shared-bot-preview-error",
			function(): string
				return room_error:get()
			end,
			literal = true,
			wrap = true,
			text_size = SUB,
			color = "$danger",
		}),
	}

	local post_dialog = ds.Dialog {
		open = preview_open,
		size = "md",
		title = locale.t("bot_dashboard.widgets.shared_room.confirm_title"),
		body = locale.t("bot_dashboard.widgets.shared_room.confirm_body"),
		confirm = {
			label = locale.t("bot_dashboard.widgets.shared_room.confirm_button"),
			keep_open = true,
			busy = function(): boolean
				return posting:get()
			end,
			disabled = function(): boolean
				local res = preview_result:get()
				return preview_loading:get() or res == nil or res.blocked == true or res.allowed == false
			end,
			on_click = confirm_post,
		},
		preview_view,
	}

	local link_dialog = ds.Dialog {
		open = link_open,
		size = "md",
		title = locale.t("bot_dashboard.widgets.shared_room.link_title"),
		body = locale.t("bot_dashboard.widgets.shared_room.link_body"),
		cancel = locale.t("bot_dashboard.widgets.shared_room.cancel"),
		ui.column {
			id = "shared-bot-link-choices",
			w_full = true,
			gap = "$space.1",
			ui.each(sessions.bots, function(b: sessions.Bot): Node
				return ds.Button {
					b.name,
					id = `shared-bot-link-choice-{b.id}`,
					tone = "secondary",
					size = "sm",
					w_full = true,
					on_click = function()
						link_bot(b.id)
					end,
				}
			end, {
				key = function(b: sessions.Bot): string
					return b.id
				end,
				w_full = true,
			}),
		},
	}

	local memory_preview_view = ui.column {
		id = "shared-bot-memory-preview",
		w_full = true,
		gap = "$space.2",
		ui.show(function(): boolean
			return memory_preview_loading:get()
		end, ui.text {
			id = "shared-bot-memory-preview-loading",
			locale.t("bot_dashboard.widgets.shared_memory.checking"),
			text_size = SUB,
			color = "$text.secondary",
		}),
		ui.show(function(): boolean
			return not memory_preview_loading:get() and memory_preview_result:get() ~= nil
		end, function(): Node
			local res = memory_preview_result:get()
			return ui.column {
				id = "shared-bot-memory-preview-result",
				w_full = true,
				gap = "$space.2",
				ui.text {
					id = "shared-bot-memory-preview-summary",
					function(): string
						if res.isNew then
							return locale.s("bot_dashboard.widgets.shared_memory.new_entry", {
								key = (memory_preview_payload:get() or {}).key or "",
								revision = res.proposedRevision or 1,
							})
						elseif res.hasChanges == false then
							return locale.s("bot_dashboard.widgets.shared_memory.no_changes")
						end
						return locale.s("bot_dashboard.widgets.shared_memory.change_summary", {
							key = (memory_preview_payload:get() or {}).key or "",
							from = res.baseRevision or 0,
							to = res.proposedRevision or 0,
						})
					end,
					text_size = SUB,
					color = "$text.secondary",
				},
				ui.show(function(): boolean
					local payload = memory_preview_payload:get()
					return payload ~= nil
						and payload.proposal ~= nil
						and SharedBotsStore.memory_proposal_stale(doc:get(), payload.proposal)
				end, ui.text {
					id = "shared-bot-memory-proposal-stale",
					locale.t("bot_dashboard.widgets.shared_memory.proposal_stale"),
					wrap = true,
					text_size = SUB,
					color = "$warning",
				}),
				ui.show(function(): boolean
					return res.hasChanges ~= false
				end, memory_diff_view(res.diff)),
			}
		end),
	}

	local memory_edit_dialog = ds.Dialog {
		open = memory_preview_open,
		size = "md",
		title = locale.t("bot_dashboard.widgets.shared_memory.confirm_title"),
		body = locale.t("bot_dashboard.widgets.shared_memory.confirm_body"),
		confirm = {
			label = locale.t("bot_dashboard.widgets.shared_memory.confirm_button"),
			keep_open = true,
			busy = function(): boolean
				return memory_busy:get()
			end,
			disabled = function(): boolean
				local res = memory_preview_result:get()
				return memory_preview_loading:get() or res == nil or res.hasChanges == false
			end,
			on_click = confirm_memory_edit,
		},
		cancel = locale.t("bot_dashboard.widgets.shared_memory.cancel"),
		memory_preview_view,
	}

	local rollback_view = ui.column {
		id = "shared-bot-memory-rollback-dialog-body",
		w_full = true,
		gap = "$space.2",
		ui.show(function(): boolean
			return rollback_loading:get()
		end, ui.text {
			id = "shared-bot-memory-rollback-loading",
			locale.t("bot_dashboard.widgets.shared_memory.checking"),
			text_size = SUB,
			color = "$text.secondary",
		}),
		ui.show(function(): boolean
			return not rollback_loading:get() and rollback_diff:get() ~= nil
		end, function(): Node
			return memory_diff_view(rollback_diff:get())
		end),
	}

	local rollback_dialog = ds.Dialog {
		open = rollback_open,
		size = "md",
		title = locale.t("bot_dashboard.widgets.shared_memory.rollback_title"),
		body = function(): string
			local target = rollback_target:get()
			if target == nil then
				return locale.t("bot_dashboard.widgets.shared_memory.rollback_body")
			end
			return locale.s("bot_dashboard.widgets.shared_memory.rollback_confirm_body", {
				key = target.key,
				revision = target.revision,
			})
		end,
		confirm = {
			label = locale.t("bot_dashboard.widgets.shared_memory.rollback_button"),
			keep_open = true,
			busy = function(): boolean
				return memory_busy:get()
			end,
			disabled = function(): boolean
				return rollback_loading:get() or rollback_diff:get() == nil
			end,
			on_click = confirm_rollback,
		},
		cancel = locale.t("bot_dashboard.widgets.shared_memory.cancel"),
		rollback_view,
	}

	return sections.card("bot-dashboard-shared-members-card", {
		sections.heading("bot-dashboard-shared-members", title_of("shared_members"), function(): string
			return tostring(#active:get())
		end),
		sections.rule(),
		CappedScroll {
			scroll_id = "bot-dashboard-widget-shared-members-scroll",
			max_h = props.height,
			ui.show(function(): boolean
				return doc:get() ~= nil
			end, ui.text {
				id = "bot-dashboard-shared-members-active",
				class = "bot-dashboard-shared-members-active",
				function(): string
					return locale.s("bot_dashboard.widgets.shared_members.active_count", { n = #active:get() })
				end,
				w_full = true,
				px = "$space.2",
				pt = "$space.2",
				pb = "$space.1",
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			}),
			ui.show(function(): boolean
				return doc:get() == nil
			end, sections.padded(sections.nothing(
				"bot-dashboard-shared-members-empty",
				locale.s("bot_dashboard.widgets.shared_members.empty")
			))),
			ui.show(function(): boolean
				return #revoked:get() > 0
			end, ui.column {
				w_full = true,
				gap = "$space.1",
				px = "$space.2",
				pb = "$space.2",
				ui.button {
					id = "bot-dashboard-shared-members-revoked-toggle",
					class = "bot-dashboard-shared-members-revoked-toggle",
					w_full = true,
					h = 24,
					px = "$space.1",
					items = "center",
					justify = "start",
					rounded = "$radius.sm",
					bg = "#00000000",
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					cursor = "pointer",
					label = function(): string
						return locale.s(if show_revoked:get()
							then "bot_dashboard.widgets.shared_members.hide_revoked"
							else "bot_dashboard.widgets.shared_members.show_revoked")
					end,
					on_click = function()
						show_revoked:set(not show_revoked:get())
					end,
					ui.text {
						function(): string
							local n = #revoked:get()
							local text = locale.s("bot_dashboard.widgets.shared_members.revoked", { n = n })
							return text .. (if show_revoked:get() then " ▾" else " ▸")
						end,
						text_size = SUB,
						color = "$text.secondary",
					},
				},
				ui.show(function(): boolean
					return show_revoked:get()
				end, ui.each(revoked, function(row: SharedBotsStore.Row, _i: number, now: State<SharedBotsStore.Row>): Node
					return member_row(now, true)
				end, {
					key = function(r: SharedBotsStore.Row): string
						return r.memberId
					end,
					w_full = true,
				})),
			}),
			ui.show(function(): boolean
				return doc:get() ~= nil
			end, ui.text {
				id = "bot-dashboard-shared-devices-note",
				class = "bot-dashboard-shared-devices-note",
				locale.t("bot_dashboard.widgets.shared_members.device_revoke_note"),
				w_full = true,
				px = "$space.2",
				pb = "$space.1",
				wrap = true,
				text_size = SUB,
				color = "$text.tertiary",
			}),
			ui.show(function(): boolean
				return device_error:get() ~= ""
			end, ui.text {
				id = "bot-dashboard-shared-device-error",
				class = "bot-dashboard-shared-device-error",
				function(): string
					return device_error:get()
				end,
				literal = true,
				wrap = true,
				w_full = true,
				px = "$space.2",
				pb = "$space.2",
				text_size = SUB,
				color = "$danger",
			}),
			ui.show(function(): boolean
				return #active:get() > 0
			end, ui.each(active, function(row: SharedBotsStore.Row, _i: number, now: State<SharedBotsStore.Row>): Node
				return member_row(now, false)
			end, {
				key = function(r: SharedBotsStore.Row): string
					return r.memberId
				end,
				w_full = true,
			})),
			ui.show(function(): boolean
				return doc:get() ~= nil
			end, ui.column {
				id = "shared-bot-room",
				w_full = true,
				gap = "$space.2",
				px = "$space.2",
				py = "$space.1",
				-- Room switcher: each room shows its own messages from the
				-- shared log, while seq stays monotonic across the Shared Bot.
				ui.column {
					id = "shared-bot-rooms",
					class = "shared-bot-rooms",
					w_full = true,
					gap = "$space.1",
					ui.text {
						locale.t("bot_dashboard.widgets.shared_room.rooms_heading"),
						text_size = SUB,
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ui.row {
						id = "shared-bot-room-switcher",
						class = "shared-bot-room-switcher",
						w_full = true,
						items = "center",
						gap = "$space.1",
						ui.each(rooms, function(room: SharedBotsStore.SharedRoom): Node
							local room_id = room.id
							return ds.Button {
								id = `shared-bot-room-tab-{room_id}`,
								class = "shared-bot-room-tab",
								tone = function(): string
									return if current_room_id:get() == room_id then "secondary" else "ghost"
								end,
								size = "xs",
								on_click = function()
									select_room(room)
								end,
								ui.text {
									function(): string
										local live = SharedBotsStore.room(doc:get(), room_id)
										local title = if live and live.title then live.title else room_id
										if live and live.archivedAt ~= nil then
											return locale.s("bot_dashboard.widgets.shared_room.room_archived_label", { title = title })
										end
										return title
									end,
									text_size = SUB,
								},
							}
						end, {
							key = function(room: SharedBotsStore.SharedRoom): string
								return room.id
							end,
							w_full = false,
						}),
					},
					-- Owner-only room management: members read every room but
					-- hold no SharedRoom Write.
					ui.show(function(): boolean
						return SharedBotsStore.is_owner(doc:get())
					end, ui.column {
						id = "shared-bot-room-management",
						class = "shared-bot-room-management",
						w_full = true,
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_room.manage_heading"),
							text_size = SUB,
							color = "$text.tertiary",
						},
						ui.row {
							w_full = true,
							items = "end",
							gap = "$space.1",
							ds.TextField {
								id = "shared-bot-room-new-id",
								value = new_room_id,
								label = locale.t("bot_dashboard.widgets.shared_room.new_room_id_label"),
								placeholder = locale.t("bot_dashboard.widgets.shared_room.new_room_id_placeholder"),
								grow = 1,
							},
							ds.TextField {
								id = "shared-bot-room-new-title",
								value = new_room_title,
								label = locale.t("bot_dashboard.widgets.shared_room.new_room_title_label"),
								placeholder = locale.t("bot_dashboard.widgets.shared_room.new_room_title_placeholder"),
								grow = 1,
							},
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.create_room"),
								id = "shared-bot-room-create",
								tone = "secondary",
								size = "xs",
								busy = function(): boolean
									return room_busy:get()
								end,
								on_click = create_room,
							},
						},
						ui.row {
							w_full = true,
							items = "end",
							gap = "$space.1",
							ds.TextField {
								id = "shared-bot-room-rename-title",
								value = rename_room_title,
								label = locale.t("bot_dashboard.widgets.shared_room.rename_label"),
								grow = 1,
							},
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.rename_room"),
								id = "shared-bot-room-rename",
								tone = "ghost",
								size = "xs",
								busy = function(): boolean
									return room_busy:get()
								end,
								on_click = rename_selected_room,
							},
							ui.show(function(): boolean
								return not SharedBotsStore.is_room_archived(doc:get(), current_room_id:get())
							end, ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.archive_room"),
								id = "shared-bot-room-archive",
								tone = "ghost",
								size = "xs",
								busy = function(): boolean
									return room_busy:get()
								end,
								on_click = function()
									set_selected_room_archived(true)
								end,
							}),
							ui.show(function(): boolean
								return SharedBotsStore.is_room_archived(doc:get(), current_room_id:get())
							end, ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.restore_room"),
								id = "shared-bot-room-restore",
								tone = "ghost",
								size = "xs",
								busy = function(): boolean
									return room_busy:get()
								end,
								on_click = function()
									set_selected_room_archived(false)
								end,
							}),
						},
					}),
					ui.show(function(): boolean
						return SharedBotsStore.is_room_archived(doc:get(), current_room_id:get())
					end, ui.text {
						id = "shared-bot-room-archived-note",
						class = "shared-bot-room-archived-note",
						locale.t("bot_dashboard.widgets.shared_room.archived_composer_note"),
						wrap = true,
						text_size = SUB,
						color = "$text.tertiary",
					}),
				},
				-- Append-only shared log, read from the local replica.
				ui.column {
					id = "shared-bot-log",
					class = "shared-bot-log",
					w_full = true,
					gap = "$space.1",
					ui.text {
						locale.t("bot_dashboard.widgets.shared_room.log_heading"),
						text_size = SUB,
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ui.show(function(): boolean
						return #log:get() == 0
					end, ui.text {
						id = "shared-bot-log-empty",
						locale.t("bot_dashboard.widgets.shared_room.log_empty"),
						text_size = SUB,
						color = "$text.tertiary",
					}),
					ui.each(log, function(message: SharedBotsStore.Message): Node
						return log_row(message)
					end, {
						key = function(message: SharedBotsStore.Message): string
							return message.id
						end,
						w_full = true,
					}),
				},
				-- Explicit post: draft -> redaction preview -> confirm.
				ui.column {
					id = "shared-bot-composer",
					class = "shared-bot-composer",
					w_full = true,
					gap = "$space.1",
					ds.TextArea {
						id = "shared-bot-draft",
						value = draft,
						label = locale.t("bot_dashboard.widgets.shared_room.draft_label"),
						placeholder = locale.t("bot_dashboard.widgets.shared_room.draft_placeholder"),
						rows = 2,
						max_rows = 6,
						w_full = true,
					},
					ui.row {
						w_full = true,
						justify = "end",
						ds.Button {
							locale.t("bot_dashboard.widgets.shared_room.review"),
							id = "shared-bot-post",
							tone = "secondary",
							size = "sm",
							disabled = function(): boolean
								return (string.match(draft:get(), "^%s*(.-)%s*$") or "") == ""
									or SharedBotsStore.is_room_archived(doc:get(), current_room_id:get())
							end,
							on_click = open_preview,
						},
					},
				},
				-- The device-local outbox: pending rows survive an offline
				-- owner and are flushed once with the same idempotency key.
				ui.show(function(): boolean
					return #pending:get() + #blocked:get() > 0
				end, ui.column {
					id = "shared-bot-outbox",
					class = "shared-bot-outbox",
					w_full = true,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						justify = "between",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_room.outbox_heading"),
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
						ds.Button {
							locale.t("bot_dashboard.widgets.shared_room.outbox_flush"),
							id = "shared-bot-outbox-flush",
							tone = "ghost",
							size = "xs",
							busy = function(): boolean
								return outbox_busy:get()
							end,
							on_click = flush_outbox,
						},
					},
					ui.each(pending, function(item: SharedBotsStore.OutboxItem): Node
						return ui.row {
							id = `shared-bot-outbox-{item.idempotencyKey}`,
							class = "shared-bot-outbox-row",
							w_full = true,
							items = "center",
							gap = "$space.2",
							ui.column {
								grow = 1,
								min_w = 0,
								gap = "$zeron.space.hair",
								ui.text {
									locale.t("bot_dashboard.widgets.shared_room.outbox_pending"),
									text_size = SUB,
									color = "$text.tertiary",
								},
								ui.text {
									item.payload.text,
									literal = true,
									wrap = true,
									text_size = SUB,
									color = "$text.primary",
								},
							},
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.outbox_discard"),
								id = `shared-bot-outbox-discard-{item.idempotencyKey}`,
								tone = "ghost",
								size = "xs",
								on_click = function()
									discard_outbox(item)
								end,
							},
						}
					end, {
						key = function(item: SharedBotsStore.OutboxItem): string
							return item.idempotencyKey
						end,
						w_full = true,
					}),
					ui.each(blocked, function(item: SharedBotsStore.OutboxItem): Node
						return ui.row {
							id = `shared-bot-outbox-{item.idempotencyKey}`,
							class = "shared-bot-outbox-row shared-bot-outbox-row-blocked",
							w_full = true,
							items = "center",
							gap = "$space.2",
							ui.column {
								grow = 1,
								min_w = 0,
								gap = "$zeron.space.hair",
								ui.text {
									locale.t("bot_dashboard.widgets.shared_room.outbox_blocked"),
									text_size = SUB,
									color = "$danger",
								},
								ui.text {
									item.payload.text,
									literal = true,
									wrap = true,
									text_size = SUB,
									color = "$text.primary",
								},
							},
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.outbox_discard"),
								id = `shared-bot-outbox-discard-{item.idempotencyKey}`,
								tone = "ghost",
								size = "xs",
								on_click = function()
									discard_outbox(item)
								end,
							},
						}
					end, {
						key = function(item: SharedBotsStore.OutboxItem): string
							return item.idempotencyKey
						end,
						w_full = true,
					}),
				}),
				ui.show(function(): boolean
					return doc:get() ~= nil and sync:get().shown
				end, ui.column {
					id = "bot-dashboard-shared-sync",
					class = "bot-dashboard-shared-sync",
					w_full = true,
					gap = ui.raw(3, "compact sync source and verification lines"),
					px = "$space.2",
					pt = "$space.2",
					pb = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_members.sync_label"),
							text_size = SUB,
							color = "$text.tertiary",
						},
						ui.show(function(): boolean
							return sync:get().source == "owner"
						end, badge.Badge {
							locale.t("bot_dashboard.widgets.shared_members.sync_source_owner"),
							tone = "accent",
							size = "sm",
							shape = "pill",
							class = "bot-dashboard-shared-sync-source-owner",
						}),
						ui.show(function(): boolean
							return sync:get().source == "peer"
						end, badge.Badge {
							function(): string
								local state = sync:get()
								return locale.s("bot_dashboard.widgets.shared_members.sync_source_peer", {
									device = state.peerDeviceName or state.peerDeviceId or "",
								})
							end,
							tone = "info",
							size = "sm",
							shape = "pill",
							class = "bot-dashboard-shared-sync-source-peer",
						}),
						ui.show(function(): boolean
							return sync:get().source == nil
						end, badge.Badge {
							locale.t("bot_dashboard.widgets.shared_members.sync_source_unknown"),
							tone = "neutral",
							size = "sm",
							shape = "pill",
							class = "bot-dashboard-shared-sync-source-unknown",
						}),
						ui.show(function(): boolean
							return sync:get().stale
						end, badge.Badge {
							locale.t("bot_dashboard.widgets.shared_members.stale"),
							tone = "warning",
							size = "sm",
							shape = "pill",
							class = "bot-dashboard-shared-sync-stale",
						}),
					},
					ui.text {
						id = "bot-dashboard-shared-sync-generation",
						class = "bot-dashboard-shared-sync-generation",
						function(): string
							local state = sync:get()
							if state.epoch ~= nil and state.generation ~= nil then
								return locale.s("bot_dashboard.widgets.shared_members.sync_epoch_generation", {
									epoch = state.epoch,
									generation = state.generation,
								})
							end
							if state.generation ~= nil then
								return locale.s("bot_dashboard.widgets.shared_members.sync_generation", {
									generation = state.generation,
								})
							end
							return locale.s("bot_dashboard.widgets.shared_members.sync_generation_unknown")
						end,
						w_full = true,
						text_size = SUB,
						color = "$text.secondary",
					},
					ui.row {
						id = "bot-dashboard-shared-sync-verified",
						class = "bot-dashboard-shared-sync-verified",
						w_full = true,
						items = "center",
						gap = ui.raw(3, "a timestamp's label and its relative words"),
						ui.text {
							locale.t("bot_dashboard.widgets.shared_members.sync_last_verified"),
							text_size = SUB,
							color = "$text.tertiary",
							opacity = ui.raw(0.55, "Crosspond's timestamp: the muted ink at 55%"),
						},
						ui.show(function(): boolean
							return sync:get().verifiedAt == nil
						end, ui.text {
							id = "bot-dashboard-shared-sync-never",
							locale.t("bot_dashboard.widgets.shared_members.sync_never_verified"),
							text_size = SUB,
							color = "$text.tertiary",
						}),
						ui.each(sync_verified, function(slot: { at: number }): Node
							return people.Timestamp { at = slot.at, compact = false, size = "xs", tone = "tertiary" }
						end, {
							key = function(slot: { at: number }): string
								return tostring(slot.at)
							end,
						}),
					},
				}),
				-- SharedBotLink: bind this Shared Bot to a local bot here.
				ui.column {
					id = "shared-bot-links",
					class = "shared-bot-links",
					w_full = true,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						justify = "between",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_room.link_heading"),
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
						ds.Button {
							locale.t("bot_dashboard.widgets.shared_room.link_action"),
							id = "shared-bot-link-open",
							tone = "ghost",
							size = "xs",
							on_click = function()
								link_open:set(true)
							end,
						},
					},
					ui.show(function(): boolean
						return #links:get() == 0
					end, ui.text {
						id = "shared-bot-links-empty",
						locale.t("bot_dashboard.widgets.shared_room.link_empty"),
						text_size = SUB,
						color = "$text.tertiary",
					}),
					ui.each(links, function(link: SharedBotsStore.Link): Node
						return ui.row {
							id = `shared-bot-link-{link.localBotId}`,
							class = "shared-bot-link-row",
							w_full = true,
							items = "center",
							gap = "$space.2",
							ui.text {
								function(): string
									return local_bot_name(link.localBotId)
								end,
								grow = 1,
								text_size = SUB,
								color = "$text.primary",
							},
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_room.unlink_action"),
								id = `shared-bot-unlink-{link.localBotId}`,
								tone = "ghost",
								size = "xs",
								on_click = function()
									unlink_bot(link.localBotId)
								end,
							},
						}
					end, {
						key = function(link: SharedBotsStore.Link): string
							return link.localBotId
						end,
						w_full = true,
					}),
				},
				-- Shared memory (separate document): owner edits go through a
				-- previewed diff + explicit approval; members are read-only.
				ui.column {
					id = "shared-bot-memory",
					class = "shared-bot-memory",
					w_full = true,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						justify = "between",
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_memory.heading"),
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
						ui.show(function(): boolean
							return not SharedBotsStore.is_owner(doc:get())
						end, ui.row {
							id = "shared-bot-memory-readonly",
							class = "shared-bot-memory-readonly",
							items = "center",
							badge.Badge {
								locale.s("bot_dashboard.widgets.shared_memory.read_only"),
								tone = "neutral",
								size = "sm",
								shape = "pill",
							},
						}),
					},
					ui.show(function(): boolean
						return #memory_entries:get() == 0
					end, ui.text {
						id = "shared-bot-memory-empty",
						locale.t("bot_dashboard.widgets.shared_memory.empty"),
						text_size = SUB,
						color = "$text.tertiary",
					}),
					ui.each(memory_entries, function(entry: SharedBotsStore.SharedMemoryEntry): Node
						local current = entry
						return ui.column {
							id = `shared-bot-memory-entry-{entry.key}`,
							class = "shared-bot-memory-entry",
							w_full = true,
							gap = "$zeron.space.hair",
							px = "$space.2",
							py = "$space.1",
							rounded = "$radius.sm",
							ui.row {
								w_full = true,
								items = "center",
								justify = "between",
								gap = "$space.1",
								ui.text {
									`{entry.key} · r{entry.revision}`,
									class = "shared-bot-memory-entry-heading",
									text_size = SUB,
									weight = "$font.weight.medium",
									color = "$text.primary",
								},
								ui.row {
									items = "center",
									gap = "$space.1",
									ui.show(function(): boolean
										return SharedBotsStore.is_owner(doc:get())
									end, ds.Button {
										locale.t("bot_dashboard.widgets.shared_memory.edit"),
										id = `shared-bot-memory-edit-{entry.key}`,
										tone = "ghost",
										size = "xs",
										on_click = function()
											memory_key:set(current.key)
											memory_body:set(current.body)
											memory_error:set("")
										end,
									}),
									ui.show(function(): boolean
										return #links:get() > 0
									end, ds.Button {
										locale.t("bot_dashboard.widgets.shared_memory.use_in_bot"),
										id = `shared-bot-memory-use-{entry.key}`,
										tone = "ghost",
										size = "xs",
										on_click = function()
											use_memory_in_bot(current)
										end,
									}),
								},
							},
							ui.text {
								entry.body,
								id = `shared-bot-memory-body-{entry.key}`,
								class = "shared-bot-memory-body",
								literal = true,
								wrap = true,
								text_size = SUB,
								color = "$text.secondary",
							},
						}
					end, {
						key = function(entry: SharedBotsStore.SharedMemoryEntry): string
							return entry.key
						end,
						w_full = true,
					}),
					ui.column {
						id = "shared-bot-memory-proposals",
						class = "shared-bot-memory-proposals",
						w_full = true,
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_memory.proposals_heading"),
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
						ui.show(function(): boolean
							return #memory_proposals:get() == 0
						end, ui.text {
							id = "shared-bot-memory-proposals-empty",
							locale.t("bot_dashboard.widgets.shared_memory.proposals_empty"),
							text_size = SUB,
							color = "$text.tertiary",
						}),
						ui.each(memory_proposals, function(proposal: SharedBotsStore.SharedMemoryProposal): Node
							local current = proposal
							local function is_open(): boolean
								return current.state == "open"
							end
							local function stale(): boolean
								return SharedBotsStore.memory_proposal_stale(doc:get(), current)
							end
							local function is_author(): boolean
								local d = doc:get()
								local membership = if d then d.localMembership else nil
								return membership ~= nil and membership.memberId == current.authorMemberId
							end
							return ui.column {
								id = `shared-bot-memory-proposal-{proposal.id}`,
								class = "shared-bot-memory-proposal",
								w_full = true,
								min_w = 0,
								gap = "$zeron.space.hair",
								px = "$space.2",
								py = "$space.1",
								rounded = "$radius.sm",
								ui.row {
									w_full = true,
									items = "center",
									justify = "between",
									gap = "$space.1",
									ui.row {
										items = "center",
										gap = "$space.1",
										ui.text {
											`{proposal.key} · {proposal.state}`,
											id = `shared-bot-memory-proposal-heading-{proposal.id}`,
											text_size = SUB,
											weight = "$font.weight.medium",
											color = "$text.primary",
										},
										ui.show(function(): boolean
											return is_open() and stale()
										end, ui.text {
											locale.t("bot_dashboard.widgets.shared_memory.proposal_stale_badge"),
											id = `shared-bot-memory-proposal-stale-{proposal.id}`,
											text_size = "$font.size.xs",
											color = "$warning",
										}),
									},
									ui.row {
										items = "center",
										gap = "$space.1",
										ui.show(function(): boolean
											return is_open() and SharedBotsStore.is_owner(doc:get())
										end, ds.Button {
											locale.t("bot_dashboard.widgets.shared_memory.proposal_review"),
											id = `shared-bot-memory-proposal-review-{proposal.id}`,
											tone = "ghost",
											size = "xs",
											on_click = function()
												open_proposal_preview(current)
											end,
										}),
										ui.show(function(): boolean
											return is_open() and SharedBotsStore.is_owner(doc:get())
										end, ds.Button {
											locale.t("bot_dashboard.widgets.shared_memory.proposal_decline"),
											id = `shared-bot-memory-proposal-decline-{proposal.id}`,
											tone = "ghost",
											size = "xs",
											on_click = function()
												decline_proposal(current)
											end,
										}),
										ui.show(function(): boolean
											return is_open() and not SharedBotsStore.is_owner(doc:get()) and is_author()
										end, ds.Button {
											locale.t("bot_dashboard.widgets.shared_memory.proposal_withdraw"),
											id = `shared-bot-memory-proposal-withdraw-{proposal.id}`,
											tone = "ghost",
											size = "xs",
											on_click = function()
												withdraw_proposal(current)
											end,
										}),
									},
								},
								ui.text {
									proposal.note or "",
									id = `shared-bot-memory-proposal-note-{proposal.id}`,
									w_full = true,
									min_w = 0,
									wrap = true,
									text_size = SUB,
									color = "$text.tertiary",
								},
								ui.text {
									proposal.body,
									id = `shared-bot-memory-proposal-body-{proposal.id}`,
									class = "shared-bot-memory-proposal-body",
									w_full = true,
									min_w = 0,
									literal = true,
									wrap = true,
									text_size = SUB,
									color = "$text.secondary",
								},
								ui.show(function(): boolean
									return not is_open() and proposal.acceptedRevision ~= nil
								end, ui.text {
									locale.s("bot_dashboard.widgets.shared_memory.proposal_accepted_revision", {
										revision = proposal.acceptedRevision or 0,
									}),
									w_full = true,
									min_w = 0,
									wrap = true,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
								}),
							}
						end, {
							key = function(proposal: SharedBotsStore.SharedMemoryProposal): string
								return proposal.id
							end,
							w_full = true,
						}),
					},
					ui.show(function(): boolean
						return SharedBotsStore.is_owner(doc:get())
					end, ui.column {
						id = "shared-bot-memory-editor",
						class = "shared-bot-memory-editor",
						w_full = true,
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_memory.owner_only"),
							text_size = SUB,
							color = "$text.tertiary",
						},
						ds.TextField {
							id = "shared-bot-memory-key",
							value = memory_key,
							label = locale.t("bot_dashboard.widgets.shared_memory.key_label"),
							placeholder = locale.t("bot_dashboard.widgets.shared_memory.key_placeholder"),
							w_full = true,
						},
						ds.TextArea {
							id = "shared-bot-memory-draft",
							value = memory_body,
							label = locale.t("bot_dashboard.widgets.shared_memory.body_label"),
							placeholder = locale.t("bot_dashboard.widgets.shared_memory.body_placeholder"),
							rows = 3,
							max_rows = 8,
							w_full = true,
						},
						ui.row {
							w_full = true,
							justify = "end",
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_memory.review"),
								id = "shared-bot-memory-review",
								tone = "secondary",
								size = "sm",
								disabled = function(): boolean
									return (string.match(memory_key:get(), "^%s*(.-)%s*$") or "") == ""
								end,
								on_click = open_memory_preview,
							},
						},
					}),
					ui.show(function(): boolean
						return doc:get() ~= nil and not SharedBotsStore.is_owner(doc:get())
					end, ui.column {
						id = "shared-bot-memory-proposal-editor",
						class = "shared-bot-memory-proposal-editor",
						w_full = true,
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_memory.proposal_owner_note"),
							wrap = true,
							text_size = SUB,
							color = "$text.tertiary",
						},
						ds.TextField {
							id = "shared-bot-memory-proposal-key",
							value = proposal_key,
							label = locale.t("bot_dashboard.widgets.shared_memory.key_label"),
							placeholder = locale.t("bot_dashboard.widgets.shared_memory.key_placeholder"),
							w_full = true,
						},
						ds.TextArea {
							id = "shared-bot-memory-proposal-draft",
							value = proposal_body,
							label = locale.t("bot_dashboard.widgets.shared_memory.body_label"),
							placeholder = locale.t("bot_dashboard.widgets.shared_memory.body_placeholder"),
							rows = 3,
							max_rows = 8,
							w_full = true,
						},
						ds.TextField {
							id = "shared-bot-memory-proposal-note-field",
							value = proposal_note,
							label = locale.t("bot_dashboard.widgets.shared_memory.proposal_note_label"),
							placeholder = locale.t("bot_dashboard.widgets.shared_memory.proposal_note_placeholder"),
							w_full = true,
						},
						ui.row {
							w_full = true,
							justify = "end",
							ds.Button {
								locale.t("bot_dashboard.widgets.shared_memory.proposal_submit"),
								id = "shared-bot-memory-proposal-submit",
								tone = "secondary",
								size = "sm",
								disabled = function(): boolean
									return (string.match(proposal_key:get(), "^%s*(.-)%s*$") or "") == ""
								end,
								on_click = submit_memory_proposal,
							},
						},
					}),
					ui.show(function(): boolean
						return #memory_history:get() > 0
					end, ui.column {
						id = "shared-bot-memory-history",
						class = "shared-bot-memory-history",
						w_full = true,
						gap = "$space.1",
						ui.text {
							locale.t("bot_dashboard.widgets.shared_memory.history_heading"),
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
						ui.each(memory_history, function(revision: SharedBotsStore.SharedMemoryRevision): Node
							local current = SharedBotsStore.memory_entry(doc:get(), revision.key)
							local is_current = current ~= nil and current.revision == revision.revision
							return ui.column {
								id = `shared-bot-memory-revision-{revision.key}-{revision.revision}`,
								class = "shared-bot-memory-revision",
								w_full = true,
								gap = "$zeron.space.hair",
								px = "$space.2",
								py = "$space.1",
								rounded = "$radius.sm",
								ui.row {
									w_full = true,
									items = "center",
									justify = "between",
									gap = "$space.1",
									ui.text {
										`{revision.key} · r{revision.revision}`,
										text_size = SUB,
										color = "$text.secondary",
									},
									ui.show(function(): boolean
										return SharedBotsStore.is_owner(doc:get()) and not is_current
									end, ds.Button {
										locale.t("bot_dashboard.widgets.shared_memory.rollback"),
										id = `shared-bot-memory-rollback-{revision.key}-{revision.revision}`,
										tone = "ghost",
										size = "xs",
										on_click = function()
											open_rollback(revision)
										end,
									}),
								},
								ui.text {
									revision.body,
									id = `shared-bot-memory-revision-body-{revision.key}-{revision.revision}`,
									class = "shared-bot-memory-revision-body",
									literal = true,
									wrap = true,
									text_size = SUB,
									color = "$text.tertiary",
								},
							}
						end, {
							key = function(revision: SharedBotsStore.SharedMemoryRevision): string
								return `{revision.key}@{revision.revision}`
							end,
							w_full = true,
						}),
					}),
					ui.show(function(): boolean
						return memory_error:get() ~= ""
					end, ui.text {
						id = "shared-bot-memory-error",
						function(): string
							return memory_error:get()
						end,
						literal = true,
						wrap = true,
						text_size = SUB,
						color = "$danger",
					}),
				},
				ui.show(function(): boolean
					return room_error:get() ~= ""
				end, ui.text {
					id = "shared-bot-room-error",
					function(): string
						return room_error:get()
					end,
					literal = true,
					wrap = true,
					text_size = SUB,
					color = "$danger",
				}),
			}),
		},
		post_dialog,
		link_dialog,
		memory_edit_dialog,
		rollback_dialog,
	})
end)

local function shared_members_widget(bot: string, props: { opening_chat: (id: string, title: string) -> () }, height: () -> number): Node
	return SharedMembersWidget { bot = bot, height = height, opening_chat = props.opening_chat }
end

local function fmt_count(n: number): string
	if n >= 1_000_000 then
		return string.format("%.1fM", n / 1_000_000)
	elseif n >= 1_000 then
		return string.format("%.1fk", n / 1_000)
	end
	return tostring(math.floor(n))
end

local function fmt_usd(usd: number): string
	if usd >= 1 then
		return string.format("%.2f", usd)
	elseif usd > 0 then
		return string.format("%.4f", usd)
	end
	return "0.00"
end

local function usage_widget(bot: string, height: () -> number): Node
	local snap = ui.computed(function(): any
		local days = usage_range:get()
		UsageStore.follow(bot, tostring(days), days)
		local report = UsageStore.of(bot)
		local t = if report then report.totals else nil
		local top = report and report.models and report.models[1]
		local model_of = if top then (top.model or top.provider or "") else ""
		local model_text = if top
			then locale.s("bot_dashboard.widgets.usage.model_line", {
				model = model_of,
				tokens = fmt_count(top.totals.activeTokens),
			})
			else ""
		return {
			days = days,
			loading = UsageStore.loading(bot),
			records = if t then t.records else 0,
			active = if t then t.activeTokens else 0,
			total = if t then t.totalTokens else 0,
			cached = if t then t.cachedInputTokens else 0,
			cost = if t then t.costUsd else nil,
			model_text = model_text,
			unpriced = if t then t.unpricedRecords else 0,
		}
	end)
	local function range_button(days: number, label: string): Node
		return ui.button {
			id = `bot-dashboard-usage-range-{days}`,
			class = "bot-dashboard-usage-range",
			h = 22,
			px = "$space.1",
			items = "center",
			rounded = "$radius.sm",
			bg = function(): string
				return if usage_range:get() == days then "$zeron.selected.flat.bg" else "#00000000"
			end,
			hover = { bg = "$hover" },
			focus = control.ring,
			cursor = "pointer",
			label = label,
			on_click = function()
				usage_range:set(days)
			end,
			ui.text {
				label,
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
		}
	end
	return sections.card("bot-dashboard-usage-card", {
		sections.heading("bot-dashboard-usage", title_of("usage"), function(): string
			local s = snap:get()
			return locale.s("bot_dashboard.widgets.usage.caption", { days = s.days })
		end),
		sections.rule(),
		CappedScroll {
			scroll_id = "bot-dashboard-widget-usage-scroll",
			max_h = height,
			ui.column {
				id = "bot-dashboard-usage-body",
				w_full = true,
				gap = "$space.2",
				px = "$space.2",
				py = "$space.2",
				ui.row {
				w_full = true,
				items = "center",
				gap = "$space.1",
				range_button(7, locale.s("bot_dashboard.widgets.usage.range_7")),
				range_button(30, locale.s("bot_dashboard.widgets.usage.range_30")),
				range_button(90, locale.s("bot_dashboard.widgets.usage.range_90")),
				ui.div { grow = 1 },
				ui.show(function(): boolean
					return snap:get().loading
				end, ui.text {
					locale.s("bot_dashboard.widgets.usage.loading"),
					text_size = SUB,
					color = "$text.tertiary",
				}),
			},
			ui.row {
				id = "bot-dashboard-usage-active",
				w_full = true,
				items = "baseline",
				gap = "$space.1",
				ui.text {
					id = "bot-dashboard-usage-active-num",
					function(): string
						return fmt_count(snap:get().active)
					end,
					text_size = "$font.size.xl",
					weight = "$font.weight.semibold",
					color = "$text.primary",
				},
				ui.text {
					locale.s("bot_dashboard.widgets.usage.active"),
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
			ui.text {
				id = "bot-dashboard-usage-total",
				function(): string
					local s = snap:get()
					return locale.s("bot_dashboard.widgets.usage.total", {
						tokens = fmt_count(s.total),
						cached = fmt_count(s.cached),
					})
				end,
				w_full = true,
				text_size = SUB,
				color = "$text.secondary",
			},
			ui.text {
				id = "bot-dashboard-usage-cost",
				function(): string
					local s = snap:get()
					if s.cost ~= nil then
						return locale.s("bot_dashboard.widgets.usage.cost", { usd = fmt_usd(s.cost) })
					end
					return locale.s("bot_dashboard.widgets.usage.no_cost")
				end,
				w_full = true,
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
				ui.show(function(): boolean
					return snap:get().model_text ~= ""
				end, ui.text {
					id = "bot-dashboard-usage-model",
					function(): string
						return snap:get().model_text
					end,
					w_full = true,
					truncate = true,
					text_size = SUB,
					color = "$text.tertiary",
				}),
			},
		},
	})
end

-- A widget a plugin added ("zeron.widget"): the Dashboard draws its card,
-- title, height cap and CappedScroll as for its own widgets, and gives the
-- plugin's placeholder the bot and its linked projects to draw the body
-- from. With the plugin off the widget is not listed at all, so nothing of
-- it is built or asked.
local function plugin_projects(bot: string): { string }
	local out: { string } = {}
	local b = sections.live_bot(bot)
	if b ~= nil and type(b.projects) == "table" then
		for _, link in b.projects do
			local id = if type(link) == "table" then (link.spaceId or link.id) else nil
			if type(id) == "string" and id ~= "" then
				table.insert(out, id)
			end
		end
	end
	return out
end

local function plugin_widget(bot: string, meta: any, height: () -> number): Node
	return sections.card(`bot-dashboard-{meta.id}-card`, {
		sections.heading(`bot-dashboard-{meta.id}`, meta.title, function(): string
			return if meta.description ~= "" then meta.description else meta.plugin_name
		end),
		sections.rule(),
		CappedScroll {
			scroll_id = `bot-dashboard-widget-{meta.id}-scroll`,
			max_h = height,
			ui.column {
				w_full = true,
				provide = {
					widget = {
						id = meta.widget,
						plugin = meta.plugin,
						bot = bot,
						projects = plugin_projects(bot),
					},
				},
				ui.column {
					class = `plugin-widget plugin-{meta.plugin}`,
					w_full = true,
				},
			},
		},
	})
end

export type GridProps = {
	bot: string,
	opening_chat: (id: string, title: string) -> (),
	opening_task: (id: string) -> (),
	new_chat: () -> (),
}

local function widget_content(id: string, bot: string, props: GridProps, height: () -> number): Node
	if id == "tasks" then
		return tasks_widget(bot, props.opening_task, height)
	end
	if id == "automations" then
		return automation_widget(bot, height)
	end
	if id == "usage" then
		return usage_widget(bot, height)
	end
	if id == "shared_members" then
		return shared_members_widget(bot, props, height)
	end
	if id == "kpi" then
		return kpi_widget(bot, props.new_chat, props.opening_chat, height)
	end
	local meta = plugin_meta(id)
	if meta then
		return plugin_widget(bot, meta, height)
	end
	return ui.div {}
end

local function control_button(props: {
	id: string,
	label: string,
	text: string?,
	icon: Icon.Name?,
	lit: boolean?,
	disabled: boolean?,
	on_click: () -> (),
}): Node
	local children: { Node } = {}
	if props.icon then
		table.insert(children, ui.div { color = "$text.secondary", Icon { name = props.icon, size = 12 } })
	end
	if props.text then
		table.insert(children, ui.text {
			props.text,
			text_size = SUB,
			weight = "$font.weight.medium",
			color = "$text.secondary",
		})
	end
	return ui.button {
		id = props.id,
		class = "bot-dashboard-widget-control",
		h = 24,
		min_w = 24,
		px = "$space.1",
		items = "center",
		justify = "center",
		gap = ui.raw(3, "a small control glyph and its label"),
		rounded = "$radius.sm",
		bg = if props.lit then "$zeron.selected.flat.bg" else "#00000000",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		cursor = if props.disabled then "default" else "pointer",
		disabled = props.disabled == true,
		label = props.label,
		on_click = props.on_click,
		table.unpack(children),
	}
end

function M.Grid(props: GridProps): Node
	return ui.component(function(p: GridProps): Node
		local bot = p.bot
		local root = ui.ref()
		local resize_start = ui.use_state(nil :: { id: string, x: number, span: number }?)
		local dragging = ui.use_state(nil :: string?)
		local drop_at = ui.use_state(nil :: { id: string, after: boolean }?)

		local function is_editing(): boolean
			return editing:get() == bot
		end
		local narrow = ui.computed(function(): boolean
			local w = root.width or 0
			return w > 0 and w < NARROW
		end)
		local source = ui.computed(function(): { Entry }
			if is_editing() then
				return draft_for(bot)
			end
			return saved_for(bot)
		end)
		local listed = ui.computed(function(): { Entry }
			local out: { Entry } = {}
			local reg: { [string]: boolean } = {}
			for _, w in plugin_widgets:get() do
				reg[w.id] = true
			end
			for _, e in source:get() do
				-- (A plugin widget whose plugin is off stays in the saved layout
				-- but isn't drawn until it's on again.)
				if not e.hidden and (e.plugin == nil or reg[e.id] == true) then
					table.insert(out, e)
				end
			end
			return out
		end)

		local function entry_of(id: string): Entry?
			for _, e in source:get() do
				if e.id == id then
					return e
				end
			end
			return nil
		end

		local function height_of(id: string): number
			local cur = entry_of(id)
			return if cur then cur.height else default_height(id)
		end

		local function widget_cell(e: Entry): Node
			local now = ui.computed(function(): boolean
				return editing:get() == bot
			end)
			local span_now = e.span
			local function controls(): Node
				local function size_button(label: string, span: number): Node
					return control_button {
						id = `bot-dashboard-widget-{e.id}-size-{span}`,
						label = locale.s("bot_dashboard.widgets.size_label", { name = title_of_entry(e), size = label }),
						text = label,
						lit = span_now == span,
						on_click = function()
							set_entry(bot, e.id, function(cur: Entry): Entry
								return { id = cur.id, span = span, hidden = cur.hidden, height = cur.height, plugin = cur.plugin, widget = cur.widget }
							end)
						end,
					}
				end
				return ui.row {
					id = `bot-dashboard-widget-{e.id}-ctl`,
					class = "bot-dashboard-widget-ctl",
					absolute = true,
					top = ui.raw(34, "just under a widget's 30-point header and its rule"),
					right = "$space.1",
					items = "center",
					gap = "$zeron.space.hair",
					h = 28,
					px = "$space.1",
					rounded = "$radius.md",
					bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
					border = 1,
					border_color = "$zeron.settings.edge",
					control_button {
						id = `bot-dashboard-widget-{e.id}-up`,
						label = locale.s("bot_dashboard.widgets.move_up", { name = title_of_entry(e) }),
						icon = "alt-arrow-up",
						on_click = function()
							move_by(bot, e.id, -1)
						end,
					},
					control_button {
						id = `bot-dashboard-widget-{e.id}-down`,
						label = locale.s("bot_dashboard.widgets.move_down", { name = title_of_entry(e) }),
						icon = "alt-arrow-down",
						on_click = function()
							move_by(bot, e.id, 1)
						end,
					},
					size_button("S", 2),
					size_button("M", 3),
					size_button("L", 6),
					control_button {
						id = `bot-dashboard-widget-{e.id}-height-shorter`,
						label = locale.s("bot_dashboard.widgets.height_shorter", { name = title_of_entry(e) }),
						icon = "minus",
						on_click = function()
							adjust_height(bot, e.id, -HEIGHT_STEP)
						end,
					},
					ui.text {
						function(): string
							return tostring(height_of(e.id))
						end,
						text_size = SUB,
						color = "$text.tertiary",
						tabular = true,
					},
					control_button {
						id = `bot-dashboard-widget-{e.id}-height-taller`,
						label = locale.s("bot_dashboard.widgets.height_taller", { name = title_of_entry(e) }),
						icon = "plus",
						on_click = function()
							adjust_height(bot, e.id, HEIGHT_STEP)
						end,
					},
					control_button {
						id = `bot-dashboard-widget-{e.id}-hide`,
						label = locale.s("bot_dashboard.widgets.hide", { name = title_of_entry(e) }),
						icon = "close",
						on_click = function()
							set_entry(bot, e.id, function(cur: Entry): Entry
								return { id = cur.id, span = cur.span, hidden = true, height = cur.height, plugin = cur.plugin, widget = cur.widget }
							end)
						end,
					},
				}
			end

			local cell_children: { any } = {
				-- (Blocks the widget's own controls while editing, so a drag or
				-- a resize never opens a chat or a task by accident.)
				ui.show(now, function(): Node
					return ui.div {
						id = `bot-dashboard-widget-{e.id}-mask`,
						absolute = true,
						left = 0,
						right = 0,
						top = 0,
						bottom = 0,
					}
				end),
				widget_content(e.id, bot, p, function(): number
					return height_of(e.id)
				end),
				ui.show(now, function(): Node
					return ui.div {
						id = `bot-dashboard-widget-{e.id}-grip`,
						absolute = true,
						top = ui.raw(7, "centred in a widget's 30-point header"),
						left = "$space.1",
						color = "$text.tertiary",
						pointer_events = "none",
						Icon { name = "grip", size = 12 },
					}
				end),
				ui.show(now, controls),
				ui.show(function(): boolean
					return now:get() and not narrow:get()
				end, function(): Node
					return ui.div {
						id = `bot-dashboard-widget-{e.id}-resize`,
						class = "bot-dashboard-widget-resize",
						absolute = true,
						right = 0,
						bottom = 0,
						w = 22,
						h = 22,
						cursor = "nwse_resize",
						items = "end",
						justify = "end",
						p = "$space.1",
						color = "$text.tertiary",
						on_press = function(ev: any)
							local cur = entry_of(e.id)
							resize_start:set({ id = e.id, x = ev.x, span = if cur then cur.span else e.span })
						end,
						on_pointer_move = function(ev: any)
							local s = resize_start:peek()
							if s == nil or s.id ~= e.id then
								return
							end
							local w = root.width or 0
							local cols = if narrow:peek() then 1 else COLUMNS
							local col_w = math.max(1, w / cols)
							local next_span = math.clamp(s.span + math.floor((ev.x - s.x) / col_w + 0.5), 1, COLUMNS)
							local cur = entry_of(e.id)
							if cur == nil or cur.span == next_span then
								return
							end
							set_entry(bot, e.id, function(row: Entry): Entry
								return { id = row.id, span = next_span, hidden = row.hidden, height = row.height, plugin = row.plugin, widget = row.widget }
							end)
						end,
						on_release = function()
							resize_start:set(nil)
						end,
						Icon { name = "arrow-down", size = 10 },
					}
				end),
				ui.show(function(): boolean
					local d = drop_at:get()
					return d ~= nil and d.id == e.id
				end, function(): Node
					local edge_left = ui.computed(function(): boolean
						local d = drop_at:get()
						return d ~= nil and d.id == e.id and not d.after and not narrow:get()
					end)
					local edge_right = ui.computed(function(): boolean
						local d = drop_at:get()
						return d ~= nil and d.id == e.id and d.after and not narrow:get()
					end)
					local edge_top = ui.computed(function(): boolean
						local d = drop_at:get()
						return d ~= nil and d.id == e.id and not d.after and narrow:get()
					end)
					local edge_bottom = ui.computed(function(): boolean
						local d = drop_at:get()
						return d ~= nil and d.id == e.id and d.after and narrow:get()
					end)
					return ui.column {
						id = `bot-dashboard-widget-{e.id}-drop`,
						absolute = true,
						left = 0,
						right = 0,
						top = 0,
						bottom = 0,
						pointer_events = "none",
						ui.div {
							absolute = true,
							left = 0,
							top = 0,
							bottom = 0,
							w = 2,
							bg = "$accent",
							hidden = function(): boolean
								return not edge_left:get()
							end,
						},
						ui.div {
							absolute = true,
							right = 0,
							top = 0,
							bottom = 0,
							w = 2,
							bg = "$accent",
							hidden = function(): boolean
								return not edge_right:get()
							end,
						},
						ui.div {
							absolute = true,
							left = 0,
							right = 0,
							top = 0,
							h = 2,
							bg = "$accent",
							hidden = function(): boolean
								return not edge_top:get()
							end,
						},
						ui.div {
							absolute = true,
							left = 0,
							right = 0,
							bottom = 0,
							h = 2,
							bg = "$accent",
							hidden = function(): boolean
								return not edge_bottom:get()
							end,
						},
					}
				end),
			}

			local cell_props: { [any]: any } = {
				id = `bot-dashboard-widget-{e.id}`,
				class = "bot-dashboard-widget",
				w_full = true,
				relative = true,
				col_span = function(): number
					if narrow:get() then
						return 1
					end
					local cur = entry_of(e.id)
					local span = if cur then cur.span else e.span
					return math.clamp(span, 1, COLUMNS)
				end,
				items = "stretch",
				gap = "$zeron.space.hair",
				opacity = function(): number
					return if dragging:get() == e.id then 0.45 else 1
				end,
				focusable = function(): boolean
					return now:get()
				end,
				on_drag = function(): any
					if not now:peek() then
						return nil
					end
					dragging:set(e.id)
					return { widget = e.id }
				end,
				on_drag_end = function()
					dragging:set(nil)
					drop_at:set(nil)
				end,
				drop_when = function(payload: any): boolean
					return now:peek() and type(payload) == "table" and type(payload.widget) == "string" and payload.widget ~= e.id
				end,
				on_drag_over = function(_payload: any, ev: any)
					if not now:peek() then
						return
					end
					local after = if narrow:peek() then ev.local_y > ev.h / 2 else ev.local_x > ev.w / 2
					drop_at:set({ id = e.id, after = after })
				end,
				on_drag_leave = function()
					local d = drop_at:peek()
					if d ~= nil and d.id == e.id then
						drop_at:set(nil)
					end
				end,
				on_drop = function(payload: any, ev: any)
					local after = if narrow:peek() then ev.local_y > ev.h / 2 else ev.local_x > ev.w / 2
					update_draft(bot, function(list: { Entry }): { Entry }
						return move_relative(list, payload.widget, e.id, after)
					end)
					dragging:set(nil)
					drop_at:set(nil)
				end,
				on_key = function(ev: any): boolean?
					if not now:peek() or not ev.alt then
						return nil
					end
					if ev.key == "ArrowUp" or ev.key == "ArrowLeft" then
						move_by(bot, e.id, -1)
						return true
					elseif ev.key == "ArrowDown" or ev.key == "ArrowRight" then
						move_by(bot, e.id, 1)
						return true
					end
					return nil
				end,
			}
			for i, child in cell_children do
				cell_props[i] = child
			end
			return ui.column(cell_props)
		end

		local function palette(): Node
			local items: { Node } = {}
			local function palette_item(w: { id: string, title: string, desc: string })
				local function entry(): Entry?
					for _, e in draft_for(bot) do
						if e.id == w.id then
							return e
						end
					end
					return nil
				end
				local function placed(): boolean
					local e = entry()
					return e ~= nil and not e.hidden
				end
				table.insert(items, ui.row {
					id = `bot-dashboard-widget-palette-{w.id}`,
					class = "bot-dashboard-widget-palette-item",
					w_full = true,
					items = "center",
					gap = "$space.2",
					px = "$space.2",
					py = "$space.1",
					rounded = "$radius.md",
					border = 1,
					border_color = "$zeron.settings.edge",
					ui.column {
						grow = 1,
						min_w = 0,
						gap = "$zeron.space.hair",
						ui.text {
							w.title,
							w_full = true,
							truncate = true,
							text_size = "$font.size.sm",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						ui.text {
							function(): string
								if placed() then
									return locale.s("bot_dashboard.widgets.placed")
								end
								return if w.desc ~= "" then w.desc else locale.s("bot_dashboard.widgets.hidden_desc")
							end,
							w_full = true,
							truncate = true,
							text_size = SUB,
							color = "$text.tertiary",
						},
					},
					ui.button {
						id = `bot-dashboard-widget-add-{w.id}`,
						class = "bot-dashboard-widget-add",
						h = 24,
						px = "$space.2",
						items = "center",
						gap = "$space.1",
						rounded = "$radius.md",
						bg = "$zeron.settings.tint",
						hover = { bg = "$hover" },
						focus = control.ring,
						cursor = function(): string
							return if placed() then "default" else "pointer"
						end,
						disabled = function(): boolean
							return placed()
						end,
						label = locale.s("bot_dashboard.widgets.add_named", { name = w.title }),
						on_click = function()
							add_widget(bot, w.id)
						end,
						ui.text {
							function(): string
								return if placed()
									then locale.s("bot_dashboard.widgets.placed")
									else locale.s("bot_dashboard.widgets.add")
							end,
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
					},
				})
			end
			for _, w in CATALOG do
				palette_item { id = w.id, title = title_of(w.id), desc = "" }
			end
			for _, w in plugin_widgets:get() do
				palette_item {
					id = w.id,
					title = w.title,
					desc = if w.description ~= "" then w.description else locale.s("bot_dashboard.widgets.from_plugin", { plugin = w.plugin_name }),
				}
			end
			return ui.column {
				id = "bot-dashboard-widget-palette",
				class = "bot-dashboard-widget-palette",
				w_full = true,
				gap = "$space.1",
				p = "$space.2",
				rounded = "$radius.lg",
				bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
				border = 1,
				border_color = "$zeron.settings.edge",
				ui.text {
					locale.s("bot_dashboard.widgets.palette_title"),
					text_size = SUB,
					weight = "$font.weight.semibold",
					color = "$text.tertiary",
				},
				ui.column { w_full = true, gap = "$space.1", table.unpack(items) },
			}
		end

		return ui.column {
			ref = root,
			id = "bot-dashboard-widgets",
			class = "bot-dashboard-widgets",
			w_full = true,
			gap = GAP,
			ui.show(function(): boolean
				return is_editing()
			end, function(): Node
				return ui.column {
					id = "bot-dashboard-editbar",
					class = "bot-dashboard-editbar",
					w_full = true,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						flex_wrap = true,
						px = "$space.2",
						py = "$space.1",
						rounded = "$radius.lg",
						bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
						border = 1,
						border_color = "$zeron.settings.edge",
						ui.text {
							locale.s("bot_dashboard.widgets.editing"),
							text_size = SUB,
							weight = "$font.weight.semibold",
							color = "$text.primary",
						},
						ui.text {
							locale.s("bot_dashboard.widgets.edit_hint"),
							grow = 1,
							min_w = 160,
							wrap = true,
							text_size = SUB,
							color = "$text.tertiary",
						},
						ui.button {
							id = "bot-dashboard-widget-add",
							class = "bot-dashboard-widget-add-toggle",
							h = 26,
							px = "$space.2",
							items = "center",
							gap = "$space.1",
							rounded = "$radius.md",
							bg = "#00000000",
							hover = { bg = "$hover" },
							focus = control.ring,
							cursor = "pointer",
							label = locale.s("bot_dashboard.widgets.add_widget"),
							on_click = function()
								palette_open:set(not palette_open:peek())
							end,
							ui.div { color = "$text.secondary", Icon { name = "plus", size = 12 } },
							ui.text {
								locale.t("bot_dashboard.widgets.add_widget"),
								text_size = SUB,
								weight = "$font.weight.medium",
								color = "$text.secondary",
							},
						},
						ui.button {
							id = "bot-dashboard-widget-reset",
							class = "bot-dashboard-widget-reset",
							h = 26,
							px = "$space.2",
							items = "center",
							rounded = "$radius.md",
							bg = "#00000000",
							hover = { bg = "$hover" },
							focus = control.ring,
							cursor = "pointer",
							label = locale.s("bot_dashboard.widgets.reset"),
							on_click = function()
								drafts:set_key(bot, default_list())
							end,
							ui.text {
								locale.t("bot_dashboard.widgets.reset"),
								text_size = SUB,
								weight = "$font.weight.medium",
								color = "$text.secondary",
							},
						},
						ui.button {
							id = "bot-dashboard-widget-done",
							class = "bot-dashboard-widget-done",
							h = 26,
							px = "$space.2",
							items = "center",
							rounded = "$radius.md",
							bg = "$accent",
							hover = { bg = "$accent.hover" },
							focus = control.ring,
							cursor = "pointer",
							label = locale.s("bot_dashboard.widgets.done"),
							on_click = function()
								finish_edit(bot)
							end,
							ui.text {
								locale.t("bot_dashboard.widgets.done"),
								text_size = SUB,
								weight = "$font.weight.semibold",
								color = "$accent.text",
							},
						},
					},
					ui.show(function(): boolean
						return palette_open:get()
					end, palette),
				}
			end),
			ui.show(function(): boolean
				return #listed:get() == 0
			end, sections.card("bot-dashboard-widgets-empty-card", {
				sections.padded(sections.nothing("bot-dashboard-widgets-empty", locale.s("bot_dashboard.widgets.empty"))),
			})),
			ui.each(listed, widget_cell, {
				key = function(e: Entry): string
					return e.id
				end,
				grid = true,
				cols = function(): number
					return if narrow:get() then 1 else COLUMNS
				end,
				gap = GAP,
				items = "start",
				w_full = true,
			}),
		}
	end)(props)
end

return M

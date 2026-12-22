--!strict
-- The right sidebar in a bot's context: the bot's own information surface
-- (ADR 0016, issue #38). A bot's conversation, and the child threads it
-- started, show this instead of the panel's home: who the bot is, what its
-- threads are doing right now, its automations, a way into the archive of
-- every thread, and — behind the gear at its top right — the bot's own
-- settings, stacked in collapsible groups. No tabs and no mode switch: the
-- operational view is simply what the pane shows.
--
--   BotInfo.context(chat)   the bot a chat belongs to, if it is one's:
--                           `{ bot, chat }` (a bot's conversation, or a
--                           thread it started — both carry its id)
--   BotInfo.Pane { chat = fn, opening = fn(child, title),
--                  open_kind = fn(kind) }
--
-- `opening` opens a thread's child chat (a lane, as the archive's rows do);
-- `open_kind` opens a panel tab of the bot's own (its terminal, its files).
-- The archive of every thread is the pane's own nested view (issue #164),
-- entered from the All threads row and left by its back row, as the settings
-- and task views are — never a tab or a dead end of its own.
--
-- The threads are read again as the conversation moves
-- (`account/bot_threads`), never on a timer, as the archive reads them.

local ds = require("@ds")
local badge = require("@ds/badge")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local material = require("@ds/material")
local PanelHome = require("@ds/panel_home")
local IconButton = require("@ds/icon_button").IconButton
local BotThreadsStore = require("@account/bot_threads")
local TasksStore = require("@account/tasks")
local AutomationsStore = require("@account/automations")
local AutomationsSection = require("@app/screens/panel/automations")
local AddProject = require("@app/screens/shell/add_project")
local BotView = require("@app/screens/panel/bot_view")
local ThreadsView = require("@app/screens/panel/bot_threads")
local TaskGraph = require("@app/screens/panel/task_graph")
local sessions = require("@account/sessions")
local mcp = require("@account/mcp")
local limits = require("@account/limits")
local send_mode = require("@account/send_mode")
local subbots = require("@account/subbots")
local chat_store = require("@app/screens/chat/store")
local toast = require("@ds/toast")
local Links = require("@ds/links")

local M = {}

local PAD = "$space.2"
local GAP = "$zeron.list.gap"
local ROW = 44
-- The built-in bot whose zeron tool profile the engine keeps full (issue
-- #659): its switches are shown on and read-only, with the reason said.
local SETTINGS_BOT_ID = "settings"
-- The optional zeron tool categories this build offers, in display order.
local TOOL_CATEGORIES = { "plugins", "templates", "themes" }
-- A settings group's summary line, under its title.
local SUB = "$font.size.xs"

-- The pane's cards (issue #84): the settings pages' group surface — a quiet
-- fill, a hairline edge, its corner clipping what stands in it — worn at the
-- pane's width, so each part of the bot's surface reads as one thing rather
-- than as rows on one plane. A step tighter than a page card's corner, as the
-- pane's own rows are (`PanelHome.ROW_RADIUS`).
local CARD = "$radius.lg"
-- Where a card's contents stand from its edge (its title, a thread, a quiet
-- line): the row inset the pane's rows already keep.
local CARD_PAD = PAD
-- Where an open group's content stands from its edge: further in than the
-- summary row above it, so it reads as enclosed by its group rather than as
-- loose text under a heading.
local BODY_PAD = "$space.3"
-- Between a view's cards: air enough that two surfaces never run together.
local SECTION_GAP = "$space.3"

-- The view the pane shows: "ops" (the bot at work), "settings", or one
-- task's detail (issue #117). Kept outside the view (`panel/bot_view`), so a
-- reload, a template swapped in, or the pane built again finds it where it
-- was — per conversation, so two bots remember their own.
-- Which settings groups are open, by `chat/group`.
local open_groups = ui.state("panel_bot_info_groups", {} :: { [string]: boolean })

export type Context = { bot: sessions.Bot, chat: sessions.Chat }

-- The bot `chat` belongs to: its conversation, or a thread it started (both
-- rows carry the bot's id — ADR 0009). nil: an ordinary chat, whose panel is
-- the panel's as it always was.
function M.context(chat: string?): Context?
	if chat == nil or chat == "" then
		return nil
	end
	local now = sessions.now:get()
	for _, c in now.chats or {} do
		if c.id == chat then
			-- (`bot` is the row's bot id: a field the rows carry, beside the
			-- typed shape's own.)
			local id = (c :: any).bot
			if type(id) ~= "string" or id == "" then
				return nil
			end
			for _, b in now.bots or {} do
				if b.id == id then
					return { bot = b, chat = c }
				end
			end
			return nil
		end
	end
	return nil
end

local function state_kind(t: BotThreadsStore.Thread): status.Kind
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

local function state_word(t: BotThreadsStore.Thread): string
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

local function tone(t: BotThreadsStore.Thread): badge.Tone
	if t.status == "failed" then
		return "danger"
	elseif t.status == "awaitingInput" then
		return "warning"
	elseif t.status == "completed" then
		return "success"
	end
	return "neutral"
end

-- When a thread last moved, as the locale says a time.
local function when(t: BotThreadsStore.Thread): string
	local at = if t.settled > 0 then t.settled else t.updated
	return status.ago(status.since(at))
end

-- How many bots are in a collaboration, as its row says it (issue #253).
local function members_word(t: BotThreadsStore.Thread): string
	return locale.s("ds.chat.collaboration_members", { n = t.members or 0 })
end

-- When something else moved (a task's own stamps, not a thread's), as the
-- locale says a time; nothing for a stamp the read has not brought.
local function at_word(at: number): string?
	if at <= 0 then
		return nil
	end
	return status.ago(status.since(at))
end

-- A task's state as the pane reads it (issue #117): waiting on the person is
-- input, work in flight is working, written down and not begun is queued (a
-- still glyph, never the working ring).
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

-- A conversation's state as the pane's badge: the chat row's own reading
-- (the engine's), never a clock of this pane's.
local function bot_kind(chat: sessions.Chat?): status.Kind?
	local s = if chat then chat.status else nil
	if s == "working" or s == "waiting" or s == "input" or s == "approval" or s == "done" or s == "failed" then
		return s :: status.Kind
	end
	return nil
end

local function device_name(id: string?): string?
	for _, d in sessions.devices:get() do
		if d.id == id then
			return d.name
		end
	end
	return nil
end

-- The bot's row as it now reads (`WatchBots` moves it).
local function live_bot(id: string): sessions.Bot?
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b
		end
	end
	return nil
end

-- The optional zeron tools a bot may be offered (issue #659): absent is the
-- default profile, core tools only; `full` enables all three categories.
local function bot_tool_profile(bot: sessions.Bot?): { profile: string, enabled: { [string]: boolean } }
	local p: any = if bot ~= nil then (bot :: any).toolProfile else nil
	local profile = if type(p) == "table" and (p.profile == "full" or p.profile == "unknown") then p.profile else "default"
	local enabled: { [string]: boolean } = {}
	if profile == "full" then
		for _, category in TOOL_CATEGORIES do
			enabled[category] = true
		end
	elseif type(p) == "table" and type(p.categories) == "table" then
		for _, category in p.categories do
			if type(category) == "string" then
				enabled[category] = true
			end
		end
	end
	return { profile = profile, enabled = enabled }
end

local function tool_enabled(bot: sessions.Bot?, category: string): boolean
	return bot_tool_profile(bot).enabled[category] == true
end

local function tool_count(bot: sessions.Bot?): number
	local n = 0
	for _, category in TOOL_CATEGORIES do
		if tool_enabled(bot, category) then
			n += 1
		end
	end
	return n
end

-- The MCP servers attached to a bot (`Bot.mcpServers`): empty/absent is none,
-- never every server (issue #659).
local function attached_servers(bot: sessions.Bot?): { string }
	local out: { string } = {}
	if bot == nil then
		return out
	end
	local ids: any = (bot :: any).mcpServers
	if type(ids) == "table" then
		for _, id in ids do
			if type(id) == "string" then
				table.insert(out, id)
			end
		end
	end
	return out
end

local function uses_mcp_server(bot: sessions.Bot?, id: string): boolean
	for _, kept in attached_servers(bot) do
		if kept == id then
			return true
		end
	end
	return false
end

-- Whether this bot offers the engine's `development` workflow (issue #999):
-- absent on a row written before the setting existed means enabled.
local function development_workflow_enabled(bot: sessions.Bot?): boolean
	if bot == nil then
		return true
	end
	local value: any = (bot :: any).developmentWorkflow
	return value ~= false
end

local function binding_of(id: string): sessions.BotBinding?
	local b = live_bot(id)
	return if b and type(b.backend) == "table" then b.backend else nil
end

-- A model as the agent declares it: the picker's spelling is `<agent>/<id>`,
-- and only the agent's own prefix comes off — a model's id may hold a `/` of
-- its own (Pi's `opencode-go/deepseek-v4.1-flash`).
local function declared_id(harness: string?, model: string?): string?
	if type(model) ~= "string" or model == "" then
		return nil
	end
	if type(harness) == "string" and harness ~= "" and string.sub(model, 1, #harness + 1) == harness .. "/" then
		return string.sub(model, #harness + 2)
	end
	return model
end

-- Something that pins a model — a bot's binding, or a role's — as its picker
-- reads it: "" where it pins none (the agent's own default is what runs).
local function wired(pinned: { harness: string?, model: string?, reasoning: string? }?): string
	if pinned == nil or type(pinned.model) ~= "string" or pinned.model == "" then
		return ""
	end
	local harness = if type(pinned.harness) == "string" then pinned.harness else ""
	local model = declared_id(harness, pinned.model) or pinned.model
	return if harness == "" then model else `{harness}/{model}`
end

-- This device's catalog (`chat.catalog`, as the composer reads it): the models
-- a bot's binding may name.
local function catalog_model(value: string): any
	for _, m in chat_store.catalog:get().models or {} do
		if m.value == value then
			return m
		end
	end
	return nil
end

-- Write the bot's binding (`SetBotBinding`, the one write the composer's
-- picker and Settings → Bots make too): a model of another agent takes that
-- agent with it, and an effort the model does not declare is let go rather
-- than refused. `revert` puts the picker back on the binding still in use.
local function write_binding(id: string, value: string, reasoning: string?, revert: (() -> ())?)
	local now = binding_of(id)
	local harness = if now and type(now.harness) == "string" then now.harness else ""
	local model: string? = nil
	local kept: string? = nil
	if value ~= "" then
		local m = catalog_model(value)
		if m then
			harness = m.harness or harness
			model = declared_id(harness, value)
		else
			harness = string.match(value, "^([^/]+)/") or harness
			model = declared_id(harness, value)
		end
		-- (A level the picked model does not declare would be refused.)
		for _, level in (if m then m.efforts else nil) or {} do
			if level.value == reasoning then
				kept = reasoning
			end
		end
	end
	sessions.set_bot_binding({ bot = id, harness = harness, model = model, reasoning = kept }):after(function() end, function(err: any)
		toast.show {
			title = locale.s("panel.bot_info.model.failed"),
			body = if type(err) == "table" and type(err.message) == "string" then err.message else nil,
			tone = "danger",
		}
		if revert then
			revert()
		end
	end)
end

-- A card: a fill, a hairline edge and a corner that clips what stands in it,
-- as the settings pages' groups have (ds/settings `Group`), at the pane's
-- width. Its children are the card's own rows: no gaps, no corners of their
-- own — a hairline or the card's edge is what separates them.
local function card(id: string, children: { Node }): Node
	return ui.column {
		id = id,
		class = "panel-bot-info-card",
		w_full = true,
		rounded = CARD,
		bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
		border = 1,
		border_color = "$zeron.settings.edge",
		overflow = "hidden",
		table.unpack(children),
	}
end

-- A card's divider, from its edge to its edge: the settings pages' rule.
local function rule(): Node
	return ui.div {
		class = "panel-bot-info-rule",
		h = 1,
		w_full = true,
		shrink = 0,
		bg = "$zeron.settings.rule",
		aria_hidden = true,
	}
end

-- What a card holds, in from its edge by the row inset (a quiet line where a
-- part has nothing yet).
local function padded(n: Node): Node
	return ui.column { w_full = true, px = CARD_PAD, n }
end

-- A settings group: its title row (a chevron, the title, a summary at its
-- end) and, open, its rows under it — one card around both, split by a
-- hairline at the title. Its open state is kept for the pane (per
-- conversation), so a group left open stays open — but a group never
-- touched starts closed (issue #740): the stack is ten groups long, and
-- opening every body buries the headers it exists to be scanned by.
local function group(chat: string, key: string, title: string, summary: () -> string, body: () -> Node, embedded: boolean?): Node
	local k = `{chat}/{key}`
	local function is_open(): boolean
		local kept = open_groups:get()[k]
		return kept == true
	end
	local contents = {
		ui.button {
			id = `panel-bot-info-group-{key}`,
			class = "panel-bot-info-group",
			w_full = true,
			h = 34,
			px = CARD_PAD,
			gap = "$space.2",
			items = "center",
			bg = "#00000000",
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = control.ring,
			cursor = "pointer",
			expanded = is_open,
			label = title,
			on_click = function()
				open_groups:set_key({ k }, not is_open())
			end,
			ui.div {
				w = 12,
				shrink = 0,
				items = "center",
				color = "$text.tertiary",
				Icon { name = function(): Icon.Name
					return if is_open() then "alt-arrow-down" else "alt-arrow-right"
				end, size = 11 },
			},
			ui.text { title, grow = 1, min_w = 0, truncate = true, text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary" },
			ui.text {
				function(): string
					return if is_open() then "" else summary()
				end,
				shrink = 1,
				truncate = true,
				max_w = 120,
				text_size = SUB,
				color = "$text.tertiary",
			},
		},
		ui.show(is_open, ui.column {
			id = `panel-bot-info-group-{key}-body`,
			w_full = true,
			rule(),
			ui.column {
				w_full = true,
				gap = "$zeron.space.hair",
				px = BODY_PAD,
				pt = "$space.2",
				pb = BODY_PAD,
				body(),
			},
		}),
	}
	if embedded then
		-- Inside a card that already holds the bot row (Settings → Bot): the
		-- group is rows of that card, not a card of its own.
		return ui.column {
			id = `panel-bot-info-group-{key}-card`,
			w_full = true,
			table.unpack(contents),
		}
	end
	return card(`panel-bot-info-group-{key}-card`, contents)
end

-- A row inside a group: a name and, under it, what it is — wrapped, so a
-- long path or model name crosses no edge (the pane is narrow first: no
-- horizontal scroll at 300).
local function field(label: string, value: (string | () -> string), sub: (string | () -> string)?): Node
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		py = ui.raw(6, "a field stands a little taller than the rows around it, so two lines of a value read as one row"),
		ui.text { label, w_full = true, text_size = SUB, color = "$text.tertiary" },
		ui.text { value, w_full = true, wrap = true, text_size = "$font.size.sm", color = "$text.primary" },
		if sub
			then ui.text {
				sub :: any,
				w_full = true,
				wrap = true,
				text_size = SUB,
				color = "$text.secondary",
			}
			else nil,
	}
end

-- A part of a section, named over the rows it holds (the Model section's Bot
-- and Thread halves, issue #106): quieter than a row's own label, so the row
-- is what is read first.
local function part(id: string, words: string): Node
	return ui.row {
		id = id,
		w_full = true,
		py = "$space.1",
		ui.text { words, text_size = SUB, weight = "$font.weight.medium", color = "$text.tertiary" },
	}
end

-- A quiet line where a section has nothing yet: readable, a step back from
-- the rows around it (its container keeps it in from the card's edge).
local function nothing(id: string, words: (string | () -> string)): Node
	return ui.row {
		id = id,
		w_full = true,
		py = "$space.2",
		ui.text { words, wrap = true, text_size = "$font.size.sm", color = "$text.tertiary" },
	}
end

-- What a binding (or a role's model) keeps of an effort: "" where none is
-- pinned.
local function effort_of(pinned: { reasoning: string? }?): string
	if pinned and type(pinned.reasoning) == "string" then
		return pinned.reasoning
	end
	return ""
end

-- The bot's name, editable here (`RenameBot`): the field holds what is
-- being typed, and follows the bot's row whenever it is not being typed in
-- (a name changed from Settings → Bots, or by the settings bot).
local function name_field(id: string): Node
	return ui.component(function(): Node
		local b = live_bot(id)
		local typed = ui.use_state(if b then b.name else "")
		local focused = ui.use_state(false)
		ui.effect(function()
			local now = live_bot(id)
			local name = if now then now.name else ""
			if not focused:peek() and name ~= typed:peek() then
				typed:set(name)
			end
		end)
		local function trimmed(): string
			return (string.gsub(typed:get(), "^%s*(.-)%s*$", "%1"))
		end
		local function save()
			local name = trimmed()
			if name == "" then
				return
			end
			sessions.rename_bot(id, name):after(function() end, function(err: any)
				toast.show {
					title = locale.t("panel.bot_info.name.failed"),
					body = if type(err) == "table" and type(err.message) == "string" then err.message else nil,
					tone = "danger",
				}
			end)
		end
		return ui.row {
			w_full = true,
			gap = "$space.2",
			items = "end",
			ui.div {
				id = "panel-bot-info-name",
				grow = 1,
				min_w = 0,
				ds.TextField {
					value = typed,
					label = locale.t("panel.bot_info.field.name"),
					placeholder = locale.t("panel.bot_info.name.placeholder"),
					size = "sm",
					on_focus_change = function(on: boolean)
						focused:set(on)
					end,
					on_commit = save,
				},
			},
			ds.Button {
				id = "panel-bot-info-name-save",
				locale.t("panel.bot_info.name.save"),
				tone = "secondary",
				size = "sm",
				disabled = function(): boolean
					return trimmed() == ""
				end,
				on_click = save,
			},
		}
	end)({})
end

-- A subbot's model configuration as its picker reads it: "" when it follows
-- its parent (the row's own words say whose model that is).
local function subbot_model(s: subbots.Subbot?): string
	if s == nil or s.model.inherit or s.model.model == nil then
		return ""
	end
	local harness = s.model.harness or ""
	local model = declared_id(harness, s.model.model) or s.model.model
	return if harness == "" then model else `{harness}/{model}`
end

-- The picker's value read back as a subbot's model configuration: the agent
-- comes with the model, and an effort the picked model does not declare is let
-- go rather than refused by the engine.
local function subbot_model_of_pick(value: string, effort: string?, fallback: string?): subbots.Model
	if value == "" then
		return { inherit = true }
	end
	local m = catalog_model(value)
	local harness = (if m then m.harness else string.match(value, "^([^/]+)/")) or fallback
	local reasoning: string? = nil
	for _, level in (if m then m.efforts else nil) or {} do
		if level.value == effort then
			reasoning = effort
		end
	end
	return { inherit = false, harness = harness, model = declared_id(harness, value), reasoning = reasoning }
end

-- A bot's thread limits (issue #406, revised by #453): how many of its threads
-- may be open at once, and how many one of its tasks may hold. There is no
-- per-turn cap any more. Each stepper shows the number that will actually bite — the bot's own
-- where it sets one, this device's default otherwise — and the line under it
-- says which of the two it is. A bot that has its own value can hand it back to
-- the device's default, so the tier is never a number nobody can undo.
local ThreadLimits = ui.component(function(props: { bot: string }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	-- (This device's defaults, for the rows that follow them.)
	ui.effect(function()
		if limits.now:get().state ~= "ready" then
			pcall(limits.load)
		end
	end)
	local function own(key: string): number?
		local b = live:get()
		if b == nil then
			return nil
		end
		return (limits.of(b) :: any)[key]
	end
	local function effective(key: string): number
		local b = live:get()
		if b == nil then
			return ((limits.range :: any)[key]).default
		end
		return (limits.resolved(b) :: any)[key]
	end
	local function write(key: string, value: number?)
		local b = live:peek()
		if b == nil then
			return
		end
		local next_limits = limits.of(b)
		;(next_limits :: any)[key] = value
		limits.write(props.bot, next_limits):after(function() end, function(err: any)
			toast.show {
				title = locale.s("panel.bot_info.limits.failed"),
				body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
				tone = "danger",
			}
		end)
	end
	-- One row: its name, its stepper, and where its number comes from.
	local function row(key: string, id: string, label: string): Node
		local range = (limits.range :: any)[key]
		local value = ui.use_state(effective(key))
		-- (The row follows what the bot holds: a write lands on `WatchBots`, and
		-- the pane reads the bot rather than keeping a copy of a pick.)
		local seen = ui.use_state("")
		ui.effect(function()
			local want = `{effective(key)}/{tostring(own(key))}`
			if want == seen:peek() then
				return
			end
			seen:set(want)
			value:set(effective(key))
		end)
		local is_own = function(): boolean
			return own(key) ~= nil
		end
		return ui.column {
			w_full = true,
			gap = "$zeron.space.hair",
			py = ui.raw(6, "a field stands a little taller than the rows around it, so two lines of a value read as one row"),
			ui.text { label, w_full = true, text_size = SUB, color = "$text.tertiary" },
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.div {
					id = id,
					w = 132,
					shrink = 0,
					ds.NumberStepper {
						value = value,
						min = range.min,
						max = range.max,
						step = 1,
						size = "sm",
						name = label,
						on_change = function(n: number)
							write(key, n)
						end,
					},
				},
				ui.text {
					function(): string
						if is_own() then
							return locale.s("panel.bot_info.limits.its_own")
						end
						return locale.s("panel.bot_info.limits.from_device", { n = effective(key) })
					end,
					grow = 1,
					min_w = 0,
					wrap = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
				ui.show(is_own, ds.IconButton {
					id = `{id}-reset`,
					icon = "refresh",
					label = locale.s("panel.bot_info.limits.reset", { label = label }),
					size = "sm",
					tone = "quiet",
					on_click = function()
						write(key, nil)
					end,
				}),
			},
		}
	end
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.limits.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		row("openPerBot", "panel-bot-info-limits-open", locale.s("panel.bot_info.limits.open_per_bot")),
		row("maxPerTask", "panel-bot-info-limits-task", locale.s("panel.bot_info.limits.max_per_task")),
	}
end)

-- How a message sent while one of this bot's turns runs reaches it (issue
-- #428): the bot's own choice, or this device's default where it sets none.
-- One segmented track, and the line under it says whose word it is — with a
-- reset where it is the bot's own, so a bot can be handed back to the device's
-- answer without editing anything else.
local SendMode = ui.component(function(props: { bot: string }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	-- (This device's default, for the line that follows it.)
	ui.effect(function()
		if send_mode.now:get().state ~= "ready" then
			pcall(send_mode.load)
		end
	end)
	local function word(mode: string?): string
		return if mode == "steer"
			then locale.s("panel.bot_info.send_mode.steer")
			else locale.s("panel.bot_info.send_mode.queue")
	end
	local function own(): string?
		local b = live:get()
		return if b == nil then nil else send_mode.of(b)
	end
	local function effective(): string
		local b = live:get()
		return if b == nil then send_mode.DEFAULT else send_mode.resolved(b)
	end
	local function write(mode: string?)
		local b = live:peek()
		if b == nil then
			return
		end
		send_mode.write(props.bot, mode):after(function() end, function(err: any)
			toast.show {
				title = locale.s("panel.bot_info.send_mode.failed"),
				body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
				tone = "danger",
			}
		end)
	end
	local value = ui.use_state(effective())
	-- (The row follows what the bot holds: a write lands on `WatchBots`, and
	-- the pane reads the bot rather than keeping a copy of a pick. The last
	-- value the row wrote keeps a value the engine sent from turning into a
	-- second write — `Segmented` sets its value and calls nothing.)
	local seen = ui.use_state("")
	local wrote = ui.use_state(effective())
	ui.effect(function()
		local want = `{effective()}/{tostring(own())}`
		if want == seen:peek() then
			return
		end
		seen:set(want)
		wrote:set(effective())
		value:set(effective())
	end)
	ui.effect(function()
		local picked = value:get()
		if picked == wrote:peek() then
			return
		end
		wrote:set(picked)
		write(picked)
	end)
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		py = ui.raw(6, "a field stands a little taller than the rows around it, so two lines of a value read as one row"),
		ui.text {
			locale.t("panel.bot_info.send_mode.label"),
			w_full = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ui.div {
				id = "panel-bot-info-send-mode",
				shrink = 0,
				ds.Segmented {
					value = value,
					label = locale.t("panel.bot_info.send_mode.label"),
					options = {
						{ value = "queue", label = locale.t("panel.bot_info.send_mode.queue") },
						{ value = "steer", label = locale.t("panel.bot_info.send_mode.steer") },
					},
				},
			},
			ui.text {
				function(): string
					local mine = own()
					if mine ~= nil then
						return locale.s("panel.bot_info.send_mode.its_own")
					end
					return locale.s("panel.bot_info.send_mode.from_device", { mode = word(send_mode.now:get().resolved) })
				end,
				grow = 1,
				min_w = 0,
				wrap = true,
				text_size = SUB,
				color = "$text.tertiary",
			},
			ui.show(function(): boolean
				return own() ~= nil
			end, ds.IconButton {
				id = "panel-bot-info-send-mode-reset",
				icon = "refresh",
				label = locale.s("panel.bot_info.send_mode.reset", { label = locale.s("panel.bot_info.send_mode.label") }),
				size = "sm",
				tone = "quiet",
				on_click = function()
					write(nil)
				end,
			}),
		},
		ui.text {
			locale.t("panel.bot_info.send_mode.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
	}
end)

-- The dedicated model a bot's workflow judged stages decide with (ADR 0091):
-- `decisionModel`, separate from the conversation and threads models. Cleared,
-- a stage resolves exactly as before — its decision role, else the reviewer
-- role, else the bot itself with its threads model.
local DecisionModelCard = ui.component(function(props: { bot: string }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	local function binding(): sessions.BotBinding?
		local b = live:get()
		return if b ~= nil and type(b.decisionModel) == "table" then b.decisionModel else nil
	end
	local function failed(err: any)
		toast.show {
			title = locale.s("panel.bot_info.decision_model.failed"),
			body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
			tone = "danger",
		}
	end
	-- A pick writes the binding through `SetBotDecisionModel`; a clear puts the
	-- stage back on its reviewer-role resolution. `revert` restores the picker
	-- to what is stored when the engine refuses the write.
	local function write(value: string, reasoning: string?, revert: (() -> ())?)
		if value == "" then
			sessions.set_bot_decision_model({ bot = props.bot, clear = true }):after(function() end, function(err: any)
				failed(err)
				if revert then
					revert()
				end
			end)
			return
		end
		local now = binding()
		local harness = if now and type(now.harness) == "string" then now.harness else ""
		local m = catalog_model(value)
		if m then
			harness = m.harness or harness
		else
			harness = string.match(value, "^([^/]+)/") or harness
		end
		local kept: string? = nil
		for _, level in (if m then m.efforts else nil) or {} do
			if level.value == reasoning then
				kept = reasoning
			end
		end
		sessions.set_bot_decision_model({
			bot = props.bot,
			harness = harness,
			model = declared_id(harness, value),
			reasoning = kept,
		}):after(function() end, function(err: any)
			failed(err)
			if revert then
				revert()
			end
		end)
	end
	return ui.column {
		id = "panel-bot-info-decision-model",
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.decision_model.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.div {
			w_full = true,
			py = "$space.1",
			ds.ModelSetting {
				id = "panel-bot-info-decision-model-picker",
				model = function(): string
					return wired(binding())
				end,
				effort = function(): string?
					local level = effort_of(binding())
					return if level == "" then nil else level
				end,
				none = locale.s("panel.bot_info.decision_model.none"),
				label = locale.s("panel.bot_info.decision_model.label"),
				harnesses = function(): { ds.Harness }
					return (chat_store.catalog:get() :: any).harnesses or {}
				end,
				models = function(): { ds.Model }
					return (chat_store.catalog:get() :: any).models or {}
				end,
				loading = function(): boolean
					return chat_store.catalog:get().state ~= "ready"
				end,
				panel_width = 280,
				on_write = function(value: string, effort: string?, revert: (() -> ()))
					write(value, effort, revert)
				end,
				on_clear = function(revert: (() -> ())?)
					write("", nil, revert)
				end,
			},
		},
		ui.show(function(): boolean
			return binding() == nil
		end, ui.text {
			locale.t("panel.bot_info.decision_model.fallback"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		}),
	}
end)

-- The harness/model this bot's automatic chat titles use. Cleared, titles
-- inherit the device's Thread naming setting, then Auto (the chat's session
-- harness and selected model).
local TitleModelCard = ui.component(function(props: { bot: string }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	local function binding(): sessions.BotBinding?
		local b = live:get()
		return if b ~= nil and type(b.titleModel) == "table" then b.titleModel else nil
	end
	local function failed(err: any)
		toast.show {
			title = locale.s("panel.bot_info.title_model.failed"),
			body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
			tone = "danger",
		}
	end
	local function write(value: string, reasoning: string?, revert: (() -> ())?)
		if value == "" then
			sessions.set_bot_title_model({ bot = props.bot, clear = true }):after(function() end, function(err: any)
				failed(err)
				if revert then
					revert()
				end
			end)
			return
		end
		local now = binding()
		local harness = if now and type(now.harness) == "string" then now.harness else ""
		local m = catalog_model(value)
		if m then
			harness = m.harness or harness
		else
			harness = string.match(value, "^([^/]+)/") or harness
		end
		local kept: string? = nil
		for _, level in (if m then m.efforts else nil) or {} do
			if level.value == reasoning then
				kept = reasoning
			end
		end
		sessions.set_bot_title_model({
			bot = props.bot,
			harness = harness,
			model = declared_id(harness, value),
			reasoning = kept,
		}):after(function() end, function(err: any)
			failed(err)
			if revert then
				revert()
			end
		end)
	end
	return ui.column {
		id = "panel-bot-info-title-model",
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.title_model.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.div {
			w_full = true,
			py = "$space.1",
			ds.ModelSetting {
				id = "panel-bot-info-title-model-picker",
				model = function(): string
					return wired(binding())
				end,
				effort = function(): string?
					local level = effort_of(binding())
					return if level == "" then nil else level
				end,
				none = locale.s("panel.bot_info.title_model.none"),
				label = locale.s("panel.bot_info.title_model.label"),
				harnesses = function(): { ds.Harness }
					return (chat_store.catalog:get() :: any).harnesses or {}
				end,
				models = function(): { ds.Model }
					return (chat_store.catalog:get() :: any).models or {}
				end,
				loading = function(): boolean
					return chat_store.catalog:get().state ~= "ready"
				end,
				panel_width = 280,
				on_write = function(value: string, effort: string?, revert: (() -> ()))
					write(value, effort, revert)
				end,
				on_clear = function(revert: (() -> ())?)
					write("", nil, revert)
				end,
			},
		},
		ui.show(function(): boolean
			return binding() == nil
		end, ui.text {
			locale.t("panel.bot_info.title_model.fallback"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		}),
	}
end)

-- What **threads** run (issues #307, #316, #365, #387 and #639). This is the
-- bot's own `threads` setting — the model its threads run when they run as the
-- bot itself, and whether they are read-only — not a subbot entity. It stands
-- in the Model group beside the bot's own conversation model, and it is the
-- layer a workflow role falls back to.
--
-- Its model and read-only capability are the person's to set through
-- `SetBotThreads`. A thread either runs as the bot itself or as a named subbot,
-- so there is no worker entity to read or configure.
local WorkerCard = ui.component(function(props: { bot: string }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	-- The switch is its own until the engine's row answers (a pick on its way),
	-- as the page's controls are.
	local read_only = ui.use_state(false)
	local seen = ui.use_state("")
	ui.effect(function()
		local now = live:get()
		local want = if now == nil or now.threads == nil then "" else tostring(now.threads.readOnly == true)
		if want == seen:peek() then
			return
		end
		seen:set(want)
		read_only:set(now ~= nil and now.threads ~= nil and now.threads.readOnly == true)
	end)
	local function failed(): (any) -> ()
		return function(err: any)
			local now = live_bot(props.bot)
			read_only:set(now ~= nil and now.threads ~= nil and now.threads.readOnly == true)
			toast.show {
				title = locale.s("panel.bot_info.worker.failed"),
				body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
				tone = "danger",
			}
		end
	end
	-- A model as the threads row reads it: inherited while the bot names none.
	local function threads_model(): { inherit: boolean, harness: string?, model: string?, reasoning: string? }
		local now = live:get()
		local m = if now ~= nil and now.threads ~= nil then now.threads.model else nil
		if m == nil then
			return { inherit = true }
		end
		return { inherit = false, harness = m.harness, model = m.model, reasoning = m.reasoning }
	end
	local function threads_subbot(): subbots.Subbot?
		local now = live:get()
		if now == nil then
			return nil
		end
		return {
			id = now.id,
			name = now.name,
			description = "",
			scope = "own",
			device = now.device,
			model = threads_model(),
			memory = "inherit",
			readOnly = now.threads ~= nil and now.threads.readOnly == true,
			done = false,
			worker = false,
		} :: any
	end
	local function write(promise: any)
		promise:after(function() end, failed())
	end
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.worker.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.div {
			id = "panel-bot-info-worker-model",
			w_full = true,
			py = "$space.1",
			ds.ModelSetting {
				model = function(): string
					return subbot_model(threads_subbot())
				end,
				effort = function(): string?
					local now = live:get()
					return if now and now.threads and now.threads.model then now.threads.model.reasoning else nil
				end,
				none = locale.s("panel.bot_info.worker.inherited"),
				label = locale.s("panel.bot_info.field.model"),
				harnesses = function(): { ds.Harness }
					return (chat_store.catalog:get() :: any).harnesses or {}
				end,
				models = function(): { ds.Model }
					return (chat_store.catalog:get() :: any).models or {}
				end,
				loading = function(): boolean
					return chat_store.catalog:get().state ~= "ready"
				end,
				panel_width = 280,
				on_write = function(value: string, effort: string?, _revert: () -> ())
					local now = live:peek()
					if now == nil then
						return
					end
					local harness = if now.threads and now.threads.model and now.threads.model.harness then now.threads.model.harness else nil
					write(sessions.set_bot_threads({
						bot = now.id,
						model = subbot_model_of_pick(value, effort, harness),
					}))
				end,
				on_clear = function(_revert: (() -> ())?)
					local now = live:peek()
					if now == nil then
						return
					end
					write(sessions.set_bot_threads({ bot = now.id, model = { inherit = true } }))
				end,
			},
			ui.show(function(): boolean
				local now = live:get()
				return now ~= nil and threads_model().inherit
			end, ui.text {
				function(): string
					local s = threads_subbot()
					return if s then subbots.describe(s) else ""
				end,
				w_full = true,
				wrap = true,
				text_size = SUB,
				color = "$text.tertiary",
			}),
		},
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			py = ui.raw(6, "a field stands a little taller than the rows around it, so two lines of a value read as one row"),
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.text {
					locale.t("panel.bot_info.worker.read_only"),
					w_full = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
				ui.text {
					locale.t("panel.bot_info.worker.read_only_note"),
					w_full = true,
					wrap = true,
					text_size = SUB,
					color = "$text.secondary",
				},
			},
			ui.div {
				id = "panel-bot-info-worker-read-only",
				shrink = 0,
				ds.Switch {
					value = read_only,
					label = locale.t("panel.bot_info.worker.read_only"),
					on_change = function(value: boolean)
						local now = live:peek()
						if now == nil then
							return
						end
						write(sessions.set_bot_threads({ bot = now.id, readOnly = value }))
					end,
				},
			},
		},
		ui.text {
			locale.t("panel.bot_info.worker.summary_note"),
			w_full = true,
			wrap = true,
			py = "$space.1",
			text_size = SUB,
			color = "$text.tertiary",
		},
	}
end)

-- What a bot's workflow roles run, in the same words the account's page uses
-- (issue #387): one row per role the templates name, who fills the role for
-- this bot, and the model the role resolves to, said with the layer that
-- answered. A role is bound to a subbot here; what it runs is the subbot's own
-- model or this bot's threads model, never a per-role model picker here (issue
-- #689). Existing per-role model overrides were cleared by the engine's
-- one-shot migration; presets may still carry one through the API.
local BotRoles = ui.component(function(props: { bot: string }): Node
	local rows = ui.computed(function(): { subbots.RoleRow }
		return subbots.bot_roles(props.bot)
	end)
	local asked = ui.use_state("")
	ui.effect(function()
		local bot = props.bot
		if bot == "" or asked:peek() == bot then
			return
		end
		asked:set(bot)
		-- (The rows a role names read by their own names: the account's subbot
		-- listing, and — like the bot's own listing — the roles a run resolves.)
		if subbots.now:get().state == "looking" then
			pcall(subbots.load)
		end
		pcall(subbots.load_bot_roles, bot)
	end)
	-- The account's listings, so a role's subbot has words rather than an id.
	local function subbot_name(id: string?): string
		if id == nil or id == "" then
			return locale.s("panel.bot_info.roles.default")
		end
		local row = subbots.get(id)
		return if row then row.name else id
	end
	local function failed(title: Message): (any) -> ()
		return function(err: any)
			toast.show {
				title = title:get(),
				body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
				tone = "danger",
			}
			subbots.load_bot_roles(props.bot)
		end
	end
	local function write(role: string, write: { subbot: string?, clear_subbot: boolean? })
		write.bot = props.bot
		subbots.set_role(role, write):after(function()
			subbots.load_bot_roles(props.bot)
		end, failed(locale.t("panel.bot_info.roles.failed")))
	end
	local function layer_words(row: subbots.RoleRow): string
		if row.override_model then
			return locale.s("panel.bot_info.roles.override")
		end
		local r = row.resolved
		if r == nil then
			-- (No resolution to read — a role this device could not resolve yet.)
			return locale.s("panel.bot_info.roles.unresolved")
		end
		local words = if r.layer == "its subbot"
			then locale.s("panel.bot_info.roles.its_subbot")
			else locale.s("panel.bot_info.roles.thread_model")
		local model = subbots.resolved_model(row)
		return if model == ""
			then locale.s("panel.bot_info.roles.inherited_unset", { layer = words })
			else locale.s("panel.bot_info.roles.inherited", { layer = words, model = model })
	end
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.roles.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.each(rows, function(row: subbots.RoleRow): Node
			return ui.column {
				w_full = true,
				gap = "$zeron.space.hair",
				id = `panel-bot-info-role-{row.role}`,
				py = ui.raw(6, "a field stands a little taller than the rows around it, so two lines of a value read as one row"),
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text {
						row.role,
						grow = 1,
						min_w = 0,
						truncate = true,
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
				},
				-- Who fills the role for this bot: the overall setting's subbot
				-- (the first choice, which clears an override) or one of this
				-- profile's — the same item the account's page has.
				ui.div {
					id = `panel-bot-info-role-subbot-{row.role}`,
					w_full = true,
					ds.Select {
						value = ui.computed(function(): string
							return if row.override_subbot then row.override_subbot else ""
						end),
						name = row.role,
						w_full = true,
						options = function(): { any }
							local out: { any } = {
								{
									value = "",
									label = locale.s("panel.bot_info.roles.bot_itself"),
								},
							}
							for _, s in subbots.pickable() do
								-- What it is for first, then what it runs (issue
								-- #452): the picker chooses a specialist.
								local hint = subbots.hint(s)
								local model = subbots.describe(s)
								table.insert(out, {
									value = s.id,
									label = s.name,
									description = if hint then `{hint} · {model}` else model,
								})
							end
							return out
						end,
						on_change = function(value: string)
							if value == "" then
								write(row.role, { clear_subbot = true })
								return
							end
							write(row.role, { subbot = value })
						end,
					},
				},
				ui.text {
					function(): string
						return layer_words(row)
					end,
					w_full = true,
					wrap = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
			}
		end, {
			key = function(row: subbots.RoleRow): string
				return row.role
			end,
			w_full = true,
		}),
		ui.show(function(): boolean
			return #rows:get() == 0
		end, ui.text {
			locale.t("panel.bot_info.roles.empty"),
			w_full = true,
			wrap = true,
			py = "$space.1",
			text_size = SUB,
			color = "$text.tertiary",
		}),
	}
end)

-- The projects one bot may work in (ADR 0013, issue #305), as its row keeps
-- them: `{spaceId, role?, linkedAt}`, the app's own project by id. What a
-- project is (its name, folder, device) is the project's — `sessions.projects`,
-- the list Settings → Devices → Projects reads — so the pane copies nothing and
-- one project is one fact.
local function link_of(bot: string): { sessions.BotProject }
	local b = live_bot(bot)
	if b and type(b.projects) == "table" then
		return b.projects :: { sessions.BotProject }
	end
	return {}
end

local function project_of(space: string): sessions.Project?
	for _, p in sessions.projects:get() do
		if p.id == space then
			return p
		end
	end
	return nil
end

-- A project's name and where it is, for a row in the bot's pane. A link whose
-- project the app no longer lists still reads as itself (its id), so a stale
-- link can be let go rather than lurking unseen.
local function project_words(p: sessions.Project?, space: string): { name: string, where: string }
	if p == nil then
		return { name = locale.s("panel.bot_info.projects.gone"), where = space }
	end
	return {
		name = p.name,
		where = `{p.path} · {device_name(p.device) or p.device}`,
	}
end

-- The projects one bot may work in, from its own settings (issue #305): the
-- ones linked to it, a pick for any of the rest, and the app's new-project
-- flow opened for this bot, so a folder is added and linked in one pass — no
-- detour through Settings → Devices → Projects. The write is the bot's row
-- (`LinkBotProject`/`UnlinkBotProject`, the app's calls: a link widens where a
-- bot's threads run), and `WatchBots` brings it back.
local BotProjects = ui.component(function(props: { bot: string }): Node
	local chosen = ui.use_state("")
	-- The links the bot's row holds, followed as `WatchBots` moves it (the
	-- settings view is built once, so the list is this component's own
	-- `ui.each` — a write landing adds or drops a row without the pane being
	-- rebuilt).
	local links = ui.computed(function(): { sessions.BotProject }
		return link_of(props.bot)
	end)
	local function linked(): { [string]: boolean }
		local out: { [string]: boolean } = {}
		for _, l in links:get() do
			out[l.spaceId] = true
		end
		return out
	end
	-- The projects that can still be linked: the app's own, by name (a folder
	-- added elsewhere is linkable here the moment the sessions have it).
	local function rest(): { sessions.Project }
		local have = linked()
		local out: { sessions.Project } = {}
		for _, p in sessions.projects:get() do
			if not have[p.id] then
				table.insert(out, p)
			end
		end
		table.sort(out, function(a: sessions.Project, b: sessions.Project): boolean
			return string.lower(a.name) < string.lower(b.name)
		end)
		return out
	end
	local function failed(title: string): (any) -> ()
		return function(err: any)
			toast.show {
				title = title,
				body = if type(err) == "table" and type(err.message) == "string" then err.message else nil,
				tone = "danger",
			}
		end
	end
	local function unlink(space: string)
		sessions.unlink_bot_project(props.bot, space):after(function() end, failed(locale.s("panel.bot_info.projects.unlink_failed")))
	end
	local rows = ui.each(links, function(l: sessions.BotProject): Node
		-- The row is the link; its name and folder are the project's own, read as
		-- the app's list holds them now, so a project renamed or moved in
		-- Settings → Devices → Projects reads here as it is (a copy taken when
		-- the row was built would keep the old one).
		local function words(): { name: string, where: string }
			return project_words(project_of(l.spaceId), l.spaceId)
		end
		return ui.row {
			id = `panel-bot-info-project-{l.spaceId}`,
			w_full = true,
			items = "center",
			gap = "$space.2",
			py = ui.raw(6, "a project's two lines read as one row, as a field's do"),
			ui.column {
				w_full = true,
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.text {
					function(): string
						return words().name
					end,
					w_full = true,
					truncate = true,
					text_size = "$font.size.sm",
					color = "$text.primary",
				},
				ui.text {
					function(): string
						return words().where
					end,
					w_full = true,
					truncate = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
			IconButton {
				id = `panel-bot-info-project-unlink-{l.spaceId}`,
				icon = "close",
				label = function(): string
					return locale.s("panel.bot_info.projects.unlink", { name = words().name })
				end,
				size = "sm",
				tone = "quiet",
				on_click = function()
					unlink(l.spaceId)
				end,
			},
		}
	end, {
		key = function(l: sessions.BotProject): string
			return l.spaceId
		end,
		w_full = true,
	})
	return ui.column {
		id = "panel-bot-info-projects",
		w_full = true,
		gap = GAP,
		ui.show(function(): boolean
			return #links:get() == 0
		end, nothing("panel-bot-info-projects-empty", locale.s("panel.bot_info.projects.empty"))),
		rows,
		ui.div {
			id = "panel-bot-info-project-link",
			w_full = true,
			pt = "$space.1",
			ds.Select {
				value = chosen,
				name = locale.s("panel.bot_info.projects.link"),
				placeholder = locale.s("panel.bot_info.projects.link"),
				w_full = true,
				size = "sm",
				disabled = function(): boolean
					return #rest() == 0
				end,
				options = function(): { any }
					local out: { any } = {}
					for _, p in rest() do
						table.insert(out, {
							value = p.id,
							label = p.name,
							description = `{p.path} · {device_name(p.device) or p.device}`,
						})
					end
					return out
				end,
				on_change = function(value: string)
					-- (The picker goes back to its placeholder: the link is the
					-- picker's one act, and the list of what is left changes under it.)
					chosen:set("")
					sessions.link_bot_project(props.bot, value):after(function() end, failed(locale.s("panel.bot_info.projects.link_failed")))
				end,
			},
		},
		ds.Button {
			id = "panel-bot-info-project-new",
			locale.t("panel.bot_info.projects.new"),
			tone = "secondary",
			size = "sm",
			on_click = function()
				AddProject.open_for_bot(props.bot)
			end,
		},
		ui.text {
			locale.t("panel.bot_info.projects.new_note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
	}
end)

-- The bot's model and reasoning, in the composer's own picker (ds.ModelSetting):
-- the binding it runs, written through `SetBotBinding` — the one write the
-- composer's picker and Settings → Bots make too. The picker follows the
-- binding once `WatchBots` has it (and not while a choice is being made), and a
-- level the picked model does not declare is let go, as the engine would refuse
-- it. The pane is narrower than the composer's panel, so the picker opens at
-- the pane's own width (and zgx keeps it inside the window).
local function model_fields(id: string): Node
	local function binding(): sessions.BotBinding?
		return binding_of(id)
	end
	return ui.div {
		id = "panel-bot-info-model",
		w_full = true,
		ds.ModelSetting {
			model = function(): string
				return wired(binding())
			end,
			effort = function(): string?
				local level = effort_of(binding())
				return if level == "" then nil else level
			end,
			none = locale.s("panel.bot_info.model.none"),
			label = locale.s("panel.bot_info.field.model"),
			harnesses = function(): { ds.Harness }
				return (chat_store.catalog:get() :: any).harnesses or {}
			end,
			models = function(): { ds.Model }
				return (chat_store.catalog:get() :: any).models or {}
			end,
			loading = function(): boolean
				return chat_store.catalog:get().state ~= "ready"
			end,
			panel_width = 280,
			on_write = function(value: string, effort: string?, revert: () -> ())
				write_binding(id, value, effort, revert)
			end,
			on_clear = function(revert: (() -> ())?)
				write_binding(id, "", nil, revert)
			end,
		},
	}
end

-- The identity a thread's row names (issue #717): the subbot it runs as, or
-- its parent bot when it names no subbot (issue #639).
local function thread_identity(t: BotThreadsStore.Thread): string
	local said = sessions.chat_speaker(t.bot, t.subbot)
	return sessions.speaker_name(said, locale.s("ds.bot_row.a_bot"))
end

local function thread_row(t: BotThreadsStore.Thread, opening: (child: string, title: string) -> ()): Node
	pcall(subbots.ensure)
	return ui.button {
		id = `bot-info-thread-{t.id}`,
		class = "bot-info-thread-row",
		provide = { thread = t.chat },
		w_full = true,
		h = ROW,
		px = PAD,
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
			status.StatusIcon { kind = state_kind(t), size = 14 },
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
				-- (A collaboration is marked as one: its bots' glyph and how
				-- many there are. Issue #253.)
				ui.show(function(): boolean
					return t.kind == "collaboration"
				end, ui.row {
					gap = "$zeron.space.hair",
					items = "center",
					ui.div { color = "$text.tertiary", Icon { name = "users-group-rounded", size = 11 } },
					ui.text {
						function(): string
							return members_word(t)
						end,
						text_size = SUB,
						color = "$text.tertiary",
					},
				}),
				-- (A thread's own identity: its subbot's name, or the bot that
				-- started it when it names no subbot. Issue #717.)
				ui.show(function(): boolean
					return t.kind ~= "collaboration"
				end, ui.text {
					function(): string
						return thread_identity(t)
					end,
					shrink = 0,
					text_size = SUB,
					color = "$text.tertiary",
				}),
				ui.text { "·", text_size = SUB, color = "$text.tertiary" },
				ui.text {
					function(): string
						return when(t)
					end,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
		},
		-- (A thread a task holds has its PRs on the task row; only a loose
		-- single thread keeps its own chip as the fallback — issue #861.)
		ui.show(function(): boolean
			return not TasksStore.holds_thread(t.chat)
		end, ui.slot("zeron.thread.pr", { shrink = 0 })),
		badge.Badge {
			function(): string
				return state_word(t)
			end,
			tone = tone(t),
			size = "sm",
			shape = "pill",
		},
	}
end

-- A card's title row: what the part is, and how many it holds.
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

-- The threads doing a task's work, newest first: the store's rows for the
-- child chats the task holds (a thread the read has not brought yet is the
-- task's still, just without a row to draw).
local function threads_of(t: TasksStore.Task): { BotThreadsStore.Thread }
	local wanted: { [string]: boolean } = {}
	for _, row in t.threads do
		wanted[row.chat] = true
	end
	-- (The store keeps them creation-ascending: reversed, the thread made last
	-- leads, as the Running card's own list does — a task's rows are read the
	-- way its bot's are, not in the order they joined the task.)
	local rows = BotThreadsStore.of(t.chat)
	local out: { BotThreadsStore.Thread } = {}
	for i = #rows, 1, -1 do
		if wanted[rows[i].chat] then
			table.insert(out, rows[i])
		end
	end
	return out
end

-- Whether the run is one the person finishes (issue #341, ADR 0058): a
-- `confirm` workflow, one move from its terminal stage, and with something for
-- the person to answer — the reviewer's own word on this stage (its
-- certification of the proposal, or the question it escalated) or the person's
-- own earlier word left standing (an `escalate` asks no move, so it stays on
-- the run).
--
-- The moves it offers come from the template, not from the stage count: a
-- template that declares no `loopBack` out of this stage is not offered one.
local function awaiting_person(r: TasksStore.Run?): boolean
	if r == nil or r.mergeMode ~= "confirm" then
		return false
	end
	-- (The last move is the one the `confirm` gate holds: no `advance` into the
	-- terminal stage means there is nothing here for the person to finish.)
	if not r.decisions.advance then
		return false
	end
	return r.certification ~= nil or r.decision ~= nil
end

-- One judgment in the section's own words: its badge, when it was written,
-- and what it said. Its words are a function, so they follow the run the list
-- is read back into rather than the one it held when the row was built.
local function judgement(id: string, words: () -> string, c: TasksStore.Verdict): Node
	return ui.column {
		id = id,
		w_full = true,
		gap = "$zeron.space.hair",
		py = "$space.1",
		ui.row {
			w_full = true,
			gap = "$zeron.space.tight",
			items = "center",
			badge.Badge { words, tone = "neutral", size = "sm", shape = "pill" },
			ui.show(function(): boolean
				return at_word(c.at) ~= nil
			end, ui.text {
				function(): string
					return at_word(c.at) or ""
				end,
				shrink = 0,
				text_size = SUB,
				color = "$text.tertiary",
			}),
		},
		ui.text {
			c.reason,
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.secondary",
		},
	}
end

-- What the reviewer said about this stage, in its own words: a certification
-- of the proposal, or the question it escalated. A verdict the person wrote is
-- never drawn here — the engine's newest unspent verdict can be theirs, and it
-- is the person's own word, not the reviewer's (issue #341 review).
local function certification(c: TasksStore.Verdict): Node
	return judgement(
		"panel-bot-info-task-certified",
		function(): string
			return locale.s(if c.verdict == "escalate"
				then "panel.bot_info.task.decision.escalated"
				else "panel.bot_info.task.decision.certified")
		end,
		c
	)
end

-- The person's own word in the section's words, one per verdict the ledger
-- takes. All three come back: a `loopBack` said back as "You said it is done"
-- is the same mistake as the reviewer's word attributed to them (issue #341
-- review).
local function your_word(verdict: string): string
	if verdict == "escalate" then
		return "panel.bot_info.task.decision.you_undecided"
	elseif verdict == "loopBack" then
		return "panel.bot_info.task.decision.you_loopBack"
	end
	return "panel.bot_info.task.decision.you_advance"
end

-- The person's own word already on the run, while no move spent it: what
-- "Leave undecided" leaves behind, and the round they asked for that the engine
-- could not take, said as theirs rather than read back as the reviewer's
-- certification (issue #341 review).
local function own_decision(d: TasksStore.Verdict): Node
	return judgement(
		"panel-bot-info-task-decided",
		function(): string
			return locale.s(your_word(d.verdict))
		end,
		d
	)
end

-- A `confirm` run's merge proposal and the person's decisions (issue #341,
-- ADR 0058): the proposal itself, the reviewer's certification of it, what the
-- engine is waiting for, and one button per verdict — the same three the
-- ledger records, `advance` (the work is done), `loopBack` (another round) and
-- `escalate` (left undecided). Each records `RecordWorkflowVerdict` from the
-- app, which the engine reads as `judge: "person"`: the reviewer's verdict
-- certifies the work, and only this one finishes it.
local function decision(chat: string?, found: State<TasksStore.Task?>): Node
	-- The run as the list holds it now: a decision reads the conversation's
	-- tasks again, and everything drawn below follows that read rather than the
	-- run the section was first built from.
	local run = function(): TasksStore.Run?
		local task = found:get()
		return if task then task.run else nil
	end
	-- What the person is typing about their decision, per run: the verdict, and
	-- the words the ledger keeps with it.
	local typed = ui.use_state("")
	local busy = ui.use_state("")
	local failed = ui.use_state("")
	local function choose(verdict: string)
		if busy:peek() ~= "" then
			return
		end
		local now = run()
		if now == nil then
			return
		end
		local reason = (string.gsub(typed:peek(), "^%s*(.-)%s*$", "%1"))
		if reason == "" then
			reason = locale.s(`panel.bot_info.task.decision.reason_{verdict}`)
		end
		busy:set(verdict)
		failed:set("")
		TasksStore.decide(now.id, verdict, reason :: string, chat):after(function()
			busy:set("")
			typed:set("")
			-- (The run moved on the person's word: the list is read again rather
			-- than waiting for the conversation's own stamp, so the detail says
			-- where the task stands now.)
			TasksStore.refresh(chat)
		end, function(err: any)
			busy:set("")
			local why = if type(err) == "table" and type(err.message) == "string" then err.message else ""
			failed:set(if why == "" then locale.s("panel.bot_info.task.decision.failed") else why)
		end)
	end
	return ui.column {
		id = "panel-bot-info-task-decide",
		w_full = true,
		gap = "$zeron.space.hair",
		heading("panel-bot-info-task-decide-heading", locale.s("panel.bot_info.task.decision.title")),
		ui.column {
			w_full = true,
			gap = "$space.1",
			px = CARD_PAD,
			pb = "$space.2",
			ui.text {
				-- (The question differs: a certification asks the person to say
				-- the work is done, an escalation hands them a decision the
				-- reviewer could not take, and a run they already answered asks
				-- what they want to change about it.)
				function(): string
					local now = run()
					if now == nil then
						return ""
					end
					-- (The person's own answer comes first: once they have said
					-- something, the question is about that, whatever the
					-- reviewer's word was. Only an escalation leaves this
					-- undecided — a round they asked for, or a done they said,
					-- that the run has not moved on is a move the engine did not
					-- take, not a silence (issue #341 review).)
					if now.decision ~= nil then
						if now.decision.verdict == "escalate" then
							return locale.s("panel.bot_info.task.decision.ask_undecided")
						elseif now.decision.verdict == "loopBack" then
							return locale.s("panel.bot_info.task.decision.ask_loopBack")
						end
						return locale.s("panel.bot_info.task.decision.ask_advance")
					elseif now.certification ~= nil and now.certification.verdict == "escalate" then
						return locale.s("panel.bot_info.task.decision.ask_escalated")
					end
					return locale.s("panel.bot_info.task.decision.ask")
				end,
				id = "panel-bot-info-task-decide-ask",
				w_full = true,
				wrap = true,
				text_size = SUB,
				color = "$text.tertiary",
			},
			-- (The proposal: the pull request the run published, linked so a
			-- click opens it — the person decides on what the forge holds, not
			-- on a summary of it.)
			ui.show(function(): boolean
				local now = run()
				return now ~= nil and now.proposal ~= nil
			end, ui.row {
				id = "panel-bot-info-task-proposal",
				w_full = true,
				gap = "$zeron.space.tight",
				items = "center",
				py = "$space.1",
				cursor = "pointer",
				on_click = function()
					local now = run()
					local p = if now then now.proposal else nil
					if p then
						Links.open(p.url)
					end
				end,
				ui.text {
					locale.s("panel.bot_info.task.decision.proposal"),
					shrink = 0,
					text_size = SUB,
					color = "$text.tertiary",
				},
				ui.text {
					function(): string
						local now = run()
						local p = if now then now.proposal else nil
						return if p then (string.match(p.url, "^https?://[^/]+(/.*)$") or p.url) else ""
					end,
					grow = 1,
					min_w = 0,
					truncate = true,
					text_size = SUB,
					color = "$accent",
				},
			}),
			-- (The reviewer's word on this stage, drawn from the run each frame:
			-- a decision reads the list again, and whether there is a
			-- certification at all changes with it.)
			ui.show(function(): boolean
				local now = run()
				return now ~= nil and now.certification ~= nil
			end, function(): Node
				local now = run()
				local c = if now then now.certification else nil
				return (if c then certification(c) else nil) or ui.div {}
			end),
			-- (The person's own word already on the run, drawn from the same
			-- read: after "Leave undecided" it is theirs, never the reviewer's.)
			ui.show(function(): boolean
				local now = run()
				return now ~= nil and now.decision ~= nil
			end, function(): Node
				local now = run()
				local d = if now then now.decision else nil
				return (if d then own_decision(d) else nil) or ui.div {}
			end),
			-- (What the engine could not do, in its own words: the gate it is
			-- waiting on, so the buttons are read as the answer to it.)
			ui.show(function(): boolean
				local now = run()
				return now ~= nil and now.attention ~= nil
			end, ui.text {
				function(): string
					local now = run()
					return if now and now.attention then now.attention.reason else ""
				end,
				id = "panel-bot-info-task-decide-why",
				w_full = true,
				wrap = true,
				py = "$space.1",
				text_size = SUB,
				color = "$text.secondary",
			}),
			ui.div {
				id = "panel-bot-info-task-decide-reason",
				w_full = true,
				ds.TextField {
					value = typed,
					label = locale.t("panel.bot_info.task.decision.reason"),
					placeholder = locale.t("panel.bot_info.task.decision.reason_hint"),
					size = "sm",
				},
			},
			ui.show(function(): boolean
				return failed:get() ~= ""
			end, ui.text {
				function(): string
					return failed:get()
				end,
				id = "panel-bot-info-task-decide-failed",
				w_full = true,
				wrap = true,
				py = "$space.1",
				text_size = SUB,
				color = "$zeron.status.failed",
			}),
			-- (One button per word the template's own moves allow out of this
			-- stage: a `loopBack` a template does not declare would record a
			-- verdict the engine takes no step on.)
			ui.row {
				w_full = true,
				gap = "$space.1",
				flex_wrap = true,
				py = "$space.1",
				ui.show(function(): boolean
					local now = run()
					return now ~= nil and now.decisions.advance
				end, ds.Button {
					id = "panel-bot-info-task-decide-advance",
					locale.t("panel.bot_info.task.decision.done"),
					tone = "primary",
					size = "sm",
					busy = function(): boolean
						return busy:get() == "advance"
					end,
					on_click = function()
						choose("advance")
					end,
				}),
				ui.show(function(): boolean
					local now = run()
					return now ~= nil and now.decisions.loopBack
				end, ds.Button {
					id = "panel-bot-info-task-decide-loop",
					locale.t("panel.bot_info.task.decision.another"),
					tone = "secondary",
					size = "sm",
					busy = function(): boolean
						return busy:get() == "loopBack"
					end,
					on_click = function()
						choose("loopBack")
					end,
				}),
				ui.show(function(): boolean
					local now = run()
					return now ~= nil and now.decisions.escalate
				end, ds.Button {
					id = "panel-bot-info-task-decide-escalate",
					locale.t("panel.bot_info.task.decision.undecided"),
					tone = "ghost",
					size = "sm",
					busy = function(): boolean
						return busy:get() == "escalate"
					end,
					on_click = function()
						choose("escalate")
					end,
				}),
			},
		},
	}
end

export type Props = {
	chat: () -> string?,
	-- Whether the pane shows (a closed panel builds nothing that calls).
	showing: (() -> boolean)?,
	opening: (child: string, title: string) -> (),
	open_kind: (kind: string) -> (),
}

-- What the bot's settings groups read: its skills, called for once per bot
-- while the pane shows them (an agent's own list, as the composer's `/` reads
-- it), and the MCP servers the account has. The read needs a chat to target
-- (`chat.invocations` refuses an empty one), but the answer is the bot's and
-- its key is the bot — never the legacy `conversation` field, which a bot
-- created since issue #425's Phase 3 does not have.
local skills_of = ui.state("panel_bot_info_skills", {} :: { [string]: { string } })
local asked_skills: { [string]: boolean } = {}

-- The host call the read makes: one seam, so a fixture can drive it without
-- an engine (and record which chat was targeted).
function M.invocations(harness: string, chat: string): any
	return ui.call("chat.invocations", { harness = harness, target = { chat = chat } })
end

local function read_skills(bot: string, chat: string, harness: string?)
	if bot == "" or chat == "" or asked_skills[bot] or harness == nil or harness == "" then
		return
	end
	asked_skills[bot] = true
	local ok, promise = pcall(M.invocations, harness, chat)
	if not ok then
		asked_skills[bot] = nil
		return
	end
	promise:after(function(answer: any)
		local names: { string } = {}
		if type(answer) == "table" and type(answer.rows) == "table" then
			for _, r in answer.rows do
				if type(r) == "table" and r.kind == "skill" and type(r.name) == "string" then
					table.insert(names, r.name)
				end
			end
		end
		skills_of:set_key(bot, names)
	end, function()
		asked_skills[bot] = nil
	end)
end

-- One MCP server's attachment switch (issue #676): its state is this bot's
-- `mcpServers`, and a flip writes the whole list through `SetBotMcpServers`.
-- Ids the server list does not show (a plugin's native server, say) are
-- carried through untouched rather than dropped by a visible server's toggle.
local McpServerRow = ui.component(function(props: { bot: string, server: any }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	local on = ui.use_state(false)
	local seen = ui.use_state("")
	ui.effect(function()
		local now = live:get()
		local want = if now == nil then "" else tostring(uses_mcp_server(now, props.server.id))
		if want == seen:peek() then
			return
		end
		seen:set(want)
		on:set(uses_mcp_server(now, props.server.id))
	end)
	local name = props.server.agentName or props.server.name
	local status_word = if props.server.status == "connected"
		then locale.s("panel.bot_info.mcp.connected")
		elseif props.server.enabled then locale.s("panel.bot_info.mcp.problem")
		else locale.s("panel.bot_info.mcp.off")
	local tone = if props.server.status == "connected"
		then "$zeron.status.done"
		elseif props.server.status == "needsAuth" or props.server.status == "reauthRequired" or props.server.status == "error"
			then "$zeron.status.failed"
			else "$text.tertiary"
	local function revert()
		local now = live_bot(props.bot)
		on:set(uses_mcp_server(now, props.server.id))
	end
	return ui.row {
		id = `panel-bot-info-mcp-{props.server.id}`,
		w_full = true,
		items = "center",
		gap = "$space.2",
		py = "$space.1",
		ui.div {
			w = 6,
			h = 6,
			shrink = 0,
			rounded = "$radius.full",
			bg = tone,
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			ui.text { name, w_full = true, truncate = true, text_size = "$font.size.sm" },
			ui.text { status_word, w_full = true, truncate = true, text_size = SUB, color = "$text.tertiary" },
		},
		ds.Switch {
			value = on,
			label = locale.s("panel.bot_info.mcp.attach", { name = name }),
			on_change = function(value: boolean)
				local now = live:peek()
				if now == nil then
					on:set(false)
					return
				end
				local next_ids: { string } = {}
				local had = false
				for _, id in attached_servers(now) do
					if id == props.server.id then
						had = true
						if value then
							table.insert(next_ids, id)
						end
					else
						table.insert(next_ids, id)
					end
				end
				if value and not had then
					table.insert(next_ids, props.server.id)
				end
				sessions.set_bot_mcp_servers(now.id, next_ids):after(function() end, function(err: any)
					revert()
					toast.show {
						title = locale.s("panel.bot_info.mcp.failed"),
						body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
						tone = "danger",
					}
				end)
			end,
		},
	}
end)

local McpServersCard = ui.component(function(props: { bot: string, servers: { any } }): Node
	local rows: { Node } = {}
	for _, server in props.servers do
		table.insert(rows, McpServerRow { bot = props.bot, server = server })
	end
	return ui.column { w_full = true, table.unpack(rows) }
end)

-- One optional zeron tool category's switch (issue #676). The Settings bot's
-- profile is kept full by the engine, so its rows stay on and read-only.
local ToolCategoryRow = ui.component(function(props: { bot: string, category: string, forced: boolean }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	local function shown(now: sessions.Bot?): boolean
		return props.forced or tool_enabled(now, props.category)
	end
	local on = ui.use_state(props.forced)
	local seen = ui.use_state("")
	ui.effect(function()
		local now = live:get()
		local want = if now == nil then "" else tostring(shown(now))
		if want == seen:peek() then
			return
		end
		seen:set(want)
		on:set(shown(now))
	end)
	local label = locale.s(`panel.bot_info.tools.category.{props.category}`)
	local description = locale.s(`panel.bot_info.tools.description.{props.category}`)
	local function write(value: boolean)
		local now = live:peek()
		if now == nil then
			on:set(false)
			return
		end
		local next_categories: { string } = {}
		for _, category in TOOL_CATEGORIES do
			local enabled = if category == props.category then value else tool_enabled(now, category)
			if enabled then
				table.insert(next_categories, category)
			end
		end
		local promise
		if #next_categories == #TOOL_CATEGORIES then
			promise = sessions.set_bot_tool_profile({ bot = now.id, profile = "full" })
		else
			promise = sessions.set_bot_tool_profile({ bot = now.id, categories = next_categories })
		end
		promise:after(function() end, function(err: any)
			local latest = live_bot(props.bot)
			on:set(shown(latest))
			toast.show {
				title = locale.s("panel.bot_info.tools.failed"),
				body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
				tone = "danger",
			}
		end)
	end
	return ui.row {
		id = `panel-bot-info-tool-{props.category}`,
		w_full = true,
		items = "center",
		gap = "$space.2",
		py = "$space.1",
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			ui.text { label, w_full = true, text_size = "$font.size.sm", color = "$text.primary" },
			ui.text { description, w_full = true, wrap = true, text_size = SUB, color = "$text.tertiary" },
		},
		ui.div {
			shrink = 0,
			opacity = if props.forced then "$zeron.disabled" else 1,
			disabled = props.forced,
			ds.Switch {
				value = on,
				label = label,
				on_change = function(value: boolean)
					if props.forced then
						on:set(true)
						return
					end
					write(value)
				end,
			},
		},
	}
end)

local ToolProfileCard = ui.component(function(props: { bot: string }): Node
	local forced = props.bot == SETTINGS_BOT_ID
	local rows: { Node } = {}
	for _, category in TOOL_CATEGORIES do
		table.insert(rows, ToolCategoryRow { bot = props.bot, category = category, forced = forced })
	end
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.tools.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		if forced
			then ui.text {
				locale.t("panel.bot_info.tools.forced_note"),
				w_full = true,
				wrap = true,
				text_size = SUB,
				color = "$text.tertiary",
			}
			else nil,
		table.unpack(rows),
	}
end)

-- Whether this bot offers the engine's `development` workflow (issue #999).
-- Turning it off hides the template from this bot's task starts and template
-- list without deleting the seeded files in its home.
local DevelopmentWorkflowCard = ui.component(function(props: { bot: string }): Node
	local live = ui.computed(function(): sessions.Bot?
		return live_bot(props.bot)
	end)
	local on = ui.use_state(true)
	local seen = ui.use_state("")
	ui.effect(function()
		local now = live:get()
		local want = if now == nil then "" else tostring(development_workflow_enabled(now))
		if want == seen:peek() then
			return
		end
		seen:set(want)
		on:set(development_workflow_enabled(now))
	end)
	local label = locale.s("panel.bot_info.workflows.development")
	local function write(value: boolean)
		local now = live:peek()
		if now == nil then
			on:set(true)
			return
		end
		sessions.set_bot_development_workflow(now.id, value):after(function() end, function(err: any)
			local latest = live_bot(props.bot)
			on:set(development_workflow_enabled(latest))
			toast.show {
				title = locale.s("panel.bot_info.workflows.failed"),
				body = if type(err) == "table" or type(err) == "userdata" then tostring(err.message or err) else tostring(err),
				tone = "danger",
			}
		end)
	end
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.workflows.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.row {
			id = "panel-bot-info-development-workflow",
			w_full = true,
			items = "center",
			gap = "$space.2",
			py = "$space.1",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.text { label, w_full = true, text_size = "$font.size.sm", color = "$text.primary" },
				ui.text {
					locale.t("panel.bot_info.workflows.development_description"),
					w_full = true,
					wrap = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
			ds.Switch {
				value = on,
				label = label,
				on_change = function(value: boolean)
					write(value)
				end,
			},
		},
	}
end)

-- The bot's settings groups (the pane's own, and the Dashboard's
-- `M.Settings`): one stack of cards, read from the bot's row, the MCP
-- servers and the skills its agent declares.
local function settings_groups(anchor: string, bot: sessions.Bot?, servers: { any }, skills: { string }, embedded: boolean?): { Node }
	local id = anchor
	local function grouped(key: string, title: string, summary: () -> string, body: () -> Node): Node
		return group(id, key, title, summary, body, embedded)
	end
	return {
		-- The dedicated decision model sits at the very top of the card, apart
		-- from the conversation and threads models below (ADR 0091): its
		-- summary says at a glance whether it is set or on the reviewer
		-- fallback, which is what opening the card answers first.
		grouped("decision-model", locale.s("panel.bot_info.group.decision_model"), function(): string
			local b = if bot ~= nil then live_bot(bot.id) else nil
			local model = if b ~= nil and type(b.decisionModel) == "table" then wired(b.decisionModel) else ""
			if model ~= "" then
				local m = catalog_model(model)
				return if m then m.label else model
			end
			return locale.s("panel.bot_info.decision_model.fallback_short")
		end, function(): Node
			if bot == nil then
				return nil
			end
			return DecisionModelCard { bot = bot.id }
		end),
		grouped("profile", locale.s("panel.bot_info.group.profile"), function(): string
				return if bot then bot.name else ""
			end, function(): Node
				return ui.column {
					w_full = true,
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						py = ui.raw(6, "the profile's face row, as a field's height"),
						ds.Avatar {
							seed = if bot then bot.id else "",
							size = 20,
							label = if bot then bot.name else "",
						},
						ui.text {
							function(): string
								return if bot then `@{bot.handle}` else ""
							end,
							grow = 1,
							min_w = 0,
							truncate = true,
							text_size = "$font.size.sm",
						},
					},
					if bot then name_field(bot.id) else nil,
					field(locale.s("panel.bot_info.field.device"), (if bot then (device_name(bot.device) or bot.device) else "")),
					field(locale.s("panel.bot_info.field.instructions"), "BOTS.md", locale.t("panel.bot_info.field.instructions_note")),
				}
			end),
			-- One Model section (issues #106, #365 and #387): the three things a
			-- person sets here — the model its own conversation runs (Conversation),
			-- the model its threads run when no role says otherwise (Threads), and
			-- what each workflow role runs **for this bot** (a bot's override of
			-- the account's answer, with the resolved value shown and only the
			-- overridden rows editable). Nothing is said about how a model is
			-- resolved beyond the one line each role row carries (issue #158: the
			-- docs' to explain). The picker names the agent itself, so there is no
			-- separate Agent/harness line to read twice.
			--
			-- The account's own answers stay in Settings → Bots: a role is the same
			-- job whichever bot's workflow runs it, and this card is only what this
			-- bot says differently.
			grouped("model", locale.s("panel.bot_info.group.model"), function(): string
				local model = if bot and bot.backend then bot.backend.model else nil
				return model or locale.s("panel.bot_info.model.none")
			end, function(): Node
				if bot == nil then
					return nil
				end
				return ui.column {
					w_full = true,
					gap = "$zeron.space.hair",
					part("panel-bot-info-model-part-bot", locale.s("panel.bot_info.model_part.bot")),
					ui.column {
						w_full = true,
						gap = "$zeron.space.hair",
						ui.text {
							locale.t("panel.bot_info.model.bot_row"),
							w_full = true,
							text_size = SUB,
							weight = "$font.weight.medium",
							color = "$text.secondary",
						},
						model_fields(bot.id),
					},
					rule(),
					part("panel-bot-info-model-part-worker", locale.s("panel.bot_info.model_part.worker")),
					WorkerCard { bot = bot.id },
					rule(),
					part("panel-bot-info-model-part-roles", locale.s("panel.bot_info.model_part.roles")),
					BotRoles { bot = bot.id },
				}
			end),
			-- Whether this bot offers the engine's `development` workflow (issue
			-- #999): its own setting, on the bot row, so a disabled bot's task
			-- starts and template list never offer `development`.
			grouped("workflows", locale.s("panel.bot_info.group.workflows"), function(): string
				local b = if bot ~= nil then live_bot(bot.id) else nil
				return if development_workflow_enabled(b)
					then locale.s("panel.bot_info.workflows.summary_on")
					else locale.s("panel.bot_info.workflows.summary_off")
			end, function(): Node
				if bot == nil then
					return nil
				end
				return DevelopmentWorkflowCard { bot = bot.id }
			end),
			-- This bot's own automatic title harness/model override. Cleared,
			-- device title settings then Auto apply; the summary says which one
			-- is pinned so a folded group already answers where titles run.
			grouped("title-model", locale.s("panel.bot_info.group.title_model"), function(): string
				local b = if bot ~= nil then live_bot(bot.id) else nil
				local model = if b ~= nil and type(b.titleModel) == "table" then wired(b.titleModel) else ""
				if model ~= "" then
					local m = catalog_model(model)
					return if m then m.label else model
				end
				return locale.s("panel.bot_info.title_model.fallback_short")
			end, function(): Node
				if bot == nil then
					return nil
				end
				return TitleModelCard { bot = bot.id }
			end),
			-- How much it may fan out (issue #406): each cap its own value or this
			-- device's default. The summary says the three, so a folded group
			-- already answers what a thread start will be told.
			grouped("limits", locale.s("panel.bot_info.group.limits"), function(): string
				local b = live_bot(id)
				if b == nil then
					return ""
				end
				local r = limits.resolved(b)
				return locale.s("panel.bot_info.limits.summary", {
					open = r.openPerBot,
					task = r.maxPerTask,
				})
			end, function(): Node
				if bot == nil then
					return nil
				end
				return ThreadLimits { bot = bot.id }
			end),
			-- How a mid-turn message reaches it (issue #428): its own choice,
			-- or this device's default where it sets none.
			grouped("send-mode", locale.s("panel.bot_info.group.send_mode"), function(): string
				local b = live_bot(id)
				if b == nil then
					return ""
				end
				local mode = send_mode.resolved(b)
				return if mode == "steer"
					then locale.s("panel.bot_info.send_mode.steer")
					else locale.s("panel.bot_info.send_mode.queue")
			end, function(): Node
				if bot == nil then
					return nil
				end
				return SendMode { bot = bot.id }
			end),
			grouped("projects", locale.s("panel.bot_info.group.projects"), function(): string
				local n = if bot then #link_of(bot.id) else 0
				return if n == 0 then locale.s("panel.bot_info.projects.none") else locale.s("panel.bot_info.projects.summary", { n = n })
			end, function(): Node
				if bot == nil then
					return nil
				end
				return BotProjects { bot = bot.id }
			end),
			grouped("mcp", locale.s("panel.bot_info.group.mcp"), function(): string
				local current = if bot then live_bot(bot.id) else nil
				local attached = 0
				for _, server in servers do
					if uses_mcp_server(current, server.id) then
						attached += 1
					end
				end
				return locale.s("panel.bot_info.mcp.summary", { attached = attached, total = #servers })
			end, function(): Node
				if #servers == 0 then
					return nothing("panel-bot-info-mcp-empty", locale.s("panel.bot_info.mcp.empty"))
				end
				if bot == nil then
					return nil
				end
				return McpServersCard { bot = bot.id, servers = servers }
			end),
			grouped("tools", locale.s("panel.bot_info.group.tools"), function(): string
				if bot ~= nil and bot.id == SETTINGS_BOT_ID then
					return locale.s("panel.bot_info.tools.forced")
				end
				local current = if bot then live_bot(bot.id) else nil
				local n = tool_count(current)
				if n == 0 then
					return locale.s("panel.bot_info.tools.summary_none")
				end
				return locale.s("panel.bot_info.tools.summary", { n = n })
			end, function(): Node
				if bot == nil then
					return nil
				end
				return ToolProfileCard { bot = bot.id }
			end),
			grouped("skills", locale.s("panel.bot_info.group.skills"), function(): string
				return tostring(#skills)
			end, function(): Node
				if #skills == 0 then
					return nothing("panel-bot-info-skills-empty", locale.s("panel.bot_info.skills.empty"))
				end
				local chips: { Node } = {}
				for _, name in skills do
					table.insert(chips, badge.Badge { name, tone = "neutral", size = "sm" })
				end
				return ui.row { w_full = true, gap = "$space.1", flex_wrap = true, py = "$space.1", table.unpack(chips) }
			end),
			grouped("memory", locale.s("panel.bot_info.group.memory"), function(): string
				return "MEMORY.md"
			end, function(): Node
				return ui.column {
					w_full = true,
					field("MEMORY.md", "memory/"),
					ui.text {
						locale.t("panel.bot_info.memory.note"),
						w_full = true,
						wrap = true,
						py = "$space.1",
						text_size = SUB,
						color = "$text.tertiary",
					},
				}
			end),
			grouped("automations", locale.s("panel.bot_info.group.automations"), function(): string
				return "0"
			end, function(): Node
				return nothing("panel-bot-info-automations-settings", locale.s("panel.bot_info.automations_empty"))
			end),
	}
end

-- A bot's settings cards, shared by the bot pane (its gear view), the Bot
-- Dashboard and Settings → Bot's expanded row (issue #642): one component, so
-- the three surfaces cannot say different things. `bot` is the id followed as
-- `WatchBots` moves the row; `anchor` keeps each surface's open-group state
-- apart (per chat in the pane, per bot elsewhere).
M.Detail = ui.component(function(props: { bot: string, anchor: string?, embedded: boolean? }): Node
	-- This device's models, for the pickers the cards hold.
	ui.effect(function()
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	-- The MCP servers, read once while a detail is shown (the account's, as
	-- Settings → MCP lists them).
	ui.effect(function()
		local ok, promise = pcall(mcp.refresh)
		if ok and promise and promise.after then
			promise:after(function() end, function() end)
		end
	end)
	local bot = live_bot(props.bot)
	if bot == nil then
		return ui.column { w_full = true }
	end
	local anchor = props.anchor or bot.id
	local harness = if bot.backend then bot.backend.harness else nil
	read_skills(bot.id, sessions.chat_for_bot(bot.id), harness)
	local servers = mcp.now:get().servers or {}
	local skills = skills_of:get()[bot.id] or {}
	local embedded = props.embedded == true
	local groups = settings_groups(anchor, bot, servers, skills, embedded)
	if embedded then
		-- Embedded in a card that already has its own edge and rows (Settings →
		-- Bot): rules between groups, no nested cards, so the card stays one.
		local nodes: { Node } = {}
		for i, node in groups do
			if i > 1 then
				table.insert(nodes, rule())
			end
			table.insert(nodes, node)
		end
		return ui.column {
			w_full = true,
			table.unpack(nodes),
		}
	end
	return ui.column {
		w_full = true,
		gap = SECTION_GAP,
		table.unpack(groups),
	}
end)

function M.Pane(props: Props): Node
	local chat = ui.computed(function(): string?
		return props.chat()
	end)
	local ctx = ui.computed(function(): Context?
		return M.context(chat:get())
	end)
	-- Its tasks (issue #117, ADR 0022): the units of work the conversation
	-- holds, read again as its threads move (the same stamp), settled ones
	-- too — the pane's Tasks section lists the active ones and one task's
	-- detail reads any.
	local tasks = ui.computed(function(): { TasksStore.Task }
		local id = chat:get()
		if id == nil then
			return {}
		end
		TasksStore.follow(id, TasksStore.stamp(id))
		return TasksStore.of(id)
	end)
	-- The child chats a task holds: their threads are that task's, drawn under
	-- it, never as loose rows of the Running list beside it.
	local held = ui.computed(function(): { [string]: boolean }
		local out: { [string]: boolean } = {}
		for _, t in tasks:get() do
			for _, row in t.threads do
				out[row.chat] = true
			end
		end
		return out
	end)
	-- The threads read again as the conversation moves, as the archive
	-- reads them: the same stamp, so the pane and the archive ask once. A
	-- thread a task holds is not here: it stands under its task.
	local listed = ui.computed(function(): { BotThreadsStore.Thread }
		local id = chat:get()
		if id then
			BotThreadsStore.follow(id, BotThreadsStore.stamp(id))
		end
		local mine = held:get()
		local out: { BotThreadsStore.Thread } = {}
		for _, t in BotThreadsStore.open_newest_first(id) do
			if not mine[t.chat] then
				table.insert(out, t)
			end
		end
		return out
	end)
	-- One task's detail in this pane (the composer's chip and the Tasks
	-- section's rows turn it here).
	local function open_task(id: string)
		local c = chat:peek()
		if c then
			BotView.show(c, BotView.task(id))
		end
	end
	-- Its automations (issue #31, ADR 0017), read the same way: the pane is
	-- where they are, so the read is here rather than behind a tab nobody
	-- could reach.
	local automations = ui.computed(function(): { AutomationsStore.Row }
		local c = ctx:get()
		if c == nil then
			return {}
		end
		-- (Read by the bot, not by whichever chat the pane was opened from:
		-- a bot's automations are its own, and a bot may have no chat at all
		-- — issue #425's Phase 3.)
		AutomationsStore.follow(c.bot.id, AutomationsStore.stamp_bot(c.bot.id))
		return AutomationsStore.of(c.bot.id)
	end)
	local function showing(): string
		return BotView.of(chat:get())
	end
	local function set_view(v: string)
		BotView.show(chat:peek(), v)
	end
	-- A nested view's way back (issue #164): the chevron and the view's name
	-- are one control, so a click on either goes back — the back links the
	-- settings pages use (screens/settings/add_agent) at the nested rows' inset.
	-- `id` names the row (the tests', and the scene's); `icon_id` and
	-- `label_id` its two halves, so a click that lands on either still finds
	-- the row.
	local function back_row(id: string, icon_id: string, label_id: string, title: any, spoken: string, to: string): Node
		return ui.row {
			id = id,
			class = "panel-bot-info-back-row",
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
			label = function(): string
				return spoken
			end,
			on_click = function()
				set_view(to)
			end,
			on_key = function(e: any): boolean?
				if (e.key == "Enter" or e.key == " ") and not (e.cmd or e.ctrl or e.alt) then
					set_view(to)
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
	-- This device's models, for the bot's own model picker (the catalog the
	-- composer reads): read once while the pane is up, never on a timer.
	ui.effect(function()
		if props.showing and not props.showing() then
			return
		end
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	-- The MCP servers, read once while the pane is up (the account's, as
	-- Settings → MCP lists them).
	ui.effect(function()
		if props.showing and not props.showing() then
			return
		end
		-- (A host without the call — a fixture's, a test's — keeps the
		-- servers it has rather than the pane failing.)
		local ok, promise = pcall(mcp.refresh)
		if ok and promise and promise.after then
			promise:after(function() end, function() end)
		end
	end)
	local function header(): Node
		local id = chat:get() or ""
		return ui.column {
			id = "panel-bot-info-head",
			w_full = true,
			shrink = 0,
			gap = "$space.2",
			px = PAD,
			pt = "$space.2",
			pb = "$space.1",
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				-- (Its face kept while the pane stays, whoever the bot is: an
				-- avatar is made once, so a bot switched to swaps it.)
				ui.presence(function(): string
					return id
				end, function(): Node
					local c = ctx:peek()
					return ds.Avatar {
						seed = if c then c.bot.id else id,
						size = 28,
						label = if c then c.bot.name else "",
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
								return if c then c.bot.name else ""
							end,
							min_w = 0,
							truncate = true,
							text_size = "$font.size.md",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						badge.Badge { locale.t("panel.bot_info.bot"), tone = "neutral", size = "sm" },
					},
					ui.row {
						w_full = true,
						gap = "$zeron.space.tight",
						items = "center",
						ui.presence(function(): string
							local c = ctx:get()
							return if c then (bot_kind(c.chat) or "idle") else "idle"
						end, function(k: string): Node
							if k == "idle" then
								return ui.div { w = 0, h = 0 }
							end
							return status.StatusDot { kind = k :: status.Kind, size = 7 }
						end),
						ui.text {
							function(): string
								local c = ctx:get()
								if not c then
									return ""
								end
								local device = device_name(c.bot.device)
								local parts = { `@{c.bot.handle}` }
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
					gap = "$zeron.space.hair",
					items = "center",
					-- The gear: the pane's settings, and back to the bot at work.
					IconButton {
						id = "panel-bot-info-gear",
						icon = "settings",
						label = locale.s("panel.bot_info.gear"),
						size = "sm",
						tone = "quiet",
						lit = function(): boolean
							return showing() == "settings"
						end,
						on_click = function()
							set_view(if showing() == "settings" then BotView.OPS else BotView.SETTINGS)
						end,
					},
				},
			},
			-- The bot's own tools, icons alone, at the row's end (issue #84):
			-- the trailing corner is the pane's most useful, and what its turns
			-- run is the settings' Model group to say, never a label crowding
			-- that corner.
			ui.row {
				id = "panel-bot-info-actions",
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

	-- The bot at work: what its threads are doing, its automations, and the
	-- way into every thread it ever started — a card each, so no two parts of
	-- it read as one flat list (issue #84).
	local function ops(): Node
		local total = ui.computed(function(): number
			return #BotThreadsStore.all(chat:get())
		end)
		-- (The card's first row has the title's hairline over it; each one
		-- after it brings its own, so a list's rules are between its rows and
		-- never under the last.)
		local function first_thread(id: string): boolean
			local head = listed:get()[1]
			return head ~= nil and head.id == id
		end
		-- The tasks still owed (issue #117): newest first, as the store keeps
		-- them. Settled ones leave the card, their threads with them.
		local active = ui.computed(function(): { TasksStore.Task }
			local out: { TasksStore.Task } = {}
			for _, t in tasks:get() do
				if TasksStore.is_open(t) then
					table.insert(out, t)
				end
			end
			return out
		end)
		local function first_task(id: string): boolean
			local head = active:get()[1]
			return head ~= nil and head.id == id
		end
		-- One task in the card: its state, its title, where it stands and when
		-- it last moved. A click opens its detail in this pane.
		local function task_row(t: TasksStore.Task): Node
			local task_links = ui.computed(function(): any
				local current = TasksStore.get(chat:get(), t.id) or t
				return TasksStore.links(current)
			end)
			return ui.button {
				id = `bot-info-task-{t.id}`,
				class = "bot-info-task-row",
				provide = { task = task_links },
				w_full = true,
				h = ROW,
				px = PAD,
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
					open_task(t.id)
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
						w_full = true,
						gap = "$zeron.space.tight",
						items = "center",
						ui.text {
							task_where(t),
							truncate = true,
							text_size = SUB,
							color = "$text.tertiary",
						},
						ui.slot("zeron.task.links", { direction = "row", shrink = 0, items = "center", gap = "$zeron.space.hair" }),
						ui.show(function(): boolean
							return at_word(t.updated) ~= nil
						end, ui.text {
							function(): string
								return `· {at_word(t.updated) or ""}`
							end,
							shrink = 0,
							text_size = SUB,
							color = "$text.tertiary",
						}),
					},
				},
				badge.Badge { task_word(t), tone = task_tone(t), size = "sm", shape = "pill" },
			}
		end
		return ui.column {
			id = "panel-bot-info-ops",
			w_full = true,
			gap = SECTION_GAP,
			-- What the bot is achieving, before what it is doing (issue #117):
			-- its tasks, newest first, each with the threads doing it nested
			-- under it. A thread no task holds is not here — it is a row of
			-- the Running card below, where every loose thread stays visible.
			card("panel-bot-info-tasks-card", {
				heading("panel-bot-info-tasks", locale.s("panel.bot_info.tasks"), function(): string
					return tostring(#active:get())
				end),
				rule(),
				ui.show(function(): boolean
					return #active:get() == 0
				end, padded(nothing("panel-bot-info-tasks-empty", locale.s("panel.bot_info.tasks_empty")))),
				ui.each(active, function(t: TasksStore.Task): Node
					local held = ui.computed(function(): { BotThreadsStore.Thread }
						return threads_of(t)
					end)
					return ui.column {
						w_full = true,
						ui.show(function(): boolean
							return not first_task(t.id)
						end, function(): Node
							return rule()
						end),
						task_row(t),
						ui.each(held, function(r: BotThreadsStore.Thread): Node
							return ui.column {
								w_full = true,
								pl = ui.raw(14, "one step in, under its task's glyph"),
								thread_row(r, props.opening),
							}
						end, {
							key = function(r: BotThreadsStore.Thread): string
								return r.id
							end,
							w_full = true,
						}),
					}
				end, {
					key = function(t: TasksStore.Task): string
						return t.id
					end,
					w_full = true,
				}),
			}),
			card("panel-bot-info-running-card", {
				heading("panel-bot-info-running", locale.s("panel.bot_info.running"), function(): string
					return tostring(#listed:get())
				end),
				rule(),
				ui.show(function(): boolean
					return #listed:get() == 0
				end, padded(nothing("panel-bot-info-running-empty", function(): string
					-- (Its threads under a task are that task's rows above: what
					-- is missing here is a thread of its own, not work.)
					return if #active:get() > 0 then locale.s("panel.bot_info.running_no_loose") else locale.s("panel.bot_info.running_empty")
				end))),
				ui.each(listed, function(t: BotThreadsStore.Thread): Node
					return ui.column {
						w_full = true,
						ui.show(function(): boolean
							return not first_thread(t.id)
						end, function(): Node
							return rule()
						end),
						thread_row(t, props.opening),
					}
				end, {
					key = function(t: BotThreadsStore.Thread): string
						return t.id
					end,
					w_full = true,
				}),
			}),
			-- Its automations (issue #31, ADR 0017): what will wake it, when,
			-- and how each stands — the same rows the card in its conversation
			-- acts on. Each pauses, resumes and deletes from here.
			card("panel-bot-info-automations-card", {
				heading("panel-bot-info-automations", locale.s("panel.bot_info.automations"), function(): string
					return tostring(#automations:get())
				end),
				rule(),
				ui.show(function(): boolean
					return #automations:get() == 0
				end, padded(nothing("panel-bot-info-automations-empty", locale.s("panel.bot_info.automations_empty")))),
				ui.show(function(): boolean
					return #automations:get() > 0
				end, ui.column {
					w_full = true,
					AutomationsSection.Automations {
						bot = function(): string?
							local c = ctx:peek()
							return if c then c.bot.id else nil
						end,
					},
				}),
			}),
			-- Every thread it started, settled ones too: the archive, entered
			-- from this row in a card of its own (never a mode switch).
			card("panel-bot-info-archive-card", {
				PanelHome.Row {
					id = "panel-bot-info-archive",
					class = "panel-bot-info-archive",
					icon = "list",
					label = locale.t("panel.bot_info.all_threads"),
					h = ROW,
					on_click = function()
						set_view(BotView.ARCHIVE)
					end,
					trail = ui.row {
						gap = "$space.1",
						items = "center",
						ui.text {
							function(): string
								return tostring(total:get())
							end,
							text_size = SUB,
							color = "$text.tertiary",
							tabular = true,
						},
						ui.div {
							w = 12,
							items = "center",
							color = "$text.tertiary",
							Icon { name = "alt-arrow-right", size = 11 },
						},
					},
				},
			}),
		}
	end

	-- Every thread it started — settled ones too, newest first — inside the
	-- pane (issue #164): the archive the `bot_threads` tab draws, but nested
	-- as the settings and task views are, so leaving it is a back row rather
	-- than a dead end. Its rows still open the child's chat.
	local function archive(): Node
		local id = chat:peek()
		-- (Read again as the conversation moves, at the stamp the pane and the
		-- archive tab share, as the settings view reads its skills.)
		if id then
			BotThreadsStore.follow(id, BotThreadsStore.stamp(id))
		end
		return ui.column {
			id = "panel-bot-info-archive-view",
			w_full = true,
			gap = SECTION_GAP,
			back_row(
				"panel-bot-info-archive-back",
				"panel-bot-info-archive-back-icon",
				"panel-bot-info-archive-back-label",
				locale.t("panel.bot_info.all_threads"),
				locale.s("panel.bot_info.back"),
				BotView.OPS
			),
			ui.column {
				id = "panel-bot-info-archive-list",
				w_full = true,
				min_h = 0,
				ThreadsView.BotThreads {
					session = function(): string?
						return chat:get()
					end,
					opening = props.opening,
				},
			},
		}
	end


	-- The bot's settings: a vertical stack of groups, each folded to its
	-- summary (one implementation, shared with the Dashboard and Settings →
	-- Bot's expanded rows: `M.Detail`).
	local function settings(): Node
		local now = ctx:peek()
		local id = if now then now.bot.id else ""
		return ui.column {
			id = "panel-bot-info-settings",
			w_full = true,
			gap = SECTION_GAP,
			-- (Back to the bot at work, for a hand that went looking for a
			-- gear alone: the chevron and the name are one control — issue #164.)
			back_row(
				"panel-bot-info-back",
				"panel-bot-info-back-icon",
				"panel-bot-info-back-label",
				locale.t("panel.bot_info.settings"),
				locale.s("panel.bot_info.back"),
				BotView.OPS
			),
			if id ~= "" then M.Detail { bot = id, anchor = chat:peek() or id } else nil,
		}
	end

	-- One task's detail (issue #117): what it is, where it stands, what it
	-- asks for, and the threads doing it. Entered from the composer's chip or
	-- a row of the Tasks card; left by the same back arrow the settings view
	-- has, back to the bot at work — never a popup over what it came from.
	local function task_detail(task_id: string): Node
		local found = ui.computed(function(): TasksStore.Task?
			for _, t in tasks:get() do
				if t.id == task_id then
					return t
				end
			end
			return nil
		end)
		-- The card it is shown in: a task read again as it moves, or the word
		-- that it is gone (it closed while the pane showed it).
		local function card_of(): Node
			local now = found:get()
			if now == nil then
				return card("panel-bot-info-task-card", {
					padded(nothing("panel-bot-info-task-gone", locale.s("panel.bot_info.task.gone"))),
				})
			end
			local threads = ui.computed(function(): { BotThreadsStore.Thread }
				return threads_of(now)
			end)
			local criteria = now.criteria or {}
			-- (Whether the person's decision section draws: the detail's rules are
			-- laid out around it, so one rule closes the card where it does not
			-- (issue #341 review).)
			local function decisions_shown(): boolean
				local n = found:get()
				return n ~= nil and n.run ~= nil and awaiting_person(n.run)
			end
			local rows: { Node } = {}
			for i, line in criteria do
				table.insert(rows, ui.row {
					w_full = true,
					gap = "$zeron.space.tight",
					items = "start",
					py = ui.raw(2, "a line of the list, off the row's own height"),
					ui.text { `{i}.`, shrink = 0, text_size = SUB, color = "$text.tertiary", tabular = true },
					ui.text { line, grow = 1, min_w = 0, wrap = true, text_size = SUB, color = "$text.primary" },
				})
			end
			return card("panel-bot-info-task-card", {
				ui.column {
					w_full = true,
					px = CARD_PAD,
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
					ui.row {
						w_full = true,
						gap = "$zeron.space.tight",
						items = "center",
						badge.Badge {
							function(): string
								local n = found:get()
								return if n then task_word(n) else ""
							end,
							tone = task_tone(now),
							size = "sm",
							shape = "pill",
						},
						ui.show(function(): boolean
							return at_word(now.updated) ~= nil
						end, ui.text {
							function(): string
								return at_word(now.updated) or ""
							end,
							shrink = 0,
							text_size = SUB,
							color = "$text.tertiary",
						}),
					},
				},
				-- (The task's GitHub issue and its threads' aggregated pull
				-- requests, with CI state — issue #861.)
				ui.row {
					id = "panel-bot-info-task-links",
					provide = { task = ui.computed(function(): any
						local n = found:get()
						return if n then TasksStore.links(n) else nil
					end) },
					w_full = true,
					px = CARD_PAD,
					pb = "$space.2",
					gap = "$zeron.space.tight",
					wrap = true,
					items = "center",
					ui.slot("zeron.task.links", { direction = "row", wrap = true, gap = "$zeron.space.tight" }),
				},
				rule(),
				-- (Where it stands, in from the card's edge as its title and its
				-- headings are: a field's vertical padding is its own, its
				-- horizontal inset the card's.)
				ui.column {
					id = "panel-bot-info-task-meta",
					w_full = true,
					px = CARD_PAD,
					ui.show(function(): boolean
						local n = found:get()
						return n ~= nil and n.workflow ~= nil and n.workflow ~= ""
					end, field(locale.s("panel.bot_info.task.workflow"), function(): string
						local n = found:get()
						return if n and n.workflow then n.workflow else ""
					end)),
					ui.show(function(): boolean
						local n = found:get()
						return n ~= nil and n.stage ~= nil and n.stage ~= ""
					end, field(locale.s("panel.bot_info.task.stage"), function(): string
						local n = found:get()
						return if n and n.stage then n.stage else ""
					end)),
					field(locale.s("panel.bot_info.task.started"), function(): string
						local n = found:get()
						return if n then (at_word(n.created) or "") else ""
					end),
					field(locale.s("panel.bot_info.task.moved"), function(): string
						local n = found:get()
						return if n then (at_word(n.updated) or "") else ""
					end),
				},
				rule(),
				-- (Where the task stands in its workflow, as the graph of the route's
				-- stages: the current stage set apart from the ones it left and the
				-- ones ahead, with the template's transitions between them. The
				-- nodes can be dragged to read the graph a way the person prefers;
				-- positions are display-only and kept for this session.)
				ui.show(function(): boolean
					local n = found:get()
					if n == nil or n.workflow == nil or n.workflow == "" then
						return false
					end
					local stage = if n.run and n.run.stage and n.run.stage ~= "" then n.run.stage else n.stage
					return stage ~= nil and stage ~= ""
				end, ui.column {
					id = "panel-bot-info-task-graph-section",
					w_full = true,
					heading("panel-bot-info-task-graph-heading", locale.s("panel.bot_info.task.graph")),
					ui.column {
						w_full = true,
						px = CARD_PAD,
						pb = "$space.2",
						TaskGraph.Graph { task = found },
					},
					rule(),
				}),
				-- (ADR 0022: a workflowless task freezes no criteria, so with
				-- none written its section is not there at all — no heading, no
				-- "None written.", no rule around an empty part. A task walking
				-- a workflow keeps the section with its empty state: missing
				-- there is a gap the detail says out loud. Criteria a
				-- workflowless task carries anyway are still shown.)
				ui.show(function(): boolean
					local n = found:get()
					if n == nil then
						return false
					end
					return #(n.criteria or {}) > 0 or (n.workflow ~= nil and n.workflow ~= "")
				end, ui.column {
					w_full = true,
					heading("panel-bot-info-task-criteria", locale.s("panel.bot_info.task.criteria")),
					ui.show(function(): boolean
						local n = found:get()
						return n ~= nil and #(n.criteria or {}) == 0
					end, padded(nothing("panel-bot-info-task-criteria-empty", locale.s("panel.bot_info.task.criteria_none")))),
					if #criteria > 0 then ui.column { w_full = true, px = CARD_PAD, pb = "$space.2", table.unpack(rows) } else nil,
					rule(),
				}),
				ui.show(decisions_shown, ui.presence(function(): string
					-- (The run as the section last drew it: a decision reads the
					-- list again, and the section is built anew for what came
					-- back — a component mounts once, and the word it first drew
					-- would stay on screen after the click.)
					local now = found:get()
					local run = if now then now.run else nil
					if run == nil then
						return ""
					end
					local c = if run.certification then run.certification.id else ""
					local d = if run.decision then run.decision.id else ""
					return `{run.id}|{run.stage}|{c}|{d}`
				end, function(): Node
					return decision(chat:peek(), found)
				end)),
				-- (The rule that closes the decision section draws only with it: the
				-- criteria section's own rule already stands above, so a hidden
				-- section would otherwise leave two hairlines stacked where the
				-- rest of the card draws one (issue #341 review).)
				ui.show(decisions_shown, rule()),
				heading("panel-bot-info-task-threads", locale.s("panel.bot_info.task.threads"), function(): string
					return tostring(#threads:get())
				end),
				ui.show(function(): boolean
					return #threads:get() == 0
				end, padded(nothing("panel-bot-info-task-threads-empty", locale.s("panel.bot_info.task.threads_none")))),
				ui.each(threads, function(r: BotThreadsStore.Thread): Node
					return thread_row(r, props.opening)
				end, {
					key = function(r: BotThreadsStore.Thread): string
						return r.id
					end,
					w_full = true,
				}),
			})
		end
		return ui.column {
			id = "panel-bot-info-task",
			w_full = true,
			gap = SECTION_GAP,
			-- (Back to the bot at work: the same row, in the same place, as the
			-- settings view's.)
			back_row(
				"panel-bot-info-task-back",
				"panel-bot-info-task-back-icon",
				"panel-bot-info-task-back-label",
				locale.t("panel.bot_info.tasks"),
				locale.s("panel.bot_info.task.back"),
				BotView.OPS
			),
			card_of(),
		}
	end

	return ui.column {
		id = "panel-bot-info",
		w_full = true,
		h_full = true,
		min_h = 0,
		header(),
		ui.scroll {
			id = "panel-bot-info-body",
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
				ui.presence(showing, function(which: string): Node
					local task_id = BotView.task_id(which)
					if task_id then
						return task_detail(task_id)
					end
					if which == BotView.SETTINGS then
						return settings()
					end
					if which == BotView.ARCHIVE then
						return archive()
					end
					return ops()
				end, { w_full = true }),
			},
		},
	}
end

-- The bot's settings groups, for a surface of its own (the Bot Dashboard,
-- under its own back row: issue #425): the same cards the pane's gear
-- draws, read from the bot's row — one implementation, so the two can never
-- say different things.
function M.Settings(props: { bot: sessions.Bot }): Node
	return ui.column {
		id = "bot-dashboard-settings",
		w_full = true,
		-- (The groups are keyed by the bot, so a bot with no chat still has
		-- them, and the gear's page and the pane do not disagree.)
		M.Detail { bot = props.bot.id, anchor = props.bot.id },
	}
end

return M

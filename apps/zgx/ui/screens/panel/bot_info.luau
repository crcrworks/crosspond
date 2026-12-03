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
local BotView = require("@app/screens/panel/bot_view")
local ThreadsView = require("@app/screens/panel/bot_threads")
local sessions = require("@account/sessions")
local mcp = require("@account/mcp")
local BotModels = require("@account/models")
local subbots = require("@account/subbots")
local chat_store = require("@app/screens/chat/store")
local toast = require("@ds/toast")

local M = {}

local PAD = "$space.2"
local GAP = "$zeron.list.gap"
local ROW = 44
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

-- Something that pins a model — a bot's binding, or a registry entry — as
-- its picker reads it: "" where it pins none (the agent's own default is what
-- runs).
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
-- conversation), so a group left open stays open.
local function group(chat: string, key: string, title: string, summary: () -> string, body: () -> Node): Node
	local k = `{chat}/{key}`
	local function is_open(): boolean
		local kept = open_groups:get()[k]
		return kept == nil or kept
	end
	local node = card(`panel-bot-info-group-{key}-card`, {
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
	})
	return node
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

-- What a binding (or a registry entry) keeps of an effort: "" where none is
-- pinned.
local function effort_of(pinned: { reasoning: string? }?): string
	if pinned and type(pinned.reasoning) == "string" then
		return pinned.reasoning
	end
	return ""
end

-- A model as a row shows it: the picker's spelling and the effort it pins
-- (`opencode-go/deepseek-v4.1-flash · high`), or a harness with no model — a
-- real choice, the agent's own default, not a gap — as `claude-code · agent
-- default` (the words `BotModels.describe` uses). "" where nothing is pinned,
-- not even a harness. The pane says a model as this value, never as a sentence
-- about it (issue #158).
local function model_value(pinned: { harness: string?, model: string?, reasoning: string? }?): string
	local model = wired(pinned)
	local level = effort_of(pinned)
	if model ~= "" then
		return if level == "" then model else `{model} · {level}`
	end
	local harness = if pinned and type(pinned.harness) == "string" then pinned.harness else ""
	if harness ~= "" then
		return `{harness} · {locale.t("panel.bot_info.threads.preset_none")}`
	end
	return ""
end

-- What answers a thread with no purpose while this bot pins no default of its
-- own (issue #158): the shared default it inherits, or — with none anywhere —
-- the model this bot's conversation runs. "" when nothing does: the row's own
-- control then says "Not set". A long agent/model id is the row's to wrap, not
-- the chip's to cut off.
local function inherited_value(bot: string): string
	local found = BotModels.default_of(bot)
	if found then
		return if found.scope == "shared" then model_value(found.entry) else ""
	end
	local b = live_bot(bot)
	return model_value(if b then b.backend else nil)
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

-- The model registry, edited where the bot's own settings show it (issue
-- #106, ADR 0028): this bot's `default` thread model and the purpose-label
-- presets its threads may be named, each written through the registry's own
-- calls (`SetModelRegistryEntry` / `DeleteModelRegistryEntry` — the calls
-- Settings → Bots and a bot's `register_model` make too), so the pane keeps no
-- arrangement of its own and the two surfaces cannot disagree.
--
-- Two states say what stands open, by bot id: whether the add form is out
-- (`adding_preset`) and which entry's label is being renamed
-- (`renaming_preset`; "" is none).
local adding_preset = ui.state("panel_bot_info_preset_adding", {} :: { [string]: boolean })
local renaming_preset = ui.state("panel_bot_info_preset_renaming", {} :: { [string]: string })

-- The registry read again after a write: both surfaces read this one store, so
-- what one writes the other shows, and a refusal leaves no pick standing that
-- the engine did not keep.
local function read_registry()
	BotModels.load()
end

-- A refusal's words: the engine's own message (a rejection is a string, or a
-- table or userdata with the message on it).
local function failed(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring((err :: any).message or err)
	end
	return tostring(err)
end

local function trimmed(text: string): string
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

-- This device's catalog, as the shared picker reads it (`chat.catalog`, the
-- composer's own).
local function harnesses(): { ds.Harness }
	return (chat_store.catalog:get() :: any).harnesses or {}
end

local function catalog_models(): { ds.Model }
	return (chat_store.catalog:get() :: any).models or {}
end

local function catalog_loading(): boolean
	return chat_store.catalog:get().state ~= "ready"
end

-- A picker's value as the registry spells one: the catalog's agent for that
-- model (or the value's own prefix) and the model's declared id.
local function picked(value: string): { harness: string, model: string? }?
	local m = catalog_model(value)
	local harness = if m and m.harness then m.harness else string.match(value, "^([^/]+)/")
	if harness == nil then
		return nil
	end
	return { harness = harness, model = declared_id(harness, value) }
end

-- Write one registry entry (`SetModelRegistryEntry`): a purpose label, or the
-- `default` when the label is that. The engine checks the agent, model and
-- effort exactly as it checks a bot's binding, and refuses the rest by name.
-- `revert` puts a picker back on what is stored; `done` gives a form the
-- refusal's words where it stands (and says nothing aloud when it is there).
local function write_entry(
	write: { id: string?, label: string, bot: string?, harness: string, model: string?, reasoning: string? },
	title: string,
	revert: (() -> ())?,
	done: ((error: string?) -> ())?
)
	BotModels.set(write):after(function()
		read_registry()
		if done then
			done(nil)
		end
	end, function(err: any)
		read_registry()
		if revert then
			revert()
		end
		if done then
			done(failed(err))
		else
			toast.show { title = title, body = failed(err), tone = "danger" }
		end
	end)
end

-- An entry as the registry holds it now: a row follows its own entry rather
-- than the snapshot it was built from (a rename or a retune lands without the
-- pane being rebuilt).
local function entry_of(id: string): BotModels.Entry?
	for _, e in BotModels.now:get().entries do
		if e.id == id then
			return e
		end
	end
	return nil
end

-- This bot's own entry of `label`, if it has one: the one the engine resolves
-- over a shared entry of the same label.
local function own_label(bot: string, label: string): BotModels.Entry?
	local want = string.lower(trimmed(label))
	for _, e in BotModels.now:get().entries do
		if e.bot == bot and string.lower(e.label) == want then
			return e
		end
	end
	return nil
end

-- Renaming one preset: its label alone. Its model and effort are the row's
-- picker, and its scope is the registry's — an entry does not move between
-- shared and a bot's own by being rewritten — so neither is offered here.
local RenamePreset = ui.component(function(props: { entry: BotModels.Entry, on_done: () -> () }): Node
	local label = ui.use_state(props.entry.label)
	local error = ui.use_state("")
	local busy = ui.use_state(false)
	local function save()
		local words = trimmed(label:get())
		if words == "" or busy:get() then
			return
		end
		busy:set(true)
		error:set("")
		write_entry({
			id = props.entry.id,
			label = words,
			bot = props.entry.bot,
			harness = props.entry.harness,
			model = props.entry.model,
			reasoning = props.entry.reasoning,
		}, locale.s("panel.bot_info.threads.rename_failed", { label = props.entry.label }), nil, function(err: string?)
			busy:set(false)
			if err then
				error:set(err)
			else
				props.on_done()
			end
		end)
	end
	return ui.row {
		w_full = true,
		gap = "$space.1",
		items = "end",
		ui.div {
			grow = 1,
			min_w = 0,
			ds.TextField {
				value = label,
				label = locale.t("panel.bot_info.threads.label"),
				error = error,
				size = "sm",
				on_commit = save,
			},
		},
		ds.Button {
			id = `panel-bot-info-preset-rename-{props.entry.id}-save`,
			locale.t("panel.bot_info.threads.save"),
			tone = "secondary",
			size = "sm",
			disabled = function(): boolean
				return busy:get()
			end,
			on_click = save,
		},
		ds.IconButton {
			id = `panel-bot-info-preset-rename-{props.entry.id}-cancel`,
			icon = "close",
			label = locale.s("panel.bot_info.threads.cancel"),
			size = "sm",
			tone = "quiet",
			on_click = props.on_done,
		},
	}
end)

-- Adding a preset: its label, the model it means (the shared picker names the
-- agent and the effort it runs) and whose arrangement it is — this bot's own,
-- which wins over a shared entry of the same label, or every bot's. The
-- engine checks the pick, so a model this device does not offer is refused
-- there by name, never guessed here.
local AddPreset = ui.component(function(props: { bot: string, name: string, on_done: () -> () }): Node
	local label = ui.use_state("")
	local model = ui.use_state("")
	local effort = ui.use_state(nil :: string?)
	local scope = ui.use_state("")
	local error = ui.use_state("")
	local busy = ui.use_state(false)
	local function add()
		local words = trimmed(label:get())
		local value = model:get()
		if words == "" or value == "" or busy:get() then
			return
		end
		local m = picked(value)
		if m == nil then
			return
		end
		busy:set(true)
		error:set("")
		write_entry({
			label = words,
			bot = if scope:get() ~= "" then props.bot else nil,
			harness = m.harness,
			model = m.model,
			reasoning = effort:get(),
		}, locale.s("panel.bot_info.threads.add_failed"), nil, function(err: string?)
			busy:set(false)
			if err then
				error:set(err)
			else
				props.on_done()
			end
		end)
	end
	return ui.column {
		w_full = true,
		gap = "$space.1",
		ui.div {
			w_full = true,
			ds.TextField {
				value = label,
				label = locale.t("panel.bot_info.threads.label"),
				placeholder = locale.t("panel.bot_info.threads.label_placeholder"),
				error = error,
				size = "sm",
				on_commit = add,
			},
		},
		ui.div {
			w_full = true,
			ds.ModelSetting {
				id = "panel-bot-info-preset-add-model",
				model = function(): string
					return model:get()
				end,
				effort = function(): string?
					return effort:get()
				end,
				none = locale.t("panel.bot_info.threads.preset_choose"),
				label = locale.t("panel.bot_info.threads.preset_model"),
				harnesses = harnesses,
				models = catalog_models,
				loading = catalog_loading,
				panel_width = 280,
				on_write = function(value: string, level: string?, _revert: () -> ())
					model:set(value)
					effort:set(level)
				end,
			},
		},
		ui.div {
			id = "panel-bot-info-preset-add-scope",
			w_full = true,
			ds.Select {
				value = scope,
				name = locale.t("panel.bot_info.threads.scope"),
				w_full = true,
				options = function(): { any }
					return {
						{ value = props.bot, label = locale.s("panel.bot_info.threads.scope_this_bot", { name = props.name }) },
						{ value = "", label = locale.s("panel.bot_info.threads.scope_shared") },
					}
				end,
			},
		},
		ui.row {
			w_full = true,
			gap = "$space.1",
			justify = "end",
			ds.IconButton {
				id = "panel-bot-info-preset-add-cancel",
				icon = "close",
				label = locale.s("panel.bot_info.threads.cancel"),
				size = "sm",
				tone = "quiet",
				on_click = props.on_done,
			},
			ds.Button {
				id = "panel-bot-info-preset-add-save",
				locale.t("panel.bot_info.threads.add_action"),
				tone = "secondary",
				size = "sm",
				disabled = function(): boolean
					return busy:get() or trimmed(label:get()) == "" or model:get() == ""
				end,
				on_click = add,
			},
		},
	}
end)

-- This bot's own `default` entry — never the shared one, which is Settings →
-- Bots' to change and which this bot inherits. A pick writes its own entry;
-- clearing removes that entry, so the shared default (or the bot's model)
-- answers again: clearing an override never deletes the shared default.
local function default_picker(bot: string): Node
	local function own(): BotModels.Entry?
		local found = BotModels.default_of(bot)
		if found and found.scope == "bot" then
			return found.entry
		end
		return nil
	end
	local title = locale.s("panel.bot_info.threads.default_failed")
	local function write(value: string, effort: string?, revert: (() -> ())?)
		local entry = own()
		if value == "" then
			if entry then
				BotModels.remove(entry.id, entry.bot):after(read_registry, function(err: any)
					toast.show { title = title, body = failed(err), tone = "danger" }
					read_registry()
					if revert then
						revert()
					end
				end)
			end
			return
		end
		local m = picked(value)
		if m == nil then
			return
		end
		write_entry({ label = BotModels.DEFAULT, bot = bot, harness = m.harness, model = m.model, reasoning = effort }, title, revert)
	end
	return ds.ModelSetting {
		id = "panel-bot-info-thread-default",
		model = function(): string
			return wired(own())
		end,
		effort = function(): string?
			local level = effort_of(own())
			return if level == "" then nil else level
		end,
		none = locale.t("panel.bot_info.threads.default_unset"),
		-- (The one word does double duty: the chip's while nothing is pinned
		-- here, and the clear action's, `ModelSetting`'s default.)
		label = locale.t("panel.bot_info.threads.default"),
		harnesses = harnesses,
		models = catalog_models,
		loading = catalog_loading,
		panel_width = 280,
		on_write = write,
		on_clear = function(revert: (() -> ())?)
			write("", nil, revert)
		end,
	}
end

-- One preset as the pane lists it: its label, whose it is, the shared picker
-- that retunes its model and effort, and the ways to rename or delete it. A
-- shared preset that this bot's own entry of the same label answers is said to
-- be overridden — the engine resolves the bot's own first, so the row does not
-- pretend the shared one runs.
local PresetRow = ui.component(function(props: { bot: string, entry: string }): Node
	local built = entry_of(props.entry)
	if built == nil then
		-- (Gone from the store since the list was built: nothing left to say
		-- about it; the list follows on the next read.)
		return ui.column { w_full = true }
	end
	local function renaming(): boolean
		return renaming_preset:get()[props.bot] == props.entry
	end
	local title = locale.s("panel.bot_info.threads.preset_failed", { label = built.label })
	local function write(value: string, effort: string?, revert: (() -> ())?)
		local e = entry_of(props.entry)
		if e == nil then
			return
		end
		if value == "" then
			-- (No model pinned: the agent's own default is what the entry runs.)
			write_entry({ id = e.id, label = e.label, bot = e.bot, harness = e.harness, model = nil, reasoning = nil }, title, revert)
			return
		end
		local m = picked(value)
		if m == nil then
			return
		end
		write_entry({ id = e.id, label = e.label, bot = e.bot, harness = m.harness, model = m.model, reasoning = effort }, title, revert)
	end
	return ui.column {
		id = `panel-bot-info-preset-{built.id}`,
		w_full = true,
		gap = "$zeron.space.hair",
		py = ui.raw(4, "a preset's name and picker read as one row"),
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.1",
			ui.text {
				function(): string
					local e = entry_of(props.entry)
					return if e then e.label else built.label
				end,
				grow = 1,
				min_w = 0,
				truncate = true,
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
			badge.Badge {
				if built.bot then locale.s("panel.bot_info.threads.scope_bot") else locale.s("panel.bot_info.threads.scope_shared"),
				tone = if built.bot then "info" else "neutral",
				size = "sm",
			},
			IconButton {
				id = `panel-bot-info-preset-rename-{built.id}`,
				icon = "pen",
				label = locale.s("panel.bot_info.threads.rename", { label = built.label }),
				size = "sm",
				tone = "quiet",
				on_click = function()
					renaming_preset:set_key({ props.bot }, if renaming() then "" else built.id)
				end,
			},
			IconButton {
				id = `panel-bot-info-preset-delete-{built.id}`,
				icon = "trash-bin-minimalistic",
				label = locale.s("panel.bot_info.threads.remove", { label = built.label }),
				size = "sm",
				tone = "quiet",
				on_click = function()
					BotModels.remove(built.id, built.bot):after(read_registry, function(err: any)
						toast.show { title = locale.s("panel.bot_info.threads.remove_failed", { label = built.label }), body = failed(err), tone = "danger" }
						read_registry()
					end)
				end,
			},
		},
		ds.ModelSetting {
			id = `panel-bot-info-preset-model-{built.id}`,
			model = function(): string
				return wired(entry_of(props.entry))
			end,
			effort = function(): string?
				local level = effort_of(entry_of(props.entry))
				return if level == "" then nil else level
			end,
			none = locale.t("panel.bot_info.threads.preset_none"),
			label = locale.t("panel.bot_info.threads.preset_model"),
			harnesses = harnesses,
			models = catalog_models,
			loading = catalog_loading,
			panel_width = 280,
			on_write = write,
			on_clear = function(revert: (() -> ())?)
				write("", nil, revert)
			end,
		},
		ui.show(function(): boolean
			return built.bot == nil and own_label(props.bot, built.label) ~= nil
		end, function(): Node
			return ui.row {
				w_full = true,
				badge.Badge { locale.t("panel.bot_info.threads.overridden"), tone = "neutral", size = "sm" },
			}
		end),
		ui.show(renaming, function(): Node
			return RenamePreset {
				entry = entry_of(props.entry) or built,
				on_done = function()
					renaming_preset:set_key({ props.bot }, "")
				end,
			}
		end),
	}
end)

-- The thread half of the Model section: the default a spawn no purpose answers
-- falls back to, and the purpose labels a spawn may be named — read and
-- written here, from the registry as it stands (an entry set in Settings →
-- Bots, or by the bot's own `register_model`, shows without the pane being
-- rebuilt, because every row follows the store rather than the render that
-- made it).
local ThreadModels = ui.component(function(props: { bot: string }): Node
	local purposes = ui.computed(function(): { BotModels.Entry }
		return BotModels.purposes_of_bot(props.bot)
	end)
	-- What answers while this bot pins no default of its own: the shared default
	-- it inherits, or its own model when there is none anywhere (issue #158).
	-- Said as a value of its own, wrapping, so a long agent/model id reads whole
	-- (the chip cuts a long label off at the row's width).
	local answers = ui.computed(function(): string
		return inherited_value(props.bot)
	end)
	local function adding(): boolean
		return adding_preset:get()[props.bot] == true
	end
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.column {
			w_full = true,
			gap = "$zeron.space.hair",
			ui.text {
				locale.t("panel.bot_info.threads.default"),
				w_full = true,
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
			default_picker(props.bot),
			ui.show(function(): boolean
				return answers:get() ~= ""
			end, ui.text {
				function(): string
					return answers:get()
				end,
				id = "panel-bot-info-thread-default-answers",
				w_full = true,
				wrap = true,
				py = "$space.1",
				text_size = SUB,
				color = "$text.tertiary",
			}),
		},
		ui.row {
			w_full = true,
			pt = "$space.1",
			ui.text {
				locale.t("panel.bot_info.threads.presets"),
				text_size = SUB,
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
		},
		-- (A purpose label names a model for a thread you name; a role above
		-- decides which subbot acts. Said here so the two are not read as one
		-- setting with two answers, while the labels last (issue #243).)
		ui.text {
			locale.t("panel.bot_info.roles.legacy_note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.show(function(): boolean
			return #purposes:get() == 0
		end, nothing("panel-bot-info-threads-empty", locale.s("panel.bot_info.threads.empty"))),
		ui.each(purposes, function(e: BotModels.Entry): Node
			return PresetRow { bot = props.bot, entry = e.id }
		end, {
			key = function(e: BotModels.Entry): string
				return e.id
			end,
			w_full = true,
		}),
		ui.show(function(): boolean
			return not adding()
		end, ui.button {
			id = "panel-bot-info-preset-add",
			class = "panel-bot-info-add-preset",
			w_full = true,
			h = 28,
			px = "$space.1",
			gap = "$space.1",
			items = "center",
			bg = "#00000000",
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = control.ring,
			cursor = "pointer",
			label = locale.s("panel.bot_info.threads.add"),
			on_click = function()
				adding_preset:set_key({ props.bot }, true)
			end,
			ui.div {
				w = 12,
				items = "center",
				color = "$text.tertiary",
				Icon { name = "plus", size = 11 },
			},
			ui.text {
				locale.t("panel.bot_info.threads.add"),
				grow = 1,
				min_w = 0,
				truncate = true,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
		}),
		ui.show(adding, function(): Node
			local b = live_bot(props.bot)
			return AddPreset {
				bot = props.bot,
				name = if b then b.name else props.bot,
				on_done = function()
					adding_preset:set_key({ props.bot }, false)
				end,
			}
		end),
	}
end)

-- The subbot a role runs (issue #241, ADR 0046 §5): one row per role the bot's
-- workflow templates name, each a choice among the subbots this bot may run.
-- Unassigned, the role falls back to the bot's `worker` — said as a choice of
-- its own, because naming the worker and naming nothing are the same fact, and
-- one of them would otherwise read as a second, different answer.
--
-- The binding lives on the bot's row (`SetBotRole` writes it, `WatchBots` brings
-- it back), so this reads the same fact the engine runs: a task's implement
-- thread runs `implementer`'s subbot, a review runs `reviewer`'s.
local RoleRow = ui.component(function(props: { bot: string, role: string }): Node
	local function stored(): string
		return subbots.bound(props.bot, props.role) or ""
	end
	local chosen = ui.use_state(stored())
	local seen = ui.use_state(stored())
	-- Follow the row when it changes (a write landing, a binding made in
	-- Settings → Subbots), and not while a pick is on its way to it.
	ui.effect(function()
		local want = stored()
		if want == seen:peek() then
			return
		end
		seen:set(want)
		chosen:set(want)
	end)
	local function choices(): { any }
		-- The bot's own `worker`: what fills the role while nothing else does.
		local out: { any } = {
			{ value = "", label = locale.s("panel.bot_info.roles.worker") },
		}
		for _, s in subbots.of_bot(props.bot) do
			table.insert(out, {
				value = s.id,
				label = s.name,
				description = subbots.describe(s),
			})
		end
		return out
	end
	return ui.div {
		id = `panel-bot-info-role-{props.role}`,
		w_full = true,
		ds.Select {
			value = chosen,
			name = props.role,
			label = props.role,
			w_full = true,
			size = "sm",
			options = choices,
			on_change = function(value: string)
				local next = if value == "" then nil else value
				subbots.set_role(props.bot, props.role, next):after(function()
					subbots.load()
				end, function(err: any)
					chosen:set(stored())
					toast.show {
						title = locale.s("panel.bot_info.roles.failed"),
						body = if type(err) == "table" or type(err) == "userdata"
							then tostring(err.message or err)
							else tostring(err),
						tone = "danger",
					}
				end)
			end,
		},
	}
end)

-- The roles a bot's workflows name, and which subbot fills each: the roles come
-- from its templates (`bots.roles`, read once), so a role a person writes into a
-- YAML is assignable without this pane knowing its name — and a binding left over
-- from a role no template names any more stays listed, so it can be cleared.
local RoleAssignments = ui.component(function(props: { bot: string, chat: (() -> string?)? }): Node
	local asked = ui.use_state(false)
	ui.effect(function()
		if asked:peek() then
			return
		end
		asked:set(true)
		if subbots.now:peek().state ~= "ready" then
			pcall(subbots.load)
		end
		-- (The bot's conversation is where the engine reads its home from, and
		-- so the `workflows/*.yaml` its templates declare.)
		if props.chat then
			pcall(subbots.load_roles, props.bot, props.chat())
		else
			pcall(subbots.load_roles, props.bot, nil)
		end
	end)
	local roles = ui.computed(function(): { string }
		return subbots.roles(props.bot)
	end)
	return ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.text {
			locale.t("panel.bot_info.roles.title"),
			w_full = true,
			text_size = SUB,
			weight = "$font.weight.medium",
			color = "$text.secondary",
		},
		ui.text {
			locale.t("panel.bot_info.roles.note"),
			w_full = true,
			wrap = true,
			text_size = SUB,
			color = "$text.tertiary",
		},
		ui.each(roles, function(role: string): Node
			return ui.column {
				w_full = true,
				gap = "$zeron.space.hair",
				RoleRow { bot = props.bot, role = role },
			}
		end, {
			key = function(role: string): string
				return role
			end,
			w_full = true,
		}),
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

local function thread_row(t: BotThreadsStore.Thread, opening: (child: string, title: string) -> ()): Node
	return ui.button {
		id = `bot-info-thread-{t.id}`,
		class = "bot-info-thread-row",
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
					ui.text { "·", text_size = SUB, color = "$text.tertiary" },
				}),
				ui.text {
					function(): string
						return when(t)
					end,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
		},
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
	local rows = BotThreadsStore.of(t.chat)
	local out: { BotThreadsStore.Thread } = {}
	for i = #t.threads, 1, -1 do
		for _, r in rows do
			if r.chat == t.threads[i].chat then
				table.insert(out, r)
				break
			end
		end
	end
	return out
end

export type Props = {
	chat: () -> string?,
	-- Whether the pane shows (a closed panel builds nothing that calls).
	showing: (() -> boolean)?,
	opening: (child: string, title: string) -> (),
	open_kind: (kind: string) -> (),
}

-- What the bot's settings groups read: its skills, called for once per
-- conversation while the pane shows them (an agent's own list, as the
-- composer's `/` reads it), and the MCP servers the account has.
local skills_of = ui.state("panel_bot_info_skills", {} :: { [string]: { string } })
local asked_skills: { [string]: boolean } = {}

local function read_skills(chat: string, harness: string?)
	if asked_skills[chat] or harness == nil or harness == "" then
		return
	end
	asked_skills[chat] = true
	local ok, promise = pcall(ui.call, "chat.invocations", { harness = harness, target = { chat = chat } })
	if not ok then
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
		skills_of:set_key(chat, names)
	end, function()
		asked_skills[chat] = nil
	end)
end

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
		local id = chat:get()
		if c == nil then
			return {}
		end
		if id then
			AutomationsStore.follow(c.bot.id, AutomationsStore.stamp(id))
		end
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
	-- composer reads), and its thread models (the registry Settings → Bots
	-- edits): each read once while the pane is up, never on a timer.
	ui.effect(function()
		if props.showing and not props.showing() then
			return
		end
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
		if BotModels.now:get().state ~= "ready" then
			pcall(BotModels.load)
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
			return ui.button {
				id = `bot-info-task-{t.id}`,
				class = "bot-info-task-row",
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
						session = function(): string?
							return chat:peek()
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
	-- summary. Narrow first — every value wraps under its name rather than
	-- crossing the pane's edge.
	local function settings(): Node
		local id = chat:peek() or ""
		local c = ctx:peek()
		local bot = if c then c.bot else nil
		local harness = if bot and bot.backend then bot.backend.harness else nil
		if c then
			read_skills(id, harness)
		end
		local servers = mcp.now:get().servers or {}
		local connected = 0
		for _, s in servers do
			if s.enabled and s.status == "connected" then
				connected += 1
			end
		end
		local skills = skills_of:get()[id] or {}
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
			group(id, "profile", locale.s("panel.bot_info.group.profile"), function(): string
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
			-- One Model section (issue #106): the model this bot's own
			-- conversation runs, then the thread models its spawns fall back to and
			-- may be named — each row a label and its value, with nothing said
			-- about how a model is resolved (issue #158: the docs' to explain).
			-- The picker names the agent itself, so there is no separate
			-- Agent/harness line to read twice.
			group(id, "model", locale.s("panel.bot_info.group.model"), function(): string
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
					RoleAssignments { bot = bot.id, chat = props.chat },
					rule(),
					part("panel-bot-info-model-part-thread", locale.s("panel.bot_info.model_part.thread")),
					ThreadModels { bot = bot.id },
				}
			end),
			group(id, "mcp", locale.s("panel.bot_info.group.mcp"), function(): string
				return locale.s("panel.bot_info.mcp.summary", { connected = connected, total = #servers })
			end, function(): Node
				if #servers == 0 then
					return nothing("panel-bot-info-mcp-empty", locale.s("panel.bot_info.mcp.empty"))
				end
				local rows: { Node } = {}
				for _, s in servers do
					table.insert(rows, ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						py = "$space.1",
						ui.div {
							w = 6,
							h = 6,
							shrink = 0,
							rounded = "$radius.full",
							bg = if s.status == "connected"
								then "$zeron.status.done"
								elseif s.status == "needsAuth" or s.status == "reauthRequired" or s.status == "error" then "$zeron.status.failed"
								else "$text.tertiary",
						},
						ui.text { s.agentName or s.name, grow = 1, min_w = 0, truncate = true, text_size = "$font.size.sm" },
						ui.text {
							if s.status == "connected"
								then locale.s("panel.bot_info.mcp.connected")
								elseif s.enabled then locale.s("panel.bot_info.mcp.problem")
								else locale.s("panel.bot_info.mcp.off"),
							shrink = 1,
							text_size = SUB,
							color = "$text.tertiary",
						},
					})
				end
				return ui.column { w_full = true, table.unpack(rows) }
			end),
			group(id, "skills", locale.s("panel.bot_info.group.skills"), function(): string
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
			group(id, "memory", locale.s("panel.bot_info.group.memory"), function(): string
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
			group(id, "automations", locale.s("panel.bot_info.group.automations"), function(): string
				return "0"
			end, function(): Node
				return nothing("panel-bot-info-automations-settings", locale.s("panel.bot_info.automations_empty"))
			end),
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
						badge.Badge { task_word(now), tone = task_tone(now), size = "sm", shape = "pill" },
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

return M

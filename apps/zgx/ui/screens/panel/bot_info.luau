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
--   BotInfo.Pane { chat = fn, opening = fn(child, title), archive = fn,
--                  open_kind = fn(kind) }
--
-- `opening` opens a thread's child chat (a lane, as the archive's rows do);
-- `archive` shows the panel's archive of every thread; `open_kind` opens a
-- panel tab of the bot's own (its terminal, its files).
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
local AutomationsStore = require("@account/automations")
local AutomationsSection = require("@app/screens/panel/automations")
local sessions = require("@account/sessions")
local mcp = require("@account/mcp")
local BotModels = require("@account/models")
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

-- The view the pane shows: "ops" (the bot at work) or "settings". Kept
-- outside the view, so a reload, a template swapped in, or the pane built
-- again finds it where it was — per conversation, so two bots remember
-- their own.
local view = ui.state("panel_bot_info_view", {} :: { [string]: string })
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

-- A harness id as a person reads it: the ACP registry's prefix taken off,
-- its words kept as the engine spells them.
local function agent_name(harness: string?): string?
	if harness == nil or harness == "" then
		return nil
	end
	return (string.gsub(harness, "^acp%.", ""))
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

-- A binding as its picker reads it: "" where it pins no model (the agent's
-- own default is what runs).
local function wired(binding: sessions.BotBinding?): string
	if binding == nil or type(binding.model) ~= "string" or binding.model == "" then
		return ""
	end
	local harness = if type(binding.harness) == "string" then binding.harness else ""
	local model = declared_id(harness, binding.model) or binding.model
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

local function model_options(): { any }
	local out: { any } = {}
	for _, m in chat_store.catalog:get().models or {} do
		local group = m.harness
		for _, h in chat_store.catalog:get().harnesses or {} do
			if h.id == m.harness then
				group = h.label
			end
		end
		table.insert(out, { value = m.value, label = m.label, group = group })
	end
	return out
end

local function level_options(value: string): { any }
	local m = catalog_model(value)
	local out: { any } = {}
	for _, level in (if m then m.efforts else nil) or {} do
		table.insert(out, { value = level.value, label = level.label })
	end
	return out
end

-- Write the bot's binding (`SetBotBinding`, the one write the composer's
-- picker and Settings → Bots make too): a model of another agent takes that
-- agent with it, and an effort the model does not declare is let go rather
-- than refused.
local function write_binding(id: string, value: string, reasoning: string?)
	local now = binding_of(id)
	local harness = if now and type(now.harness) == "string" then now.harness else ""
	local model: string? = nil
	if value ~= "" then
		local m = catalog_model(value)
		if m then
			harness = m.harness or harness
			model = declared_id(harness, value)
		else
			harness = string.match(value, "^([^/]+)/") or harness
			model = declared_id(harness, value)
		end
	end
	sessions.set_bot_binding({ bot = id, harness = harness, model = model, reasoning = reasoning }):after(function() end, function(err: any)
		toast.show {
			title = locale.s("panel.bot_info.model.failed"),
			body = if type(err) == "table" and type(err.message) == "string" then err.message else nil,
			tone = "danger",
		}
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

-- A quiet line where a section has nothing yet: readable, a step back from
-- the rows around it (its container keeps it in from the card's edge).
local function nothing(id: string, words: string): Node
	return ui.row {
		id = id,
		w_full = true,
		py = "$space.2",
		ui.text { words, wrap = true, text_size = "$font.size.sm", color = "$text.tertiary" },
	}
end

-- What the binding keeps of an effort: "" where none is pinned.
local function effort_of(binding: sessions.BotBinding?): string
	if binding and type(binding.reasoning) == "string" then
		return binding.reasoning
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

-- The default thread model and the purpose labels a bot's threads may be
-- started on, read from the registry as it stands: an entry set in Settings →
-- Bots (or by the bot's own `register_model`) shows here without the pane
-- being rebuilt, because each line follows the registry rather than the
-- render that made it.
--
-- The default comes first and says which scope answered (issue #78): this
-- bot's own, or the shared one it inherits — and, with neither set, that its
-- threads run the bot's model. Writing either is Settings → Bots, where both
-- scopes stand side by side (ADR 0022).
local ThreadModels = ui.component(function(props: { bot: string }): Node
	local function described(): string
		local found = BotModels.default_of(props.bot)
		return if found
			then BotModels.describe(found.entry)
			else locale.s("panel.bot_info.threads.default_binding")
	end
	local function scope(): string
		local found = BotModels.default_of(props.bot)
		if found == nil then
			return locale.s("panel.bot_info.threads.default_none")
		end
		if found.scope == "bot" then
			return locale.s("panel.bot_info.threads.default_own")
		end
		return locale.s("panel.bot_info.threads.default_shared")
	end
	local purposes = ui.computed(function(): { models.Entry }
		return BotModels.purposes_of_bot(props.bot)
	end)
	return ui.column {
		w_full = true,
		field(locale.s("panel.bot_info.threads.default"), described, scope),
		ui.each(purposes, function(e: models.Entry): Node
			return field(e.label, BotModels.describe(e))
		end, {
			key = function(e: models.Entry): string
				return e.id
			end,
		}),
		ui.text {
			function(): string
				if #purposes:get() == 0 then
					return locale.s("panel.bot_info.threads.empty")
				end
				return locale.s("panel.bot_info.threads.note")
			end,
			w_full = true,
			wrap = true,
			py = "$space.1",
			text_size = SUB,
			color = "$text.tertiary",
		},
	}
end)

-- The bot's model and effort as the composer picks them for it: the binding
-- it runs, written through `SetBotBinding` — the one write the composer's
-- picker and Settings → Bots make too. The picker follows the binding once
-- `WatchBots` has it (and not while a choice is being made).
local function model_fields(id: string): Node
	return ui.component(function(): Node
		local current = ui.use_state(wired(binding_of(id)))
		local effort = ui.use_state(effort_of(binding_of(id)))
		ui.effect(function()
			local now = wired(binding_of(id))
			if now ~= current:peek() then
				current:set(now)
			end
			local level = effort_of(binding_of(id))
			if level ~= effort:peek() then
				effort:set(level)
			end
		end)
		local function levels(value: string): { any }
			return level_options(value)
		end
		local function pick(v: string)
			-- (An effort the new model does not declare is let go here, as
			-- the engine would refuse it.)
			local kept = effort:peek()
			local found = false
			for _, level in levels(v) do
				if level.value == kept then
					found = true
				end
			end
			write_binding(id, v, if found then kept else nil)
		end
		local effort_select = ui.div {
			id = "panel-bot-info-effort",
			w_full = true,
			ds.Select {
				value = effort,
				name = locale.t("panel.bot_info.field.effort"),
				size = "sm",
				w_full = true,
				placeholder = locale.t("panel.bot_info.model.none"),
				options = function(): { any }
					local out: { any } = { { value = "", label = locale.s("panel.bot_info.model.none") } }
					for _, level in levels(current:get()) do
						table.insert(out, level)
					end
					return out
				end,
				on_change = function(v: string)
					write_binding(id, current:get(), if v == "" then nil else v)
				end,
			},
		}
		return ui.column {
			w_full = true,
			gap = "$space.2",
			ui.div {
				id = "panel-bot-info-model",
				w_full = true,
				ds.Select {
					value = current,
					name = locale.t("panel.bot_info.field.model"),
					size = "sm",
					w_full = true,
					options = function(): { any }
						local out: { any } = { { value = "", label = locale.s("panel.bot_info.model.none") } }
						for _, o in model_options() do
							table.insert(out, o)
						end
						return out
					end,
					on_change = pick,
				},
			},
			ui.show(function(): boolean
				return #levels(current:get()) > 0
			end, effort_select),
		}
	end)({})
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

export type Props = {
	chat: () -> string?,
	-- Whether the pane shows (a closed panel builds nothing that calls).
	showing: (() -> boolean)?,
	opening: (child: string, title: string) -> (),
	archive: () -> (),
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
	-- The threads read again as the conversation moves, as the archive
	-- reads them: the same stamp, so the pane and the archive ask once.
	local listed = ui.computed(function(): { BotThreadsStore.Thread }
		local id = chat:get()
		if id then
			BotThreadsStore.follow(id, BotThreadsStore.stamp(id))
		end
		return BotThreadsStore.open_newest_first(id)
	end)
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
		local id = chat:get() or ""
		return view:get()[id] or "ops"
	end
	local function set_view(v: string)
		local id = chat:peek()
		if not id then
			return
		end
		view:set_key({ id }, v)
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
							set_view(if showing() == "settings" then "ops" else "settings")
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
		return ui.column {
			id = "panel-bot-info-ops",
			w_full = true,
			gap = SECTION_GAP,
			card("panel-bot-info-running-card", {
				heading("panel-bot-info-running", locale.s("panel.bot_info.running"), function(): string
					return tostring(#listed:get())
				end),
				rule(),
				ui.show(function(): boolean
					return #listed:get() == 0
				end, padded(nothing("panel-bot-info-running-empty", locale.s("panel.bot_info.running_empty")))),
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
					on_click = props.archive,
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
			-- gear alone.)
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.1",
				px = PAD,
				py = "$space.1",
				IconButton {
					id = "panel-bot-info-back",
					icon = "alt-arrow-left",
					label = locale.s("panel.bot_info.back"),
					size = "sm",
					tone = "quiet",
					on_click = function()
						set_view("ops")
					end,
				},
				ui.text { locale.t("panel.bot_info.settings"), text_size = SUB, weight = "$font.weight.medium", color = "$text.tertiary" },
			},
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
			group(id, "model", locale.s("panel.bot_info.group.model"), function(): string
				local model = if bot and bot.backend then bot.backend.model else nil
				return model or locale.s("panel.bot_info.model.none")
			end, function(): Node
				return ui.column {
					w_full = true,
					field(locale.s("panel.bot_info.field.agent"), agent_name(harness) or locale.s("panel.bot_info.model.none")),
					if bot then model_fields(bot.id) else nil,
				}
			end),
			-- The purpose labels its threads may be started on (the model
			-- registry, ADR 0021): read here, edited in Settings → Bots, where
			-- they are listed across bots.
			group(id, "threads", locale.s("panel.bot_info.group.threads"), function(): string
				return tostring(if bot then #BotModels.of_bot(bot.id) else 0)
			end, function(): Node
				return if bot then ThreadModels { bot = bot.id } else nil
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

	return ui.column {
		id = "panel-bot-info",
		w_full = true,
		h_full = true,
		min_h = 0,
		header(),
		ui.scroll {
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
					if which == "settings" then
						return settings()
					end
					return ops()
				end, { w_full = true }),
			},
		},
	}
end

return M

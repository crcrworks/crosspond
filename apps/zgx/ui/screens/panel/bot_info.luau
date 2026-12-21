--!strict
-- A bot's settings cards (ADR 0016, issue #38; issue #917, Unit 9): the same
-- component serves the Bot Dashboard's settings view (M.Settings) and
-- Settings → Bot's expanded row (M.Detail). The old bot-only right panel is
-- gone: every top-level chat is a room with the room panel, and bot settings
-- live on the bot's own home or in Settings.

local ds = require("@ds")
local badge = require("@ds/badge")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local material = require("@ds/material")
local IconButton = require("@ds/icon_button").IconButton
local AddProject = require("@app/screens/shell/add_project")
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

-- The settings cards (issue #84): the settings pages' group surface — a quiet
-- fill, a hairline edge, its corner clipping what stands in it — worn at the
-- sidepane width, so each part of a bot's settings reads as one thing rather
-- than as rows on one plane.
local CARD = "$radius.lg"
-- Where a card's contents stand from its edge (its title, a quiet line): the
-- row inset the settings rows already keep.
local CARD_PAD = PAD
-- Where an open group's content stands from its edge: further in than the
-- summary row above it, so it reads as enclosed by its group rather than as
-- loose text under a heading.
local BODY_PAD = "$space.3"
-- Between a view's cards: air enough that two surfaces never run together.
local SECTION_GAP = "$space.3"

-- Which settings groups are open, by `bot/group`.
local open_groups = ui.state("panel_bot_info_groups", {} :: { [string]: boolean })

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

-- A bot's short profile description (issue #917): the line the bot directory,
-- room invitations and the bot home's About read. An empty value clears it.
local function description_field(id: string): Node
	return ui.component(function(): Node
		local b = live_bot(id)
		local current = if b and type((b :: any).description) == "string" then (b :: any).description else ""
		local typed = ui.use_state(current)
		local focused = ui.use_state(false)
		ui.effect(function()
			local now = live_bot(id)
			local description = if now and type((now :: any).description) == "string" then (now :: any).description else ""
			if not focused:peek() and description ~= typed:peek() then
				typed:set(description)
			end
		end)
		local function trimmed(): string
			return (string.gsub(typed:get(), "^%s*(.-)%s*$", "%1"))
		end
		local function save()
			sessions.set_bot_description(id, trimmed()):after(function() end, function(err: any)
				toast.show {
					title = locale.t("panel.bot_info.description.failed"),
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
				id = "panel-bot-info-description",
				grow = 1,
				min_w = 0,
				ds.TextField {
					value = typed,
					label = locale.t("panel.bot_info.field.description"),
					placeholder = locale.t("panel.bot_info.description.placeholder"),
					size = "sm",
					on_focus_change = function(on: boolean)
						focused:set(on)
					end,
					on_commit = save,
				},
			},
			ds.Button {
				id = "panel-bot-info-description-save",
				locale.t("panel.bot_info.description.save"),
				tone = "secondary",
				size = "sm",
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
					if bot then description_field(bot.id) else nil,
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

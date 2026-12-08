--!strict
-- Settings → Bots: every bot this profile knows, side by side — the model its
-- own turns run (its binding, ADR 0011/0021) — with room to retune one bot, or
-- several at once; and this device's model catalog (the model registry, ADR
-- 0021, issue #33), which a subbot's model configuration picks from (ADR 0046).
-- The catalog no longer routes a thread (issue #243): a thread runs the subbot
-- it was started as.
--
-- The pane on a bot's conversation (screens/panel/bot_info, ADR 0016) is the
-- per-bot view of the same rows; this page is the cross-bot one. Both write
-- through the same calls (`SetBotBinding`, `SetModelRegistryEntry`,
-- `DeleteModelRegistryEntry`), which are also what the settings bot uses over
-- IPC/MCP (`configure_bot_model`, `register_model`): nothing here is UI-only.
--
-- A bot's model is picked from this device's catalog (`chat.catalog`), as the
-- composer's picker is; a pick of another agent's model takes that agent with
-- it, and an effort the picked model does not declare is let go rather than
-- refused. The registry's entries are checked by the engine, not here.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local sessions = require("@account/sessions")
local models = require("@account/models")
local subbots = require("@account/subbots")
local limits = require("@account/limits")
local chat_store = require("@app/screens/chat/store")
local toast = require("@ds/toast")

-- What a refused write says on screen: the engine's own message (a rejection
-- is a string, or a table or userdata with the message on it).
local function said(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local M = {}

M.ID = "bots"
M.TITLE = "Bots"

search.index(M.ID, ui.t("settings.bots.title"), ui.t("settings.bots.terms"), {
	{ key = "defaults", title = ui.t("settings.bots.defaults.title"), terms = ui.t("settings.bots.defaults.terms") },
	{ key = "bots", title = ui.t("settings.bots.table.title"), terms = ui.t("settings.bots.table.terms") },
	{ key = "limits", title = ui.t("settings.bots.limits.title"), terms = ui.t("settings.bots.limits.terms") },
	{ key = "roles", title = ui.t("settings.bots.roles.title"), terms = ui.t("settings.bots.roles.terms") },
	{ key = "catalog", title = ui.t("settings.bots.catalog.title"), terms = ui.t("settings.bots.catalog.terms") },
})

-- Which bots are selected for a bulk change, by id (nothing: none).
local selected = ui.state("settings_bots_selected", {} :: { [string]: boolean })
-- Bumped after a bulk pick, its picker (which holds no value of its own: what
-- it applies went to the bots) goes back to saying what to do.
local bulk_at = ui.state("settings_bots_bulk", 0)
-- The add form's fields: a name, the model it means (and the reasoning it
-- names, where that model declares one), and whose it is ("" every bot's).
local new_label = ui.state("settings_bots_new_label", "")
local new_model = ui.state("settings_bots_new_model", "")
local new_effort = ui.state("settings_bots_new_effort", nil :: string?)
local new_scope = ui.state("settings_bots_new_scope", "")
local adding = ui.state("settings_bots_adding", false)
-- (An entry the engine refused, under its field.)
local add_error = ui.state("settings_bots_add_error", "")

local function agent_label(harness: string?): string
	for _, h in chat_store.catalog:get().harnesses or {} do
		if h.id == harness then
			return h.label
		end
	end
	return harness or ""
end

-- A model's value in the picker's spelling is "<agent>/<id>"; a binding keeps
-- the id its agent declares, which may hold a `/` of its own (Pi's
-- `opencode-go/deepseek-v4.1-flash`), so only the agent's own prefix comes off.
local function declared(harness: string?, value: string?): string?
	if value == nil or value == "" then
		return nil
	end
	if harness and harness ~= "" and string.sub(value, 1, #harness + 1) == harness .. "/" then
		return string.sub(value, #harness + 2)
	end
	return value
end

-- The binding as its picker reads it: nil where it pins no model (the agent's
-- own default is what runs).
local function wired(binding: any): string
	if type(binding) ~= "table" or type(binding.model) ~= "string" or binding.model == "" then
		return ""
	end
	local harness = if type(binding.harness) == "string" then binding.harness else ""
	local model = declared(harness, binding.model) or binding.model
	return if harness == "" then model else `{harness}/{model}`
end

-- The composer's picker (ds.ModelSetting, the same picker the chat composer
-- wears) reads this device's catalog: its agents and their models, followed as
-- they come and change.
local function harnesses(): { ds.Harness }
	return chat_store.catalog:get().harnesses or {}
end

local function catalog_models(): { ds.Model }
	return chat_store.catalog:get().models or {}
end

local function catalog_loading(): boolean
	return chat_store.catalog:get().state ~= "ready"
end

-- The effort a binding keeps of its model: only a level the model declares (a
-- level it has not would be refused by the engine).
local function level_of(binding: any): string?
	if type(binding) ~= "table" or type(binding.reasoning) ~= "string" then
		return nil
	end
	return binding.reasoning
end

-- What an agent's model declares, looked up by the picker's value.
local function catalog_model(value: string): any
	for _, m in chat_store.catalog:get().models or {} do
		if m.value == value then
			return m
		end
	end
	return nil
end

-- A role's stored model in the picker's spelling ("" where the role inherits
-- the bot's threads model), and that spelling read back as an engine
-- `BotBinding` — issues #387.
local function role_model_value(model: subbots.RoleModel?): string
	if model == nil or model.model == nil then
		return ""
	end
	local model_id = declared(model.harness, model.model) or model.model
	return if model.harness == "" then model_id else `{model.harness}/{model_id}`
end

local function role_model_of_pick(value: string, effort: string?, fallback: string?): subbots.RoleModel?
	if value == "" then
		return nil
	end
	local m = catalog_model(value)
	local harness = (if m then m.harness else string.match(value, "^([^/]+)/")) or fallback
	local reasoning: string? = nil
	for _, level in (if m then m.efforts else nil) or {} do
		if level.value == effort then
			reasoning = effort
		end
	end
	return { harness = harness, model = declared(harness, value), reasoning = reasoning }
end

local function bot_of(id: string): sessions.Bot?
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b
		end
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

-- Write one bot's binding: a pick of `value` ("" unpins the model: the
-- agent's own default runs) and the effort it runs. The engine checks the
-- agent, model and effort; its refusal is said, and `revert` puts the picker
-- back on the binding still in use (the row follows WatchBots).
local function pick(id: string, value: string, effort: string?, revert: (() -> ())?)
	local bot = bot_of(id)
	if bot == nil then
		return
	end
	local harness = if type(bot.backend) == "table" and type(bot.backend.harness) == "string" then bot.backend.harness else ""
	local model: string? = nil
	local reasoning: string? = nil
	if value ~= "" then
		local m = catalog_model(value)
		harness = (if m then m.harness else string.match(value, "^([^/]+)/")) or harness
		model = declared(harness, value)
		-- (The effort is kept only where the chosen model declares it: a level
		-- the new model does not offer would be refused.)
		for _, level in (if m then m.efforts else nil) or {} do
			if level.value == effort then
				reasoning = effort
			end
		end
	end
	sessions.set_bot_binding({ bot = id, harness = harness, model = model, reasoning = reasoning }):after(function() end, function(err: any)
		toast.show {
			title = ui.t("settings.bots.model.failed"):get(),
			body = said(err),
			tone = "danger",
		}
		if revert then
			revert()
		end
	end)
end

local function count_selected(): number
	local n = 0
	local picked = selected:get()
	for _, b in sessions.bots:get() do
		if picked[b.id] then
			n += 1
		end
	end
	return n
end

local function all_selected(): boolean
	local bots = sessions.bots:get()
	return #bots > 0 and count_selected() == #bots
end

local function set_all(on: boolean)
	local next: { [string]: boolean } = {}
	if on then
		for _, b in sessions.bots:get() do
			next[b.id] = true
		end
	end
	selected:set(next)
end

-- One bot's model and reasoning, in the composer's own picker (ds.ModelSetting):
-- the binding it runs, and a pick written through `SetBotBinding` (`""`: no
-- model pinned, the agent's own default runs).
local function model_picker(id: string): Node
	local function binding(): any
		local bot = bot_of(id)
		return if bot then bot.backend else nil
	end
	return ds.ModelSetting {
		id = `settings-bots-model-{id}`,
		model = function(): string
			return wired(binding())
		end,
		effort = function(): string?
			return level_of(binding())
		end,
		none = ui.t("settings.bots.model.none"),
		label = ui.t("settings.bots.model.label"),
		harnesses = harnesses,
		models = catalog_models,
		loading = catalog_loading,
		on_write = function(value: string, effort: string?, revert: () -> ())
			pick(id, value, effort, revert)
		end,
		on_clear = function(revert: (() -> ())?)
			pick(id, "", nil, revert)
		end,
	}
end

-- A bot's row: the box that selects it for a bulk change, its face, who it is,
-- and its own model. (`now` is the bot as the list holds it, so a rename or a
-- new binding shows without the page rebuilding.)
local function bot_row(bot: sessions.Bot, now: State<sessions.Bot>): Node
	return ds.Settings.Row {
		lead = ui.row {
			gap = "$space.2",
			items = "center",
			shrink = 0,
			ui.div {
				id = `settings-bots-select-{bot.id}`,
				shrink = 0,
				ds.Checkbox {
					value = function(): boolean
						return selected:get()[bot.id] == true
					end,
					on_change = function(on: boolean)
						selected:set_key({ bot.id }, if on then true else nil)
					end,
					bare = true,
					name = ui.t("settings.bots.select", { name = bot.name }),
				},
			},
			ds.Avatar { seed = bot.id, size = 28, label = bot.name },
		},
		label = function(): string
			return now:get().name
		end,
		description = function(): string
			local live = now:get()
			local device = device_name(live.device)
			local where = if device then ` · {device}` else ""
			return `@{live.handle}{where}`
		end,
		control = model_picker(bot.id),
	}
end

-- The section's own trail: every bot's box, how many are chosen, and the
-- model a choice sets on all of them at once.
local function trail(): Node
	local n = ui.computed(count_selected)
	return ui.row {
		items = "center",
		gap = "$space.2",
		shrink = 0,
		ui.div {
			id = "settings-bots-select-all",
			shrink = 0,
			ds.Checkbox {
				value = function(): boolean
					return all_selected()
				end,
				mixed = function(): boolean
					local count = count_selected()
					return count > 0 and count < #sessions.bots:get()
				end,
				on_change = function(on: boolean)
					set_all(on)
				end,
				bare = true,
				name = ui.t("settings.bots.select_all"),
			},
		},
		ui.text {
			function(): string
				local count = n:get()
				return if count == 0
					then ui.t("settings.bots.table.hint"):get()
					else ui.t("settings.bots.selected", { n = count }):get()
			end,
			shrink = 0,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
		ds.ModelSetting {
			-- (No value of its own: what a pick applies goes to the bots
			-- chosen, and the picker goes back to saying what it does.)
			id = "settings-bots-bulk",
			model = function(): string
				return ""
			end,
			none = ui.t("settings.bots.model.for_selected"),
			-- (Its clear takes the selected bots off a model: said as a
			-- row's is, not as the chip says what a pick does.)
			clear_label = ui.t("settings.bots.model.none"),
			label = ui.t("settings.bots.model.for_selected"),
			harnesses = harnesses,
			models = catalog_models,
			loading = catalog_loading,
			reset = bulk_at,
			on_write = function(value: string, effort: string?, revert: () -> ())
				local picked = selected:get()
				-- (Nothing selected, nothing to set: the pick is not a bot's to make.)
				if next(picked) == nil then
					revert()
					return
				end
				for _, b in sessions.bots:get() do
					if picked[b.id] then
						-- (A bot's own effort stays where the picked model
						-- declares it: the pick names no level of its own here.)
						pick(b.id, value, effort or level_of(b.backend), revert)
					end
				end
				bulk_at:set(bulk_at:peek() + 1)
			end,
			-- (The chip's clear takes the bots chosen off a model: each keeps
			-- its agent and runs that agent's own default.)
			on_clear = function(revert: (() -> ())?)
				local picked = selected:get()
				if next(picked) == nil then
					revert()
					return
				end
				for _, b in sessions.bots:get() do
					if picked[b.id] then
						pick(b.id, "", nil, revert)
					end
				end
				bulk_at:set(bulk_at:peek() + 1)
			end,
		},
	}
end

-- The device's shared **bot default** (issue #85): the binding a bot whose
-- own binding pins no model runs in its conversation — above the agent's own
-- default, under a bot's pinned model. The engine resolves it on every turn,
-- so a pick here reaches every unpinned bot from its next turn with nothing
-- written and no restart. "Agent default" clears it, and the agent's own
-- default decides again.
local function bot_default_picker(): Node
	local function binding(): models.Binding?
		return models.bot_default:get()
	end
	-- A refused pick is said out loud and the picker goes back to what is
	-- stored, so it only ever shows a default the engine kept.
	local function refused(revert: (() -> ())?)
		return function(err: any)
			toast.show {
				title = ui.t("settings.bots.defaults.bot_failed"):get(),
				body = said(err),
				tone = "danger",
			}
			if revert then
				revert()
			end
			models.load_default()
		end
	end
	local function write(value: string, effort: string?, revert: (() -> ())?)
		if value == "" then
			models.set_bot_default(nil):after(function()
				models.load_default()
			end, refused(revert))
			return
		end
		local m = catalog_model(value)
		if m == nil then
			return
		end
		models.set_bot_default({ harness = m.harness or "", model = declared(m.harness, value), reasoning = effort }):after(function()
			models.load_default()
		end, refused(revert))
	end
	return ds.ModelSetting {
		id = "settings-bots-default-bot",
		model = function(): string
			return wired(binding())
		end,
		effort = function(): string?
			return level_of(binding())
		end,
		none = ui.t("settings.bots.defaults.bot_none"),
		label = ui.t("settings.bots.defaults.bot"),
		harnesses = harnesses,
		models = catalog_models,
		loading = catalog_loading,
		on_write = write,
		on_clear = function(revert: (() -> ())?)
			write("", nil, revert)
		end,
	}
end

-- One workflow role the account's templates name: who fills it and what it runs
-- (ADR 0046 §5, issues #241, #365 and #387). The binding is the account's, so it
-- takes no bot — a role is the same job whichever bot's workflow runs it — and
-- these are the same rows a bot's pane shows, where a bot may override one. A
-- role with no subbot runs each bot's own `worker`; a role with no model runs
-- the bot's **threads** model, which the description says.
local RoleRow = ui.component(function(props: { row: subbots.RoleRow }): Node
	local function stored(): string
		return if props.row.subbot then props.row.subbot else ""
	end
	local chosen = ui.use_state(stored())
	local seen = ui.use_state(stored())
	-- Follow the listing when it changes (a write landing, a binding made
	-- elsewhere), and not while a pick is on its way to it.
	ui.effect(function()
		local want = stored()
		if want == seen:peek() then
			return
		end
		seen:set(want)
		chosen:set(want)
	end)
	local function choices(): { any }
		local out: { any } = { { value = "", label = ui.t("settings.bots.roles.unbound") } }
		for _, s in subbots.pickable() do
			-- What it is for comes first (issue #452): a role picker's job is to
			-- choose the specialist, and the model it runs is a detail.
			local hint = subbots.hint(s)
			local model = subbots.describe(s)
			table.insert(out, {
				value = s.id,
				label = s.name,
				description = if hint then `{hint} · {model}` else model,
			})
		end
		return out
	end
	local note = if #props.row.templates == 0
		then ui.t("settings.bots.roles.orphan")
		else ui.t("settings.bots.roles.from", { templates = table.concat(props.row.templates, ", ") })
	-- What the role runs, and where that comes from: the account's own model,
	-- or the bot's threads model when the role sets none.
	local function model_words(): string
		if props.row.model == nil then
			return ui.t("settings.bots.roles.model_threads"):get()
		end
		return ui.t("settings.bots.roles.model", { model = role_model_value(props.row.model) }):get()
	end
	local function failed(err: any)
		chosen:set(stored())
		toast.show {
			title = ui.t("settings.bots.roles.failed"):get(),
			body = said(err),
			tone = "danger",
		}
	end
	local function set_subbot(value: string)
		local next = if value == "" then nil else value
		subbots.set_role(props.row.role, { subbot = next }):after(function()
			subbots.load_roles()
		end, failed)
	end
	local function set_model(value: string, effort: string?)
		local model = role_model_of_pick(value, effort, if props.row.model then props.row.model.harness else nil)
		subbots.set_role(props.row.role, if model then { model = model } else { clear_model = true }):after(function()
			subbots.load_roles()
		end, failed)
	end
	return ds.Settings.Row {
		label = props.row.role,
		description = function(): string
			return `{note:get()} · {model_words()}`
		end,
		control = ui.column {
			w_full = true,
			gap = "$space.1",
			ui.div {
				id = `settings-bots-role-{props.row.role}`,
				w_full = true,
				ds.Select {
					value = chosen,
					name = props.row.role,
					w_full = true,
					options = choices,
					on_change = set_subbot,
				},
			},
			ui.div {
				w_full = true,
				ds.ModelSetting {
					id = `settings-bots-role-model-{props.row.role}`,
					model = function(): string
						return role_model_value(props.row.model)
					end,
					effort = function(): string?
						local m = props.row.model
						return if m then m.reasoning else nil
					end,
					none = ui.t("settings.bots.roles.model_none"),
					label = ui.t("settings.bots.roles.model_label"),
					harnesses = harnesses,
					models = catalog_models,
					loading = catalog_loading,
					on_write = function(value: string, effort: string?, _revert: () -> ())
						set_model(value, effort)
					end,
					on_clear = function(_revert: (() -> ())?)
						set_model("", nil)
					end,
				},
			},
		},
	}
end)

-- This device's thread limits for bots (issue #406): the tier under each bot's
-- own overrides. A stepper left at a range's end still writes a number — there
-- is no "unlimited", because the caps exist so a bot that delegates has a
-- bound — and each row says what a bot with no override is held to.
local LimitRows = ui.component(function(): Node
	ui.effect(function()
		if limits.now:get().state ~= "ready" then
			pcall(limits.load)
		end
	end)
	-- A row's own number: what the person chose here, or the built-in default
	-- when they chose nothing (the stepper has no empty state, and a default
	-- it cannot show is a default nobody can keep).
	local function row(key: string, id: string, label: string, description: string): Node
		local range = (limits.range :: any)[key]
		local value = ui.use_state(range.default)
		local seen = ui.use_state("")
		ui.effect(function()
			local chosen = (limits.now:get().settings :: any)[key]
			local want = tostring(if chosen == nil then "default" else chosen)
			if want == seen:peek() then
				return
			end
			seen:set(want)
			value:set(if chosen == nil then range.default else chosen)
		end)
		return ds.Settings.Row {
			label = label,
			description = description,
			control = ui.div {
				id = id,
				w = 132,
				ds.NumberStepper {
					value = value,
					min = range.min,
					max = range.max,
					step = 1,
					size = "sm",
					name = label,
					on_change = function(n: number)
						local next_limits = table.clone(limits.now:peek().settings)
						;(next_limits :: any)[key] = n
						limits.set(next_limits):after(function() end, function(err: any)
							toast.show {
								title = ui.t("settings.bots.limits.failed"):get(),
								body = said(err),
								tone = "danger",
							}
							limits.load()
						end)
					end,
				},
			},
		}
	end
	return ds.Settings.Group {
		row(
			"perTurn",
			"settings-bots-limits-per-turn",
			ui.t("settings.bots.limits.per_turn"):get(),
			ui.t("settings.bots.limits.per_turn_description"):get()
		),
		row(
			"openPerBot",
			"settings-bots-limits-open",
			ui.t("settings.bots.limits.open_per_bot"):get(),
			ui.t("settings.bots.limits.open_per_bot_description"):get()
		),
		row(
			"maxPerTask",
			"settings-bots-limits-max-task",
			ui.t("settings.bots.limits.max_per_task"):get(),
			ui.t("settings.bots.limits.max_per_task_description"):get()
		),
	}
end)

-- The role rows as the account's list has them (or the bundled ones before it
-- has been read), keyed by role so a write does not rebuild them all.
local function role_rows(): Node
	return ui.column {
		w_full = true,
		gap = "$space.2",
		ui.each(subbots.role_list, function(row: subbots.RoleRow): Node
			return RoleRow { row = row }
		end, {
			key = function(row: subbots.RoleRow): string
				return row.role
			end,
			w_full = true,
		}),
	}
end

local function remove_entry(entry: models.Entry)
	models.remove(entry.id, entry.bot):after(function()
		models.load()
	end, function(err: any)
		toast.show {
			title = ui.t("settings.bots.catalog.failed"):get(),
			body = said(err),
			tone = "danger",
		}
	end)
end

-- One catalog entry: its name, what it means and whose it is, and the way to
-- delete it.
local function entry_row(entry: models.Entry): Node
	local scope = if entry.bot then (if bot_of(entry.bot) then (bot_of(entry.bot) :: any).name else entry.bot) else ui.t("settings.bots.everyone"):get()
	local reasoning = if entry.reasoning then ` · {entry.reasoning}` else ""
	local model = entry.model or ui.t("settings.bots.model.none"):get()
	return ds.Settings.Row {
		label = entry.label,
		description = `{agent_label(entry.harness)} · {model}{reasoning}`,
		badge = ds.Badge { scope, tone = "neutral", size = "sm" },
		control = ds.IconButton {
			id = `settings-bots-remove-{entry.id}`,
			icon = "trash-bin-minimalistic",
			label = ui.t("settings.bots.catalog.remove", { label = entry.label }),
			size = "sm",
			tone = "quiet",
			on_click = function()
				remove_entry(entry)
			end,
		},
	}
end

-- Adding an entry: its name, the model it means (its agent comes with the
-- model) and whose arrangement it is. The engine checks the pick, so a model
-- this device does not offer is refused there, not guessed here.
local function add_entry()
	local label = new_label:get()
	local value = new_model:get()
	local scope = new_scope:get()
	if label == "" or value == "" or adding:get() then
		return
	end
	local m = catalog_model(value)
	if m == nil then
		return
	end
	adding:set(true)
	add_error:set("")
	models.set({
		label = label,
		bot = if scope ~= "" then scope else nil,
		harness = m.harness or "",
		model = declared(m.harness, value),
		reasoning = new_effort:get(),
	}):after(function()
		adding:set(false)
		new_label:set("")
		new_model:set("")
		new_effort:set(nil)
		models.load()
	end, function(err: any)
		adding:set(false)
		add_error:set(if type(err) == "table" and type(err.message) == "string" then err.message else ui.t("settings.bots.add.failed"):get())
	end)
end

local function add_row(): Node
	return ds.Settings.Row {
		label = ui.t("settings.bots.add.title"),
		description = ui.t("settings.bots.add.description"),
		stacked = true,
		control = ui.column {
			w_full = true,
			gap = "$space.2",
			ui.div {
				id = "settings-bots-add-label",
				w_full = true,
				ds.TextField {
					value = new_label,
					label = ui.t("settings.bots.add.name"),
					placeholder = ui.t("settings.bots.add.placeholder"),
					error = add_error,
				},
			},
			ui.row {
				gap = "$space.2",
				items = "end",
				ui.div {
					id = "settings-bots-add-model",
					shrink = 0,
					ds.ModelSetting {
						model = function(): string
							return new_model:get()
						end,
						effort = function(): string?
							return new_effort:get()
						end,
						none = ui.t("settings.bots.add.choose"),
						label = ui.t("settings.bots.add.model"),
						harnesses = harnesses,
						models = catalog_models,
						loading = catalog_loading,
						on_write = function(value: string, effort: string?, _revert: () -> ())
							new_model:set(value)
							new_effort:set(effort)
						end,
					},
				},
				ui.div {
					id = "settings-bots-add-scope",
					shrink = 0,
					ds.Select {
						value = new_scope,
						name = ui.t("settings.bots.add.scope"),
						w = 160,
						options = function(): { any }
							local out: { any } = { { value = "", label = ui.t("settings.bots.everyone") } }
							for _, b in sessions.bots:get() do
								table.insert(out, { value = b.id, label = b.name })
							end
							return out
						end,
					},
				},
				ds.Button {
					id = "settings-bots-add",
					ui.t("settings.bots.add.action"),
					tone = "secondary",
					size = "sm",
					disabled = function(): boolean
						return adding:get() or new_label:get() == "" or new_model:get() == ""
					end,
					on_click = add_entry,
				},
			},
		},
	}
end

-- A row that says there is nothing to list yet.
local function nothing(): Node
	return ds.Settings.Row { label = ui.t("settings.bots.none") }
end

-- The catalog, as `SetModelRegistryEntry` answered it last (the shared entries
-- first, then each bot's own).
local entries = ui.computed(function(): { models.Entry }
	local out: { models.Entry } = {}
	for _, e in models.now:get().entries do
		table.insert(out, e)
	end
	return out
end)

local function no_entries(): boolean
	return #entries:get() == 0
end

function M.view(): Node
	-- The catalog is this device's, read once while the page is up (as the
	-- composer reads it); the registry once per look.
	ui.effect(function()
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	ui.effect(function()
		if models.now:get().state ~= "ready" then
			pcall(models.load)
		end
	end)
	-- The shared bot default is its own setting, read once while the page is up
	-- and again after a pick (issue #85).
	ui.effect(function()
		pcall(models.load_default)
	end)
	-- The account's workflow-role bindings, read once while the page is up and
	-- again after a pick (issues #241 and #365).
	ui.effect(function()
		pcall(subbots.load)
		pcall(subbots.load_roles)
	end)
	return ds.Settings.Page {
		title = ui.t("settings.bots.title"),
		description = ui.t("settings.bots.description"),
		-- The device-wide default, above every per-bot row: the obvious place to
		-- say what "not pinned" means (issue #85). One card, apart from the bots
		-- table, because it is not one bot's setting.
		ds.Settings.Section {
			title = ui.t("settings.bots.defaults.title"),
			description = ui.t("settings.bots.defaults.description"),
			search.anchor(
				"defaults",
				ds.Settings.Group {
					ds.Settings.Row {
						label = ui.t("settings.bots.defaults.bot"),
						description = ui.t("settings.bots.defaults.bot_description"),
						control = bot_default_picker(),
					},
				}
			),
		},
		ds.Settings.Section {
			title = ui.t("settings.bots.table.title"),
			description = ui.t("settings.bots.table.description"),
			trail = trail(),
			search.anchor(
				"bots",
				ui.column {
					w_full = true,
					gap = "$space.2",
					-- (Rows keyed and built as they arrive: a bot made while the
					-- app runs stands among the rest without the page rebuilding.)
					ds.Settings.Each(sessions.bots, function(bot: sessions.Bot, _i: number, now: State<sessions.Bot>): Node
						return bot_row(bot, now)
					end, {
						key = function(bot: sessions.Bot): string
							return bot.id
						end,
					}),
					ui.show(function(): boolean
						return #sessions.bots:get() == 0
					end, ds.Settings.Group { nothing() }),
				}
			),
		},
		-- The device's thread limits (issue #406), above the per-bot rows that
		-- override them: one card, because it is not one bot's setting.
		ds.Settings.Section {
			title = ui.t("settings.bots.limits.title"),
			description = ui.t("settings.bots.limits.description"),
			search.anchor("limits", LimitRows {}),
		},
		ds.Settings.Section {
			title = ui.t("settings.bots.roles.title"),
			description = ui.t("settings.bots.roles.description"),
			search.anchor(
				"roles",
				ds.Settings.Group {
					ui.text {
						ui.t("settings.bots.roles.note"),
						w_full = true,
						wrap = true,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
					},
					role_rows(),
				}
			),
		},
		ds.Settings.Section {
			title = ui.t("settings.bots.catalog.title"),
			description = ui.t("settings.bots.catalog.description"),
			search.anchor(
				"catalog",
				ui.column {
					w_full = true,
					gap = "$space.2",
					ds.Settings.Each(entries, entry_row, {
						key = function(entry: models.Entry): string
							return entry.id
						end,
					}),
					ui.show(no_entries, ds.Settings.Group { nothing() }),
				}
			),
		},
		ds.Settings.Section { ds.Settings.Group { add_row() } },
	}
end

return M

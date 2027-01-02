--!strict
-- Settings → Models (issue #1081): the models every bot on this device shares,
-- and the preset recipes a new bot is born from. Two sections, top to bottom:
--
-- 1. **App-wide models** — the shared bot default a new bot copies at birth,
--    and the Decision Model and Title Model every bot's judged stages and
--    automatic titles use. One value for the whole app, so it stands above
--    every bot rather than inside one.
-- 2. **Presets** — saved recipes for how a bot is configured (issues #640 and
--    #642): a bot's main model, its Threads setting and workflow role
--    bindings. Applying one copies what it declares onto a bot; it is never a
--    live link. The **Default** preset is the recipe every new bot is born
--    from and is edited right here; any other preset is a paste-and-own
--    recipe copied from it.
--
-- The page was Settings → Preset, below Bot, until #1081: the app-wide models
-- lived at the top of Settings → Bot, which made a bot's page own settings
-- that belong to no bot.
--
-- Every apply goes through the engine's preview first: choosing a bot reads the
-- structured difference (`PreviewPresetApply`) and the Apply button stays
-- unavailable until that preview is here and says something changes.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local devices_page = require("@app/screens/settings/devices")
local sessions = require("@account/sessions")
local models = require("@account/models")
local presets = require("@account/presets")
local subbots = require("@account/subbots")
local chat_store = require("@app/screens/chat/store")
local ModelPicker = require("@ds/model_picker")
local toast = require("@ds/toast")

local M = {}

M.ID = "models"
M.TITLE = "Models"

search.index(M.ID, ui.t("settings.models.title"), ui.t("settings.models.terms"), {
	{ key = "shared", title = ui.t("settings.models.shared.title"), terms = ui.t("settings.models.shared.terms") },
	{ key = "list", title = ui.t("settings.models.presets.title"), terms = ui.t("settings.models.presets.terms") },
})

-- Which computer's model catalog the page's pickers show: a choice at the
-- title's end once there's more than this one, this one ("" -> nil) first.
local models_device = ui.state("settings_models_device", "")

local function current_device(): string?
	local d = models_device:get()
	return if d == "" then nil else d
end

local function shown_device(): string?
	return current_device()
end

local function choose_device(id: string)
	models_device:set(id)
	chat_store.catalog_device(id)
end

local said = function(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local function bot_of(id: string): sessions.Bot?
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b
		end
	end
	return nil
end

local function bot_name(id: string?): string
	if id == nil or id == "" then
		return ui.t("settings.presets.apply_placeholder"):get()
	end
	local b = bot_of(id)
	return if b then b.name else id
end

local function binding_words(raw: any): string
	local binding = if type(raw) == "table" and type(raw.harness) == "string" then raw else nil
	if binding == nil then
		return ui.t("settings.presets.summary_none"):get()
	end
	return presets.binding_words(binding)
end

local function threads_words(raw: any): string
	if type(raw) ~= "table" then
		return ui.t("settings.presets.summary_none"):get()
	end
	return binding_words(raw.model)
end

local function role_binding_words(raw: any): string
	local subbot = if type(raw) == "table" and type(raw.subbotId) == "string" and raw.subbotId ~= ""
		then raw.subbotId
		else nil
	local subbot_words = if subbot then subbot else ui.t("settings.presets.summary_role_self"):get()
	local model = if type(raw) == "table" and type(raw.model) == "table" then presets.binding_words(raw.model) else ""
	return if model ~= ""
		then ui.t("settings.presets.summary_role_model", { model = `{subbot_words} · {model}` }):get()
		else subbot_words
end

local function change_value(item: string, raw: any): string
	if raw == nil then
		return ui.t("settings.presets.summary_none"):get()
	end
	if item == "backend" then
		return binding_words(raw)
	elseif item == "threads" then
		return threads_words(raw)
	elseif item == "role" then
		return role_binding_words(raw)
	elseif item == "toolProfile" then
		return "custom"
	end
	return tostring(raw)
end


local function trim(text: string): string
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

local function pick_device(device: string?): string?
	return device or current_device()
end

local function harnesses(device: string?): { ds.Harness }
	return chat_store.catalog_for(pick_device(device)).harnesses or {}
end

local function catalog_models(device: string?): { ds.Model }
	return chat_store.catalog_for(pick_device(device)).models or {}
end

local function decision_models(device: string?): { ds.Model }
	local out: { ds.Model } = {}
	for _, m in catalog_models(device) do
		if m.kind == "decision" then
			table.insert(out, m)
		end
	end
	return out
end

local function decision_harnesses(device: string?): { ds.Harness }
	local wanted: { [string]: boolean } = {}
	for _, m in decision_models(device) do
		wanted[m.harness] = true
	end
	local out: { ds.Harness } = {}
	for _, h in harnesses(device) do
		if wanted[h.id] then
			table.insert(out, h)
		end
	end
	return out
end

local function catalog_loading(device: string?): boolean
	return chat_store.catalog_for(pick_device(device)).state ~= "ready"
end

local function declared(harness: string?, value: string?): string?
	if value == nil or value == "" then
		return nil
	end
	if harness and harness ~= "" and string.sub(value, 1, #harness + 1) == harness .. "/" then
		return string.sub(value, #harness + 2)
	end
	return value
end

local function catalog_model(value: string, device: string?): any
	for _, m in catalog_models(device) do
		if m.value == value then
			return m
		end
	end
	return nil
end

local function raw_binding(raw: any): any?
	if type(raw) ~= "table" or type(raw.harness) ~= "string" or raw.harness == "" then
		return nil
	end
	return {
		harness = raw.harness,
		model = if type(raw.model) == "string" and raw.model ~= "" then raw.model else nil,
		reasoning = if type(raw.reasoning) == "string" and raw.reasoning ~= "" then raw.reasoning else nil,
	}
end

local function wired(raw: any): string
	local binding = raw_binding(raw)
	if binding == nil or binding.model == nil then
		return ""
	end
	local model = declared(binding.harness, binding.model) or binding.model
	return if binding.harness == "" then model else `{binding.harness}/{model}`
end

local function binding_of_pick(value: string, effort: string?, fallback: string?, device: string?): any?
	if value == "" then
		return nil
	end
	local m = catalog_model(value, device)
	local harness = (if m then m.harness else string.match(value, "^([^/]+)/")) or fallback
	if harness == nil or harness == "" then
		return nil
	end
	local reasoning: string? = nil
	for _, level in (if m then m.efforts else nil) or {} do
		if level.value == effort then
			reasoning = effort
		end
	end
	return { harness = harness, model = declared(harness, value), reasoning = reasoning }
end

-- One bot's model and reasoning, in the composer's own picker
-- (ds.ModelSetting), as Settings → Bot's rows are: its binding, and a pick
-- written through `write`. `load` reads the setting again after a write, so the
-- picker only ever shows a value the engine kept.
local function shared_picker(opts: {
	id: string,
	label: any,
	none: any,
	failed: any,
	binding: () -> models.Binding?,
	load: () -> (),
	write: (models.Binding?) -> any,
	device: () -> string?,
	allowDecision: boolean?,
	decisionOnly: boolean?,
}): Node
	local function refused(revert: (() -> ())?)
		return function(err: any)
			toast.show {
				title = opts.failed:get(),
				body = said(err),
				tone = "danger",
			}
			if revert then
				revert()
			end
			opts.load()
		end
	end
	local function pick(value: string, effort: string?, revert: (() -> ())?)
		if value == "" then
			opts.write(nil):after(function()
				opts.load()
			end, refused(revert))
			return
		end
		local m = catalog_model(value, opts.device())
		if m == nil then
			return
		end
		opts.write({ harness = m.harness or "", model = declared(m.harness, value), reasoning = effort }):after(function()
			opts.load()
		end, refused(revert))
	end
	return ds.ModelSetting {
		-- (The field-shaped trigger every model setting shares.)
		tone = "field",
		id = opts.id,
		model = function(): string
			return wired(opts.binding())
		end,
		effort = function(): string?
			local b = opts.binding()
			return if b then b.reasoning else nil
		end,
		none = opts.none,
		label = opts.label,
		harnesses = function(): { ds.Harness }
			return if opts.decisionOnly then decision_harnesses(opts.device()) else harnesses(opts.device())
		end,
		models = function(): { ds.Model }
			return if opts.decisionOnly then decision_models(opts.device()) else catalog_models(opts.device())
		end,
		loading = function(): boolean
			return catalog_loading(opts.device())
		end,
		-- (Both kinds in the Decision Model's picker: standard conversational
		-- models keep working there alongside typed Decision models. The
		-- browser fast loop offers Decision models only.)
		allowStandard = not opts.decisionOnly,
		allowDecision = opts.allowDecision,
		on_write = pick,
		on_clear = function(revert: (() -> ())?)
			pick("", nil, revert)
		end,
	}
end

-- Every app-wide model setting, at the top of the page (issue #1081): what a
-- new bot starts with, and what every bot's judged stages and automatic titles
-- run. Read once while the page is up and again after each write.
local SharedModels = ui.component(function(): Node
	ui.effect(function()
		local device = current_device()
		chat_store.catalog_device(device)
		if chat_store.catalog_for(device).state == "looking"
			and (device == nil or chat_store.catalog_key(device) == "")
		then
			pcall(chat_store.load_catalog)
		end
		pcall(models.load_default, device)
		pcall(models.load_decision_model, device)
		pcall(models.load_browser_decision_model, device)
		pcall(models.load_title_model, device)
	end)
	return ds.Settings.Group {
		ds.Settings.Row {
			label = ui.t("settings.models.shared.bot_default"),
			description = ui.t("settings.models.shared.bot_default_description"),
			control = shared_picker {
				id = "settings-models-bot-default",
				label = ui.t("settings.models.shared.bot_default"),
				none = ui.t("settings.models.shared.bot_default_none"),
				failed = ui.t("settings.models.shared.bot_default_failed"),
				binding = function(): models.Binding?
					return models.bot_default:get()
				end,
				load = function()
					models.load_default(current_device())
				end,
				write = function(b: models.Binding?)
					return models.set_bot_default(b, current_device())
				end,
				device = current_device,
			},
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.models.shared.decision_model"),
			description = ui.t("settings.models.shared.decision_model_description"),
			control = shared_picker {
				id = "settings-models-decision-model",
				label = ui.t("settings.models.shared.decision_model"),
				none = ui.t("settings.models.shared.decision_model_none"),
				failed = ui.t("settings.models.shared.decision_model_failed"),
				binding = function(): models.Binding?
					return models.decision_model:get()
				end,
				load = function()
					models.load_decision_model(current_device())
				end,
				write = function(b: models.Binding?)
					return models.set_decision_model(b, current_device())
				end,
				device = current_device,
				allowDecision = true,
			},
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.models.shared.browser_decision_model"),
			description = ui.t("settings.models.shared.browser_decision_model_description"),
			control = shared_picker {
				id = "settings-models-browser-decision-model",
				label = ui.t("settings.models.shared.browser_decision_model"),
				none = ui.t("settings.models.shared.browser_decision_model_none"),
				failed = ui.t("settings.models.shared.browser_decision_model_failed"),
				binding = function(): models.Binding?
					return models.browser_decision_model:get()
				end,
				load = function()
					models.load_browser_decision_model(current_device())
				end,
				write = function(b: models.Binding?)
					return models.set_browser_decision_model(b, current_device())
				end,
				device = current_device,
				allowDecision = true,
				decisionOnly = true,
			},
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.models.shared.title_model"),
			description = ui.t("settings.models.shared.title_model_description"),
			control = shared_picker {
				id = "settings-models-title-model",
				label = ui.t("settings.models.shared.title_model"),
				none = ui.t("settings.models.shared.title_model_none"),
				failed = ui.t("settings.models.shared.title_model_failed"),
				binding = function(): models.Binding?
					return models.title_model:get()
				end,
				load = function()
					models.load_title_model(current_device())
				end,
				write = function(b: models.Binding?)
					return models.set_title_model(b, current_device())
				end,
				device = current_device,
			},
		},
	}
end)

local function clone_roles(raw: { presets.RoleBinding }): { any }
	local out: { any } = {}
	for _, r in raw do
		table.insert(out, {
			role = r.role,
			subbotId = r.subbotId,
			model = raw_binding(r.model),
		})
	end
	return out
end

local function find_role(rows: { any }, role: string): any?
	for _, r in rows do
		if string.lower(r.role) == string.lower(role) then
			return r
		end
	end
	return nil
end

local function normalized_role(entry: any): any?
	entry.role = trim(entry.role)
	if entry.subbotId == nil or entry.subbotId == "" then
		entry.subbotId = nil
	end
	entry.model = raw_binding(entry.model)
	if entry.subbotId == nil and entry.model == nil then
		return nil
	end
	return entry
end

-- The subbots a preset role may bind, with their effective model beside what
-- they are for.
local function preset_subbot_options(current: string?): { ModelPicker.Subbot }
	local out: { ModelPicker.Subbot } = {}
	local known = false
	for _, s in subbots.pickable() do
		if s.id == current then
			known = true
		end
		table.insert(out, {
			id = s.id,
			name = s.name,
			description = subbots.hint(s),
			model = subbots.describe(s),
			harness = if s.model.inherit then nil else s.model.harness,
		})
	end
	if current and not known then
		table.insert(out, { id = current, name = current })
	end
	return out
end

-- One workflow role's draft row in a preset's editor: not declared at all, a
-- named subbot, or a direct model — one picker for all three, as the bot's
-- role rows are.
local RoleEditRow = ui.component(function(props: {
	preset: string,
	role: string,
	subbot: () -> string?,
	model: () -> string,
	effort: () -> string?,
	decision: boolean?,
	on_subbot: (string?) -> (),
	on_model: (string, string?) -> (),
	on_clear: () -> (),
}): Node
	return ui.column {
		id = `settings-preset-role-{props.preset}-{props.role}`,
		w_full = true,
		gap = "$space.1",
		ui.text {
			props.role,
			w_full = true,
			text_size = "$font.size.sm",
			weight = "$font.weight.medium",
			color = "$text.primary",
		},
		ui.div {
			id = `settings-preset-role-subbot-{props.preset}-{props.role}`,
			w_full = true,
			ds.ModelSetting {
				-- (The same field-shaped control as every other model setting.)
				tone = "field",
				id = `settings-preset-role-model-{props.preset}-{props.role}`,
				model = props.model,
				effort = props.effort,
				subbot = props.subbot,
				subbots = function(): { ModelPicker.Subbot }
					return preset_subbot_options(props.subbot())
				end,
				allowSubbot = true,
				none = ui.t("settings.presets.not_declared"),
				clear_label = ui.t("settings.presets.not_declared"),
				label = ui.t("settings.presets.edit.role_model"),
				harnesses = harnesses,
				models = catalog_models,
				loading = catalog_loading,
				allowStandard = true,
				allowDecision = props.decision == true,
				panel_width = 280,
				on_write = function(value: string, effort: string?, _revert: (() -> ())?)
					props.on_model(value, effort)
				end,
				on_subbot_write = function(id: string?, _revert: (() -> ())?)
					props.on_subbot(id)
				end,
				on_clear = function(_revert: (() -> ())?)
					props.on_clear()
				end,
			},
		},
	}
end)

-- A custom (non-bundled) preset's editor: its name, description and declared
-- items, saved as one `presets.update` through the engine (which validates
-- models, refuses bundled edits, and keeps undeclared items undeclared).
local PresetEditor = ui.component(function(props: { preset: presets.Preset, on_saved: () -> () }): Node
	local preset = props.preset
	local id = preset.id
	local name = ui.use_state(preset.name)
	local description = ui.use_state(preset.description or "")
	local backend = ui.use_state(raw_binding(preset.backend) :: any?)
	local threads_model = ui.use_state(raw_binding(if preset.threads then preset.threads.model else nil) :: any?)
	local roles_state = ui.use_state(clone_roles(preset.roles) :: { any })
	local saving = ui.use_state(false)

	ui.effect(function()
		local device = current_device()
		chat_store.catalog_device(device)
		if chat_store.catalog_for(device).state == "looking"
			and (device == nil or chat_store.catalog_key(device) == "")
		then
			pcall(chat_store.load_catalog)
		end
		if subbots.now:get().state == "looking" then
			pcall(subbots.load)
		end
		if subbots.roles:get().state ~= "ready" then
			pcall(subbots.load_roles)
		end
	end)

	local role_rows = ui.computed(function(): { any }
		local out: { any } = {}
		local seen: { [string]: boolean } = {}
		local function put(role: string, decision: boolean?)
			local key = string.lower(role)
			if not seen[key] then
				seen[key] = true
				table.insert(out, { role = role, decision = decision == true })
			end
		end
		for _, row in subbots.role_list:get() do
			if #row.templates > 0 then
				put(row.role, row.decision == true)
			end
		end
		for _, entry in roles_state:get() do
			put(entry.role, false)
		end
		return out
	end)

	local function edit_role(role: string, change: (any) -> any?)
		local list: { any } = {}
		local found = false
		for _, entry in roles_state:peek() do
			if string.lower(entry.role) == string.lower(role) then
				found = true
				local next_entry = change(table.clone(entry))
				if next_entry then
					table.insert(list, next_entry)
				end
			else
				table.insert(list, table.clone(entry))
			end
		end
		if not found then
			local next_entry = change({ role = role })
			if next_entry then
				table.insert(list, next_entry)
			end
		end
		roles_state:set(list)
	end

	local function subbot_value(role: string): string?
		local entry = find_role(roles_state:get(), role)
		return if entry then entry.subbotId else nil
	end

	local function role_model_value(role: string): string
		local entry = find_role(roles_state:get(), role)
		return if entry then wired(entry.model) else ""
	end

	local function role_model_effort(role: string): string?
		local entry = find_role(roles_state:get(), role)
		return if entry and entry.model then entry.model.reasoning else nil
	end

	local function set_role_subbot(role: string, value: string?)
		edit_role(role, function(entry)
			entry.subbotId = value
			-- A named subbot carries its own model; a direct model is the bot
			-- itself running it. The two are mutually exclusive.
			if value ~= nil then
				entry.model = nil
			end
			return normalized_role(entry)
		end)
	end

	local function set_role_model(role: string, value: string, effort: string?)
		edit_role(role, function(entry)
			local fallback = if entry.model then entry.model.harness else nil
			entry.model = binding_of_pick(value, effort, fallback, current_device())
			if entry.model ~= nil then
				entry.subbotId = nil
			end
			return normalized_role(entry)
		end)
	end

	local function clear_role(role: string)
		edit_role(role, function()
			return nil
		end)
	end

	local function save()
		if saving:get() then
			return
		end
		local name_text = trim(name:peek())
		if name_text == "" then
			return
		end
		saving:set(true)
		local backend_value = raw_binding(backend:peek())
		local thread_model_value = raw_binding(threads_model:peek())
		local threads_value = if thread_model_value ~= nil
			then { model = thread_model_value }
			else nil
		local roles_value: { any } = {}
		for _, entry in roles_state:peek() do
			local normalized = normalized_role(table.clone(entry))
			if normalized then
				table.insert(roles_value, normalized)
			end
		end
		local desc = trim(description:peek())
		local changes: any = {
			name = name_text,
			roles = roles_value,
			clearBackend = backend_value == nil,
			clearThreads = threads_value == nil,
		}
		if desc == "" then
			changes.clearDescription = true
		else
			changes.description = desc
		end
		if backend_value ~= nil then
			changes.backend = backend_value
		end
		if threads_value ~= nil then
			changes.threads = threads_value
		end
		presets.update(id, changes, current_device()):after(function(_saved: any)
			saving:set(false)
			presets.load()
			props.on_saved()
			toast.show {
				title = ui.t("settings.presets.edit.saved", { name = name_text }):get(),
				tone = "success",
			}
		end, function(err: any)
			saving:set(false)
			toast.show {
				title = ui.t("settings.presets.edit.save_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function model_control(
		control_id: string,
		value: () -> any?,
		setter: (any?) -> (),
		none: string
	): Node
		-- (Stacked under the row's text, as the role fields and name fields
		-- are: a field-shaped control fills the row it sits in.)
		return ui.div {
			w_full = true,
			ds.ModelSetting {
				-- (The field-shaped trigger every model setting shares.)
				tone = "field",
				id = control_id,
				model = function(): string
					return wired(value())
				end,
				effort = function(): string?
					local binding = raw_binding(value())
					return if binding then binding.reasoning else nil
				end,
				none = none,
				clear_label = none,
				label = ui.t("settings.presets.edit.model"),
				harnesses = harnesses,
				models = catalog_models,
				loading = catalog_loading,
				panel_width = 280,
				on_write = function(picked: string, effort: string?, _revert: () -> ())
					local current = raw_binding(value())
					setter(binding_of_pick(picked, effort, if current then current.harness else nil, current_device()))
				end,
				on_clear = function(_revert: (() -> ())?)
					setter(nil)
				end,
			},
		}
	end

	local role_nodes: { Node } = {}
	for _, row in role_rows:get() do
		local role = row.role
		table.insert(role_nodes, RoleEditRow {
			preset = id,
			role = role,
			decision = row.decision == true,
			subbot = function(): string?
				return subbot_value(role)
			end,
			model = function(): string
				return role_model_value(role)
			end,
			effort = function(): string?
				return role_model_effort(role)
			end,
			on_subbot = function(value: string?)
				set_role_subbot(role, value)
			end,
			on_model = function(value: string, effort: string?)
				set_role_model(role, value, effort)
			end,
			on_clear = function()
				clear_role(role)
			end,
		})
	end
	if #role_nodes == 0 then
		table.insert(role_nodes, ui.text {
			ui.t("settings.presets.edit.roles_empty"),
			w_full = true,
			wrap = true,
			text_size = "$font.size.sm",
			color = "$text.tertiary",
		})
	end

	return ui.column {
		id = `settings-preset-editor-{id}`,
		w_full = true,
		ds.Settings.Row {
			label = ui.t("settings.presets.edit.name"),
			stacked = true,
			control = ui.div {
				id = `settings-preset-name-{id}`,
				w_full = true,
				ds.TextField {
					value = name,
					label = ui.t("settings.presets.edit.name"),
					placeholder = ui.t("settings.presets.edit.name_placeholder"),
					size = "sm",
					w_full = true,
				},
			},
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.presets.edit.description"),
			stacked = true,
			control = ui.div {
				id = `settings-preset-description-{id}`,
				w_full = true,
				ds.TextField {
					value = description,
					label = ui.t("settings.presets.edit.description"),
					placeholder = ui.t("settings.presets.edit.description_placeholder"),
					size = "sm",
					w_full = true,
				},
			},
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.presets.summary_model"),
			description = ui.t("settings.presets.edit.model_description"),
			stacked = true,
			control = model_control(`settings-preset-model-{id}`, function()
				return backend:get()
			end, function(value: any?)
				backend:set(value)
			end, ui.t("settings.presets.not_declared")),
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.presets.summary_threads"),
			description = ui.t("settings.presets.edit.threads_description"),
			stacked = true,
			control = model_control(`settings-preset-threads-model-{id}`, function()
				return threads_model:get()
			end, function(value: any?)
				threads_model:set(value)
			end, ui.t("settings.presets.not_declared")),
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.presets.summary_roles"),
			description = ui.t("settings.presets.edit.roles_description"),
			stacked = true,
			control = ui.column {
				id = `settings-preset-roles-{id}`,
				w_full = true,
				gap = "$space.3",
				table.unpack(role_nodes),
			},
		},
		ds.Settings.Rule(),
		ds.Settings.Row {
			label = ui.t("settings.presets.edit.save"),
			description = ui.t("settings.presets.edit.save_description"),
			control = ds.Button {
				id = `settings-preset-save-{id}`,
				ui.t("settings.presets.edit.save"),
				tone = "primary",
				size = "sm",
				disabled = function(): boolean
					return saving:get() or trim(name:get()) == ""
				end,
				on_click = save,
			},
		},
	}
end)

-- One preset's card: what it declares, duplicate/delete, and the previewed
-- application to one bot.
local PresetCard = ui.component(function(props: { preset: presets.Preset }): Node
	local id = props.preset.id
	-- (The Default preset is the recipe every new bot is born from, and it is
	-- edited here rather than duplicated first: issue #1081.)
	local is_default = id == presets.DEFAULT_ID
	local live = ui.computed(function(): presets.Preset
		return presets.get(id) or props.preset
	end)
	local target = ui.use_state("")
	local preview = ui.use_state(nil :: any?)
	local preview_error = ui.use_state("")
	local loading = ui.use_state(false)
	local applying = ui.use_state(false)
	local generation = ui.use_state(0)

	local function preview_request(bot: string)
		if bot == "" then
			preview:set(nil)
			preview_error:set("")
			loading:set(false)
			return
		end
		local mine = generation:peek() + 1
		generation:set(mine)
		loading:set(true)
		preview:set(nil)
		preview_error:set("")
		local owner = bot_of(bot)
		presets.preview_apply(id, bot, if owner then owner.device else nil):after(function(answer: any)
			if generation:peek() ~= mine or target:peek() ~= bot then
				return
			end
			loading:set(false)
			preview:set(answer)
		end, function(err: any)
			if generation:peek() ~= mine or target:peek() ~= bot then
				return
			end
			loading:set(false)
			preview_error:set(said(err))
		end)
	end

	local function choose_bot(bot: string)
		target:set(bot)
		preview_request(bot)
	end

	local function duplicate()
		presets.duplicate(id):after(function()
			presets.load()
		end, function(err: any)
			toast.show {
				title = ui.t("settings.presets.duplicate_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function remove()
		presets.delete(id):after(function()
			presets.load()
		end, function(err: any)
			toast.show {
				title = ui.t("settings.presets.delete_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function apply()
		local bot = target:peek()
		local now = preview:peek()
		if bot == "" or now == nil then
			return
		end
		applying:set(true)
		local owner = bot_of(bot)
		presets.apply(id, bot, if owner then owner.device else nil):after(function(answer: any)
			applying:set(false)
			preview:set(answer)
			toast.show {
				title = ui.t("settings.presets.apply_done", {
					preset = live:peek().name,
					bot = bot_name(bot),
				}):get(),
				tone = "success",
			}
		end, function(err: any)
			applying:set(false)
			toast.show {
				title = ui.t("settings.presets.apply_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function summary_row(label: string, value: string): Node
		return ui.column {
			w_full = true,
			gap = "$space.1",
			ui.text { label, w_full = true, text_size = "$font.size.xs", color = "$text.tertiary" },
			ui.text { value, w_full = true, wrap = true, text_size = "$font.size.sm", color = "$text.primary" },
		}
	end

	local function role_summary(p: presets.Preset): string
		if #p.roles == 0 then
			return ""
		end
		local parts: { string } = {}
		for _, r in p.roles do
			local actor = r.subbotId or ui.t("settings.presets.summary_role_self"):get()
			local line = if r.model
				then ui.t("settings.presets.summary_role_model", { model = `{actor} · {presets.binding_words(r.model)}` }):get()
				else actor
			table.insert(parts, `{r.role} → {line}`)
		end
		return table.concat(parts, ", ")
	end

	local function changes(p: any): Node
		local rows = if type(p) == "table" and type(p.changes) == "table" then p.changes else {}
		local nodes: { Node } = {}
		for _, c in rows do
			local item = if c.item == "role"
				then ui.t("settings.presets.item_role", { role = tostring(c.role or "") }):get()
				elseif c.item == "backend"
					then ui.t("settings.presets.item_backend"):get()
					elseif c.item == "threads"
						then ui.t("settings.presets.item_threads"):get()
						elseif c.item == "toolProfile"
							then ui.t("settings.presets.item_tool_profile"):get()
							else tostring(c.item or "")
			local changed = c.changed == true
			local before = if c.item == "role"
				then role_binding_words(c.before)
				else change_value(tostring(c.item or ""), c.before)
			local after = if c.item == "role"
				then role_binding_words(c.after)
				else change_value(tostring(c.item or ""), c.after)
			table.insert(nodes, ui.column {
				w_full = true,
				gap = "$space.1",
				py = "$space.1",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text { item, grow = 1, min_w = 0, text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary" },
					ds.Badge {
						if changed
							then ui.t("settings.presets.changed")
							else ui.t("settings.presets.unchanged"),
						tone = if changed then "accent" else "neutral",
						size = "sm",
					},
				},
				ui.text {
					ui.t("settings.presets.before", { value = before }),
					w_full = true,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
				ui.text {
					ui.t("settings.presets.after", { value = after }),
					w_full = true,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			})
		end
		return ui.column {
			id = `settings-preset-changes-{id}`,
			w_full = true,
			gap = "$space.1",
			table.unpack(nodes),
		}
	end

	local function can_apply(): boolean
		local p = preview:get()
		return not applying:get() and target:get() ~= "" and type(p) == "table" and p.hasChanges == true
	end

	return ui.div {
		id = `settings-preset-card-{id}`,
		w_full = true,
		ds.Settings.Group {
			ds.Settings.Row {
				label = function(): string
					return live:get().name
				end,
				description = function(): string
					local p = live:get()
					return p.description or ""
				end,
				badge = if is_default
					then ds.Badge { ui.t("settings.models.presets.default_badge"), tone = "accent", size = "sm" }
					elseif props.preset.bundled
						then ds.Badge { ui.t("settings.presets.bundled"), tone = "neutral", size = "sm" }
						else nil,
				control = ui.row {
					gap = "$space.2",
					items = "center",
					shrink = 0,
					ds.Button {
						id = `settings-preset-duplicate-{id}`,
						ui.t("settings.presets.duplicate"),
						tone = "secondary",
						size = "sm",
						on_click = duplicate,
					},
					-- (The Default preset is what a new bot is born from, so it is
					-- not deleted: edit it instead. Issue #1081.)
					if not props.preset.bundled and not is_default
						then ds.Button {
							id = `settings-preset-delete-{id}`,
							ui.t("settings.presets.delete"),
							tone = "ghost",
							size = "sm",
							on_click = remove,
						}
						else nil,
				},
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.summary_model"),
				description = function(): string
					local b = live:get().backend
					return if b then presets.binding_words(b) else ""
				end,
				badge = ui.show(function(): boolean
					return live:get().backend == nil
				end, ds.Badge { ui.t("settings.presets.not_declared"), tone = "neutral", size = "sm" }),
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.summary_threads"),
				description = function(): string
					local t = live:get().threads
					return if t then threads_words(t) else ""
				end,
				badge = ui.show(function(): boolean
					return live:get().threads == nil
				end, ds.Badge { ui.t("settings.presets.not_declared"), tone = "neutral", size = "sm" }),
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.summary_roles"),
				description = function(): string
					return role_summary(live:get())
				end,
				badge = ui.show(function(): boolean
					return #live:get().roles == 0
				end, ds.Badge { ui.t("settings.presets.not_declared"), tone = "neutral", size = "sm" }),
			},
			-- (Every preset is edited in place now (issue #1081): the bundled
			-- Default recipe used to be read-only, and the page copied it first.)
			PresetEditor {
				preset = props.preset,
				on_saved = function()
					if target:peek() ~= "" then
						preview_request(target:peek())
					end
				end,
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.apply_label"),
				description = ui.t("settings.presets.select_bot"),
				stacked = true,
				control = ui.column {
					w_full = true,
					gap = "$space.2",
					ui.row {
						w_full = true,
						gap = "$space.2",
						items = "center",
						flex_wrap = true,
						ui.div {
							id = `settings-preset-bot-{id}`,
							grow = 1,
							min_w = 180,
							ds.Select {
								value = target,
								name = ui.t("settings.presets.apply_label"),
								placeholder = ui.t("settings.presets.apply_placeholder"),
								w_full = true,
								size = "sm",
								options = function(): { any }
									local out: { any } = {}
									for _, b in sessions.bots:get() do
										table.insert(out, { value = b.id, label = b.name })
									end
									return out
								end,
								on_change = function(value: string)
									choose_bot(value)
								end,
							},
						},
						ds.Button {
							id = `settings-preset-preview-{id}`,
							ui.t("settings.presets.apply_preview"),
							tone = "secondary",
							size = "sm",
							disabled = function(): boolean
								return target:get() == "" or loading:get()
							end,
							on_click = function()
								preview_request(target:peek())
							end,
						},
					},
					ui.show(function(): boolean
						return loading:get()
					end, ui.text {
						ui.t("settings.presets.preview_loading"),
						w_full = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					}),
					ui.show(function(): boolean
						return preview_error:get() ~= ""
					end, ui.text {
						function(): string
							return preview_error:get()
						end,
						w_full = true,
						wrap = true,
						text_size = "$font.size.xs",
						color = "$danger",
					}),
					ui.show(function(): boolean
						return type(preview:get()) == "table"
					end, function(): Node
						local p = preview:get()
						return ui.column {
							w_full = true,
							gap = "$space.1",
							ui.text {
								function(): string
									return ui.t("settings.presets.preview_title", { bot = bot_name(target:get()) }):get()
								end,
								w_full = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.secondary",
							},
							if type(p) == "table" and p.hasChanges ~= true then ui.text {
								ui.t("settings.presets.preview_none"),
								w_full = true,
								wrap = true,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							} else ui.column {
								w_full = true,
								changes(p),
							},
						}
					end),
					ui.row {
						w_full = true,
						gap = "$space.2",
						items = "center",
						ui.text {
							function(): string
								local p = preview:get()
								if target:get() == "" then
									return ui.t("settings.presets.select_bot"):get()
								end
								if type(p) == "table" and p.hasChanges == true then
									return ui.t("settings.presets.apply_action", { name = bot_name(target:get()) }):get()
								end
								return ""
							end,
							grow = 1,
							min_w = 0,
							wrap = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
						ds.Button {
							id = `settings-preset-apply-{id}`,
							ui.t("settings.presets.apply_action_generic"),
							tone = "primary",
							size = "sm",
							disabled = function(): boolean
								return not can_apply()
							end,
							on_click = apply,
						},
					},
				},
			},
		},
	}
end)

function M.view(): Node
	ui.effect(function()
		local device = current_device()
		chat_store.catalog_device(device)
		if chat_store.catalog_for(device).state == "looking"
			and (device == nil or chat_store.catalog_key(device) == "")
		then
			pcall(chat_store.load_catalog)
		end
		if presets.now:get().state ~= "ready" then
			pcall(presets.load)
		end
	end)
	local rows = ui.computed(function(): { presets.Preset }
		return presets.now:get().rows
	end)
	return ds.Settings.Page {
		title = ui.t("settings.models.title"),
		description = ui.t("settings.models.description"),
		-- Models are per device: which one's catalog the pickers show (the
		-- same choice as Providers' and Plugins', once there's more than one).
		trail = devices_page.picker(shown_device, choose_device),
		trail_top = true,
		-- Every app-wide model setting first (issue #1081), above the recipes:
		-- these are the values every bot on this device shares, so they stand
		-- above every bot rather than inside one.
		ds.Settings.Section {
			title = ui.t("settings.models.shared.title"),
			description = ui.t("settings.models.shared.description"),
			search.anchor("shared", SharedModels {}),
		},
		-- The preset recipes below: the Default a new bot is born from, and any
		-- copy of it a person saves for another kind of bot.
		ds.Settings.Section {
			title = ui.t("settings.models.presets.title"),
			description = ui.t("settings.models.presets.description"),
			search.anchor("list", ui.column {
				w_full = true,
				gap = "$space.2",
				ui.each(rows, function(p: presets.Preset): Node
					return PresetCard { preset = p }
				end, {
					key = function(p: presets.Preset): string
						return p.id
					end,
					w_full = true,
				}),
				ui.show(function(): boolean
					return #rows:get() == 0
				end, ds.Settings.Group { ds.Settings.Row { label = ui.t("settings.presets.list.empty") } }),
			}),
		},
	}
end

return M

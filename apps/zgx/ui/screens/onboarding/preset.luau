-- Default preset (issue #1081): the recipe every new bot is born from. Setup
-- asks right after the agents (providers), before the ending, so a first bot
-- made after setup starts with the model the person chose here rather than an
-- unpinned agent default.
--
-- It edits the engine-seeded **Default** preset in place (`presets.update`),
-- the same recipe Settings → Models → Presets edits later. Only the
-- conversation model is set here, the one choice setup can make before there
-- are bots; the recipe's workflow roles and its Threads setting stay as they
-- ship and are edited in Settings → Models. Continue never waits: leaving the
-- recipe as it stands is a valid answer, and so is skipping.

local ds = require("@ds")
local presets = require("@account/presets")
local chat_store = require("@app/screens/chat/store")
local toast = require("@ds/toast")
local state = require("./state")
local Onboarding = ds.Onboarding

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

local function said(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local function harnesses(): { ds.Harness }
	return chat_store.catalog:get().harnesses or {}
end

local function catalog_models(): { ds.Model }
	return chat_store.catalog:get().models or {}
end

local function catalog_loading(): boolean
	return chat_store.catalog:get().state ~= "ready"
end

-- A picker value's declared id: `harness/model` keeps a model id that holds a
-- `/` of its own once the agent's own prefix comes off.
local function declared(harness: string?, value: string?): string?
	if value == nil or value == "" then
		return nil
	end
	if harness and harness ~= "" and string.sub(value, 1, #harness + 1) == harness .. "/" then
		return string.sub(value, #harness + 2)
	end
	return value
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

local function catalog_model(value: string): any
	for _, m in chat_store.catalog:get().models or {} do
		if m.value == value then
			return m
		end
	end
	return nil
end

local function binding_of_pick(value: string, effort: string?, fallback: string?): any?
	if value == "" then
		return nil
	end
	local m = catalog_model(value)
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

-- Whether a save is on its way to the engine (one pick at a time).
local saving = ui.state("onboarding_preset_saving", false)

-- The model the Default preset declares now: the row as the registry holds it,
-- else the engine's shipped Default (no model declared).
local function current(): any?
	local row = presets.get(presets.DEFAULT_ID)
	if row == nil then
		return nil
	end
	return raw_binding(row.backend)
end

return function(props: Props): Node
	-- (Once a visit: a hot reload doesn't ask again.)
	state.once_a_visit("default_preset", function()
		presets.load()
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	local function write(value: string, effort: string?, revert: (() -> ())?)
		if saving:peek() then
			return
		end
		saving:set(true)
		-- (A pick that names only a model keeps the agent the recipe already
		-- declares: the picker's value carries its own agent when it names
		-- another one.)
		local kept = raw_binding(current())
		local binding = binding_of_pick(value, effort, if kept then kept.harness else nil)
		local changes: any = {
			clearBackend = binding == nil,
		}
		if binding ~= nil then
			changes.backend = binding
		end
		presets.update(presets.DEFAULT_ID, changes):after(function()
			saving:set(false)
			presets.load()
		end, function(err: any)
			saving:set(false)
			if revert then
				revert()
			end
			toast.show {
				title = ui.t("onboarding.preset.save_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	return Onboarding.ScrollStep {
		place = "preset",
		step = props.step,
		count = props.count,
		back = Onboarding.Back { on_click = props.on_back },
		aside = Onboarding.Quiet { label = ui.t("onboarding.skip_for_now") :: any, on_click = props.on_continue },
		continue = {
			label = ui.t("common.continue") :: any,
			on_click = props.on_continue,
		},
		form = {
			measure = Onboarding.LIST_MEASURE,
			title = ui.t("onboarding.preset.title") :: any,
			body = ui.t("onboarding.preset.body") :: any,
		},
		ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("onboarding.preset.model") :: any,
				description = ui.t("onboarding.preset.model_description") :: any,
				control = ui.div {
					id = "onboarding-preset-model",
					w = 280,
					ds.ModelSetting {
						-- (The field-shaped trigger every model setting shares.)
						tone = "field",
						model = function(): string
							return wired(current())
						end,
						effort = function(): string?
							local binding = raw_binding(current())
							return if binding then binding.reasoning else nil
						end,
						none = ui.t("onboarding.preset.model_none") :: any,
						clear_label = ui.t("onboarding.preset.model_none") :: any,
						label = ui.t("onboarding.preset.model") :: any,
						harnesses = harnesses,
						models = catalog_models,
						loading = catalog_loading,
						allowStandard = true,
						allowDecision = false,
						on_write = function(value: string, effort: string?, revert: (() -> ())?)
							write(value, effort, revert)
						end,
						on_clear = function(revert: (() -> ())?)
							write("", nil, revert)
						end,
					},
				},
			},
		},
	}
end

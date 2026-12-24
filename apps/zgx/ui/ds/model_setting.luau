--!strict
-- The shared model picker (ds.ModelPicker) as a setting's own control: a model a
-- surface stores (a bot's binding, a registry entry, a default) and the effort
-- it runs, read from that storage and written through the surface's own engine
-- call — a pick here is a write at once, not a value waiting to go with a
-- message, as a composer's pick is.
--
-- What the picker is stays the composer's: the agents' tabs and marks, the
-- search, the starred models, the model's own options and its reasoning
-- slider, the chip folding onto the chosen model. What a *setting* adds is only
-- here: "" is a choice of its own — an agent's default, or nothing set, said in
-- `none` and reachable through `on_clear` — and a pick is a write, with the
-- stored value followed back (a refusal puts the picker on what is stored).
--
--   ModelSetting {
--     model = function() return wired(binding) end,   "" for none
--     effort = function() return binding.reasoning end,
--     none = "Agent default",                         "" said in words
--     on_write = function(value, effort, revert) … end,
--     on_clear = function() … end,                    the clear action
--   }
--
-- The values are the picker's spelling: `<agent>/<model>`, where the model's
-- own id may hold a `/` of its own. A surface keeps its own storage's spelling
-- and converts (`declared` in screens/settings/bots, `declared_id` in the bot
-- pane): this adapter holds no rule of that kind.
local ModelPicker = require("@self/model_picker")
local dropdown = require("@self/dropdown")

export type Tone = dropdown.Tone

export type Props = {
	-- The wrapper the surface finds it by (a row's control).
	id: string?,
	-- The stored model, in the picker's spelling ("" or nil: none), followed as
	-- it changes (a write landing, a bot bound elsewhere).
	model: () -> string,
	-- The stored effort (nil: none pinned), followed as it changes. (The model's
	-- own level is what shows while none is pinned.)
	effort: (() -> string?)?,
	-- What says there is no model: the chip's words with none ("Agent default",
	-- "Not set", "Choose a model").
	none: string | Message,
	-- The clear action's words, where they differ from the chip's (a bulk
	-- picker says what it does, its clear "Agent default"): `none`'s.
	clear_label: (string | Message)?,
	-- A pick, or a reasoning level moved to: `value` in the picker's spelling
	-- ("" for none), `effort` the level — nil where the picked model declares
	-- none, so a level the model has not is never sent. `revert` puts the
	-- picker back on what is stored: a write the engine refused does it.
	on_write: ((value: string, effort: string?, revert: () -> ()) -> ())?,
	-- The action that takes the model off (nil: no such action — a form's
	-- picker to fill in, say). `revert` as for `on_write`.
	on_clear: ((revert: (() -> ())?) -> ())?,
	-- Bumped, the picker goes back to what is stored: for one whose write goes
	-- somewhere other than the value it shows (a bulk pick, applied to bots).
	reset: State<number>?,
	-- The device's agents and models (ds.ModelPicker's `harnesses`, `models`).
	harnesses: () -> { ModelPicker.Harness },
	models: () -> { ModelPicker.Model },
	-- Which model kinds this setting accepts (ModelPicker's `allowStandard` /
	-- `allowDecision`): standard-only by default; the Decision Model picker
	-- sets `allowDecision = true` and keeps standard models working alongside.
	allowStandard: boolean?,
	allowDecision: boolean?,
	allow_standard: boolean?,
	allow_decision: boolean?,
	-- The catalog is still on its way (a device's first look).
	loading: (() -> boolean)?,
	label: Label?,
	-- The panel's width where the surface is narrower than the composer's 300.
	panel_width: number?,
	placement: { side: string?, align: string?, offset: number? }?,
	tone: Tone?,
	bottom_up: boolean?,
}

-- Its words: a locale's, read where they show (a language switched shows at
-- once), or a plain string's.
local function words(v: string | Message): string
	return if type(v) == "string" then v else v:get()
end

local function spelling(value: string?): string?
	if value == nil or value == "" then
		return nil
	end
	return value
end

return ui.component(function(props: Props): Node
	local function stored(): string?
		return spelling(props.model())
	end
	local function stored_effort(): string?
		return if props.effort then props.effort() else nil
	end
	local chosen = ui.use_state(stored())
	local level = ui.use_state(stored_effort())
	-- What the storage said last: followed when it changes (a write landing, a
	-- bot bound elsewhere), and not while a pick is on its way to it.
	local seen = ui.use_state(stored())
	ui.effect(function()
		local want = stored()
		if want == seen:peek() and stored_effort() == level:peek() then
			return
		end
		seen:set(want)
		chosen:set(want)
		level:set(stored_effort())
	end)
	local resets = props.reset
	local at = ui.use_state(if resets then resets:get() else 0)
	ui.effect(function()
		local now = if resets then (resets :: State<number>):get() else 0
		if now == at:peek() then
			return
		end
		at:set(now)
		chosen:set(stored())
		level:set(stored_effort())
	end)
	local function revert()
		chosen:set(stored())
		level:set(stored_effort())
	end
	-- The level of `wanted` a model declares (nil where it declares none: a
	-- level it has not is let go, as the engine would refuse it).
	local function kept(value: string, wanted: string?): string?
		if wanted == nil then
			return nil
		end
		for _, m in props.models() do
			if m.value == value then
				for _, l in m.efforts or {} do
					if l.value == wanted then
						return wanted
					end
				end
				return nil
			end
		end
		-- (A model this catalog doesn't list: the engine has the last word.)
		return wanted
	end
	local function write(value: string, effort: string?)
		chosen:set(spelling(value))
		level:set(effort)
		if props.on_write then
			props.on_write(value, effort, revert)
		end
	end
	-- What the chip says with no model: the surface's own words; and a model
	-- this catalog can't name, by its own id.
	local function named(): string?
		local v = chosen:get()
		if v == nil then
			return words(props.none)
		end
		return string.match(v, "^[^/]+/(.+)$") or v
	end
	local picker = ModelPicker {
		model = chosen,
		effort = level,
		harnesses = props.harnesses,
		models = props.models,
		allowStandard = props.allowStandard,
		allowDecision = props.allowDecision,
		allow_standard = props.allow_standard,
		allow_decision = props.allow_decision,
		loading = props.loading,
		model_label = named,
		label = props.label,
		tone = props.tone,
		placement = props.placement,
		bottom_up = props.bottom_up,
		panel_width = props.panel_width,
		-- (A pick is this control's write: the panel closes on it, as a menu's
		-- choice does. What is left to do is done on the row.)
		keep_open = false,
		-- (A setting keeps the level the person picked: the model's own shows
		-- while none is, and is never written back as one.)
		pin_effort = false,
		on_pick = function(value: string)
			write(value, kept(value, level:peek()))
		end,
		on_effort = function(now: string)
			local v = chosen:peek()
			if v == nil then
				return
			end
			write(v, now)
		end,
		clear = if props.on_clear
			then {
				label = if props.clear_label then props.clear_label else props.none,
				id = if props.id then `{props.id}-clear` else nil,
				on_click = function()
					local clear = props.on_clear :: (revert: (() -> ())?) -> ()
					ui.batch(function()
						chosen:set(nil)
						level:set(nil)
					end)
					clear(revert)
				end,
			}
			else nil,
	}
	if props.id == nil then
		return picker
	end
	return ui.div {
		id = props.id,
		shrink = 0,
		picker,
	}
end)

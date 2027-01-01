-- The device's shared **bot default**, as the app reads it
-- (`GetBotModelDefault`, crates/engine/src/rpc/bot_model_default.rs, issue #85,
-- ADR 0026): what a bot whose own binding pins no model runs in its own
-- conversation.
--
--   models.bot_default      the binding that default runs; nil when the person
--                           set none (the agent's own default decides)
--   models.load_default()   read it (the page's first look, and after a write)
--   models.set_bot_default(binding?)  a promise of the default now (nil clears
--                           it, back to the agent's own default)
--   models.decision_model / models.title_model / models.browser_decision_model
--                           the device-wide common Decision Model / Title Model
--                           and the opt-in Browser Decision Model fast loop;
--                           nil when unset (fallbacks / manual browser verbs
--                           decide)
--   models.load_decision_model() / models.load_title_model() /
--   models.load_browser_decision_model()
--                           read one (the page's first look, and after a write)
--   models.set_decision_model(binding?) / models.set_title_model(binding?) /
--   models.set_browser_decision_model(binding?)
--                           a promise of that value now (nil clears it)
--
-- The Model catalog this store also held is gone (issue #475): a subbot, a
-- workflow role and a bot each name their own harness, model and effort
-- directly, so a named set of catalog entries was a second name for what those
-- rows already hold. Writing this setting is the same call the settings bot
-- makes over IPC, so this store holds no rule of its own: the engine decides.

local M = {}

-- A binding as the engine keeps one: the agent, and the model and effort when
-- the person pinned them.
export type Binding = { harness: string, model: string?, reasoning: string? }

-- The device's shared bot default (issue #85): what a bot whose own binding
-- pins no model runs in its conversation. nil: the agent's own default does.
M.bot_default = ui.shared("models.bot_default", nil :: Binding?)

-- The device-wide common Decision Model and Title Model (Settings → Bot): one
-- binding for every bot, nil when unset so legacy per-bot values and the
-- existing fallbacks decide.
M.decision_model = ui.shared("models.decision_model", nil :: Binding?)
M.title_model = ui.shared("models.title_model", nil :: Binding?)
-- Off (nil) keeps the built-in browser on its manual verbs only.
M.browser_decision_model = ui.shared("models.browser_decision_model", nil :: Binding?)

-- The engine's binding row as the app keeps one (a binding, or nothing).
local function binding(row: any): Binding?
	if type(row) ~= "table" or type(row.harness) ~= "string" or row.harness == "" then
		return nil
	end
	return {
		harness = row.harness,
		model = if type(row.model) == "string" and row.model ~= "" then row.model else nil,
		reasoning = if type(row.reasoning) == "string" and row.reasoning ~= "" then row.reasoning else nil,
	}
end

-- The shared bot default, read again (the page's first look, and after a
-- write). A host without the action keeps what it has.
function M.load_default(device: string?)
	local ok, promise = pcall(ui.call, "models.bot_default", {
		targetDeviceId = if device ~= nil and device ~= "" then device else nil,
	})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		M.bot_default:set(binding(answer))
	end, function() end)
end

-- Set the shared bot default (nil clears it: back to the agent's own default).
-- The engine checks the agent, model and effort exactly as it checks a bot's
-- own binding, and refuses the rest by name.
function M.set_bot_default(b: Binding?, device: string?): any
	return ui.call("models.set_bot_default", {
		harness = if b then b.harness else nil,
		model = if b then b.model else nil,
		reasoning = if b then b.reasoning else nil,
		targetDeviceId = if device ~= nil and device ~= "" then device else nil,
	})
end

local function load_common(action: string, into: State<Binding?>, device: string?)
	local ok, promise = pcall(ui.call, action, {
		targetDeviceId = if device ~= nil and device ~= "" then device else nil,
	})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		into:set(binding(answer))
	end, function() end)
end

-- Read the common Decision Model again (the page's first look, after a write).
function M.load_decision_model(device: string?)
	load_common("models.decision_model", M.decision_model, device)
end

-- Read the common Title Model again.
function M.load_title_model(device: string?)
	load_common("models.title_model", M.title_model, device)
end

-- Read the Browser Decision Model again (nil: Off).
function M.load_browser_decision_model(device: string?)
	load_common("models.browser_decision_model", M.browser_decision_model, device)
end

local function set_common(action: string, b: Binding?, device: string?): any
	return ui.call(action, {
		clear = if b == nil then "true" else nil,
		harness = if b then b.harness else nil,
		model = if b then b.model else nil,
		reasoning = if b then b.reasoning else nil,
		targetDeviceId = if device ~= nil and device ~= "" then device else nil,
	})
end

-- Set the common Decision Model (nil clears it: back to the legacy per-bot
-- value and the stage's decision-role/reviewer resolution).
function M.set_decision_model(b: Binding?, device: string?): any
	return set_common("models.set_decision_model", b, device)
end

-- Set the common Title Model (nil clears it: back to the legacy per-bot value,
-- the device's Thread naming setting and Auto).
function M.set_title_model(b: Binding?, device: string?): any
	return set_common("models.set_title_model", b, device)
end

-- Set the Browser Decision Model (nil clears it: Off, manual browser verbs
-- only).
function M.set_browser_decision_model(b: Binding?, device: string?): any
	return set_common("models.set_browser_decision_model", b, device)
end

return M

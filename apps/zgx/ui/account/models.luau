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
function M.load_default()
	local ok, promise = pcall(ui.call, "models.bot_default", {})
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
function M.set_bot_default(b: Binding?): any
	return ui.call("models.set_bot_default", {
		harness = if b then b.harness else nil,
		model = if b then b.model else nil,
		reasoning = if b then b.reasoning else nil,
	})
end

return M

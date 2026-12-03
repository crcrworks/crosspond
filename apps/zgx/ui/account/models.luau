-- The model registry as the app reads it (`ListModelRegistry`,
-- crates/engine/src/rpc/model_registry.rs, ADR 0021, ADR 0046): the device's
-- **model catalog**. An entry is a name in the person's words
-- (`implementation`, `review`, `japanese`) plus the agent, model and effort it
-- means; shared entries (no bot) are every bot's, and a bot's own wins over a
-- shared one with the same name. A subbot's model configuration picks from
-- here; an entry no longer names what a thread runs (issue #243).
--
--   models.now:get()        { state = "looking" | "ready" | "failed", entries }
--   models.load()           read them again (the page's first look, and after
--                           a write)
--   models.bot_default      the device's shared **bot default** (issue #85):
--                           the binding an unpinned bot's own conversation
--                           runs; nil when the person set none (the agent's
--                           own default decides)
--   models.load_default()   read it (the pages' first look, and after a write)
--   models.set_bot_default(binding?)  a promise of the default now (nil clears
--                           it, back to the agent's own default)
--   models.set(entry)       a promise of the stored entry (the engine checks
--                           the agent, model and effort, and refuses the rest
--                           by name)
--   models.remove(entry, bot)  a promise of the entry that went (`entry`: an
--                           id or a label; `bot`: whose scope, none for shared)
--
-- Writing is the same call a bot makes with its `register_model` tool, so this
-- store holds no rule of its own: the engine is the one that decides.
--
-- An entry: `{ id, label, bot?, harness, model?, reasoning? }` (`bot`: whose
-- own arrangement it is; nil, a shared one).

local M = {}

export type Entry = {
	id: string,
	label: string,
	bot: string?,
	harness: string,
	model: string?,
	reasoning: string?,
}

export type Now = { state: string, entries: { Entry } }

-- A binding as the engine keeps one: the agent, and the model and effort when
-- the person pinned them.
export type Binding = { harness: string, model: string?, reasoning: string? }

M.now = ui.shared("models.registry", { state = "looking", entries = {} } :: Now)

-- The device's shared bot default (issue #85): what a bot whose own binding
-- pins no model runs in its conversation. nil: the agent's own default does.
M.bot_default = ui.shared("models.bot_default", nil :: Binding?)

-- The engine's row as this store keeps it (`botId` in, `bot` out).
local function entry(row: any): Entry
	return {
		id = if type(row.id) == "string" then row.id else "",
		label = if type(row.label) == "string" then row.label else "",
		bot = if type(row.botId) == "string" and row.botId ~= "" then row.botId else nil,
		harness = if type(row.harness) == "string" then row.harness else "",
		model = if type(row.model) == "string" and row.model ~= "" then row.model else nil,
		reasoning = if type(row.reasoning) == "string" and row.reasoning ~= "" then row.reasoning else nil,
	}
end

function M.load()
	-- (A host without the action — a fixture's, a test's — keeps what it has
	-- rather than the page failing.)
	local ok, promise = pcall(ui.call, "models.list", {})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local entries: { Entry } = {}
		if type(answer) == "table" and type(answer.entries) == "table" then
			for _, row in answer.entries do
				table.insert(entries, entry(row))
			end
		end
		M.now:set({ state = "ready", entries = entries })
	end, function()
		M.now:set({ state = "failed", entries = M.now:peek().entries })
	end)
end

-- One entry as a person reads it: its agent and model, and its effort when it
-- pins one. (`agent` is the agent's id as the catalog names it.)
function M.describe(e: Entry): string
	local model = e.model
	if model == nil then
		return `{e.harness} · agent default`
	end
	if e.reasoning then
		return `{model} · {e.reasoning}`
	end
	return model
end

-- Write an entry: `{ id?, label, bot?, harness, model?, reasoning? }`. The
-- promise rejects with the engine's words when it refuses (an agent this
-- device does not run, a model or effort that agent does not declare).
function M.set(write: { id: string?, label: string, bot: string?, harness: string, model: string?, reasoning: string? }): any
	return ui.call("models.set", {
		id = write.id,
		label = write.label,
		botId = write.bot,
		harness = write.harness,
		model = write.model,
		reasoning = write.reasoning,
	})
end

function M.remove(entry: string, bot: string?): any
	return ui.call("models.remove", { entry = entry, bot = bot })
end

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
-- write). A host without the action keeps what it has, as the registry does.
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

-- (A fixture's: the entries it was given, and no engine behind them.)
function M.seed(entries: { Entry })
	M.now:set({ state = "ready", entries = entries })
end

return M

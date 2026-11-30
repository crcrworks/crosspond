-- The model registry as the app reads it (`ListModelRegistry`,
-- crates/engine/src/rpc/model_registry.rs, ADR 0021): the purpose labels a
-- bot's threads may be started on. An entry is a label in the person's words
-- (`implementation`, `review`, `japanese`) plus the agent, model and effort it
-- means; shared entries (no bot) are every bot's, and a bot's own wins over a
-- shared one with the same label.
--
-- One label is reserved: `default` (issue #78) is the fallback a bot's threads
-- run when a spawn names no purpose, or names one nothing answers. It is an
-- entry like the others — the bot's own default wins over the shared one, and
-- the engine checks what it names — but it is not a purpose, so the pages show
-- it on its own rather than in the label list.
--
--   models.now:get()        { state = "looking" | "ready" | "failed", entries }
--   models.load()           read them again (the page's first look, and after
--                           a write)
--   models.of_bot(bot)      what that bot may start a thread on: shared entries
--                           and its own, by label
--   models.purposes_of_bot(bot)  the same, without the default
--   models.default_of(bot)  the default that answers it: `{ entry, scope }`,
--                           `scope` being "bot" (its own) or "shared"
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
-- own arrangement it is; nil, a shared preset).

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

M.now = ui.shared("models.registry", { state = "looking", entries = {} } :: Now)

-- The reserved label of the fallback entry (issue #78).
M.DEFAULT = "default"

-- Whether an entry is the scope's default rather than a purpose (the engine
-- stores it in this one spelling, however it was typed).
function M.is_default(e: Entry): boolean
	return string.lower(e.label) == M.DEFAULT
end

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

-- What `bot` may start a thread on: every shared entry and its own, by label
-- (a bot's own wins, as the engine resolves it).
function M.of_bot(bot: string?): { Entry }
	if bot == nil or bot == "" then
		return {}
	end
	local out: { Entry } = {}
	for _, e in M.now:get().entries do
		if e.bot == nil then
			table.insert(out, e)
		end
	end
	for _, e in M.now:get().entries do
		if e.bot == bot then
			table.insert(out, e)
		end
	end
	return out
end

-- The purpose labels `bot` may start a thread on: every shared entry and its
-- own, by label (a bot's own wins, as the engine resolves it), without the
-- default — that has its own row on both pages.
function M.purposes_of_bot(bot: string?): { Entry }
	local out: { Entry } = {}
	for _, e in M.of_bot(bot) do
		if not M.is_default(e) then
			table.insert(out, e)
		end
	end
	return out
end

-- The shared default entry (every bot's, unless the bot has one of its own),
-- nil when none is set.
function M.shared_default(): Entry?
	for _, e in M.now:get().entries do
		if e.bot == nil and M.is_default(e) then
			return e
		end
	end
	return nil
end

-- The default entry `bot`'s threads fall back to: the bot's own first, then the
-- shared one — the order the engine resolves a spawn in. `scope` says which it
-- was, so a page can tell an override from an inheritance; nil when the person
-- set neither, which leaves a thread on the bot's binding.
function M.default_of(bot: string?): { entry: Entry, scope: string }?
	if bot == nil or bot == "" then
		return nil
	end
	for _, e in M.now:get().entries do
		if e.bot == bot and M.is_default(e) then
			return { entry = e, scope = "bot" }
		end
	end
	local shared = M.shared_default()
	if shared then
		return { entry = shared, scope = "shared" }
	end
	return nil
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

-- (A fixture's: the entries it was given, and no engine behind them.)
function M.seed(entries: { Entry })
	M.now:set({ state = "ready", entries = entries })
end

return M

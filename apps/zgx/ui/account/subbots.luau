--!strict
-- Subbots (ADR 0046, issue #241): the identities a bot's threads run as, and
-- which one fills each workflow role.
--
-- A subbot is an account-level entity like a bot — its row lives in the
-- workspace and syncs with it — with one difference the pages keep saying: it
-- never talks to the person. It acts in threads, as `implementer`, `reviewer`,
-- or under a name of its own, and the bot whose work it does stays the ceiling
-- (its skills and MCP servers are clamped to the bot's at every run).
--
--   subbots.now:get()            { state = "looking" | "ready" | "failed", rows }
--   subbots.load()               read them again (the pages' first look, and
--                                after a write)
--   subbots.load_bot(bot)        read the rows `bot` may run, its `worker`
--                                first (the bot's own pane, #316)
--   subbots.bot_request(bot)     that listing as one call (a fixture may stand
--                                in for it, as it does for `roles_request`)
--   subbots.worker(bot)          that bot's `worker` row, nil before it is read
--   subbots.of_bot(bot)          the rows `bot` may run: its own, then the
--                                shared ones — the `worker` is not among them,
--                                since every bot already has it
--   subbots.sections(bot)        the roles `bot`'s workflow templates name,
--                                grouped by template (`{ id, title, bundled,
--                                roles }`, #310): one section per template the
--                                bot carries, bundled `development` first
--   subbots.bound(bot, role, template?)  the subbot bound at one level: that
--                                template's own binding, or (no template) the
--                                bot-wide fallback; nil when that level is
--                                unassigned, so the level above answers
--   subbots.bindings(bot)        the bot's rows as it keeps them, each with
--                                the template it answers for (nil: every one)
--   subbots.roles_request(bot, chat)  the templates' answer, as one call (a
--                                fixture may stand in for it)
--   subbots.load_roles(bot, chat)  read what its templates declare (the pane's
--                                first look; `chat` is the bot's conversation,
--                                where its own templates live)
--   subbots.set_role(bot, role, subbot?, template?)  a promise of the bot's row
--                                (naming nobody clears that level: the level
--                                above answers, the worker last)
--   subbots.create/configure/done  a promise of the row written
--   subbots.describe(s)          its model in the picker's spelling
--
-- Everything is written through the engine's own calls (`CreateSubbot`,
-- `ConfigureSubbot`, `SetSubbotDone`, `SetBotRole`), which is also what the
-- settings bot uses over IPC/MCP: nothing here is UI-only, and a refusal's
-- words (a name already taken, a subbot this bot may not run) are the engine's,
-- never this store's.
--
-- A row: `{ id, name, scope, owner?, device, home?, model, memory, readOnly,
-- done, worker }`. `scope` is "own" (one bot's) or "shared" (every bot's);
-- `model` is `{ inherit, harness?, model?, reasoning? }` — `inherit` meaning the
-- parent bot's model, which is what a subbot follows unless told otherwise;
-- `memory` is "inherit" (the bot's memory), "own" (a memory of its own) or
-- "off"; `readOnly` clamps every run of it to read-only, whatever the chat row
-- says.

local sessions = require("@account/sessions")

local M = {}

export type Model = {
	inherit: boolean,
	harness: string?,
	model: string?,
	reasoning: string?,
}

export type Subbot = {
	id: string,
	name: string,
	scope: string,
	owner: string?,
	device: string,
	home: string?,
	model: Model,
	memory: string,
	readOnly: boolean,
	done: boolean,
	worker: boolean,
}

export type Now = { state: string, rows: { Subbot } }

M.now = ui.shared("subbots.registry", { state = "looking", rows = {} } :: Now)

-- The roles each bot's workflow templates declare, grouped by template (issue
-- #310): one section per workflow the bot carries — the bundled `development`
-- first, then its own YAML — each with the roles that template's contracts
-- name. Read once while a pane shows them (`bots.roles`).
export type RoleSection = { id: string, title: string, bundled: boolean, roles: { string } }
M.role_sections = ui.shared("subbots.role_sections", {} :: { [string]: { RoleSection } })

-- The roles the bundled `development` workflow names: what a bot's pane shows
-- while its templates have not been read yet, so the rows are there at once.
M.BUNDLED_ROLES = { "implementer", "reviewer" }

-- The section the bundled `development` makes before a bot's templates are read.
local function bundled_sections(): { RoleSection }
	return { { id = "development", title = "Development", bundled = true, roles = M.BUNDLED_ROLES } }
end

-- The memory policies a subbot may hold, in the order the pages offer them.
M.MEMORIES = { "inherit", "own", "off" }

-- The sections to show for `bot`: what its templates declare, or the bundled
-- one before they are read.
function M.sections(bot: string?): { RoleSection }
	local known = if bot then M.role_sections:get()[bot] else nil
	if known ~= nil and #known > 0 then
		return known
	end
	return bundled_sections()
end

-- Whether a row is a bot's implicit `worker` (a row only exists once somebody
-- configured it; the identity is every bot's either way).
function M.is_worker(s: Subbot): boolean
	return s.worker
end

local function model_of(row: any): Model
	local m = if type(row.model) == "table" then row.model else {}
	local binding = if type(m.binding) == "table" then m.binding else {}
	return {
		inherit = m.inheritParent ~= false,
		harness = if type(binding.harness) == "string" and binding.harness ~= "" then binding.harness else nil,
		model = if type(binding.model) == "string" and binding.model ~= "" then binding.model else nil,
		reasoning = if type(binding.reasoning) == "string" and binding.reasoning ~= "" then binding.reasoning else nil,
	}
end

-- The engine's row as this store keeps it (`ownerBotId` in, `owner` out).
local function subbot(row: any): Subbot
	local id = if type(row.id) == "string" then row.id else ""
	return {
		id = id,
		name = if type(row.name) == "string" then row.name else "",
		scope = if row.scope == "own" then "own" else "shared",
		owner = if type(row.ownerBotId) == "string" and row.ownerBotId ~= "" then row.ownerBotId else nil,
		device = if type(row.deviceId) == "string" then row.deviceId else "",
		home = if type(row.home) == "string" and row.home ~= "" then row.home else nil,
		model = model_of(row),
		memory = if type(row.memory) == "string" then row.memory else "inherit",
		readOnly = row.readOnly == true,
		done = type(row.doneAt) == "string",
		worker = string.sub(id, -#":worker") == ":worker",
	}
end

-- The engine's answer as this store's rows.
local function rows_of(answer: any): { Subbot }
	local rows: { Subbot } = {}
	if type(answer) == "table" and type(answer.subbots) == "table" then
		for _, row in answer.subbots do
			table.insert(rows, subbot(row))
		end
	end
	return rows
end

function M.load()
	-- (A host without the action — a fixture's, a test's — keeps what it has
	-- rather than the page failing.)
	local ok, promise = pcall(ui.call, "subbots.list", {})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local rows = rows_of(answer)
		M.now:set({ state = "ready", rows = rows })
		M.publish_names(rows)
	end, function()
		M.now:set({ state = "failed", rows = M.now:peek().rows })
	end)
end

-- Read the rows once, unless they are already here: a transcript asks for
-- them as it mounts (a thread that runs as a subbot names it over its words,
-- issue #385), and a page that seeded its own rows must not be read over.
function M.ensure()
	if M.now:peek().state == "looking" then
		M.load()
	end
end

-- What a transcript names a subbot by, handed to the sessions store (issue
-- #385): a thread that runs as a subbot says so over its words, and the
-- transcript's speaker comes from there. (The store keeps only id and name:
-- nothing else of a subbot belongs in a transcript.)
function M.publish_names(rows: { Subbot })
	local names: { [string]: sessions.SubbotName } = {}
	for _, s in rows do
		names[s.id] = { id = s.id, name = s.name }
	end
	sessions.subbots(names)
end

-- The rows one bot may run, its `worker` first (`subbots.list {bot}`, issue
-- #316): the account's list holds no worker, so a bot's own pane reads its
-- worker here. Kept per bot, apart from the account's rows.
M.bot_now = ui.shared("subbots.bot_registry", {} :: { [string]: Now })

-- One bot's listing, as one call: a module function rather than a bare
-- `ui.call` so a fixture or a test can stand in for the engine's answer — the
-- same seam `roles_request` is (an app's `ui.actions` handler cannot answer
-- with a value; a function can).
function M.bot_request(bot: string): any
	return ui.call("subbots.list", { bot = bot })
end

-- Read the rows `bot` may run — its `worker` first. The pane's first look, and
-- what follows a write to its worker.
function M.load_bot(bot: string?)
	if bot == nil or bot == "" then
		return
	end
	local ok, promise = pcall(M.bot_request, bot)
	if not ok then
		return
	end
	promise:after(function(answer: any)
		M.bot_now:set_key({ bot }, { state = "ready", rows = rows_of(answer) })
	end, function() end)
end

-- A bot's `worker`: the row its own listing answers with, or — where a fixture
-- seeded the account's rows — the row seeded there.
function M.worker(bot: string?): Subbot?
	if bot == nil or bot == "" then
		return nil
	end
	-- (The bot's listing is kept as the account's is — `{ state, rows }` — so the
	-- rows are the record's, not its fields: reading the record itself finds no
	-- row, and a worker configured in its pane would never show (#371).)
	local found = M.bot_now:get()[bot]
	for _, s in (if found then found.rows else {}) do
		if s.worker then
			return s
		end
	end
	for _, s in M.now:get().rows do
		if s.worker and s.owner == bot then
			return s
		end
	end
	return nil
end

-- One subbot by id (nil when this device does not know it).
function M.get(id: string?): Subbot?
	if id == nil then
		return nil
	end
	for _, s in M.now:get().rows do
		if s.id == id then
			return s
		end
	end
	return nil
end

-- The subbots `bot` may run: its own first, then the shared ones, by name —
-- the order the engine resolves them in. A retired one is left out of the
-- pickers (it starts no run), but stays in the list, where a person restores
-- it.
function M.of_bot(bot: string?): { Subbot }
	if bot == nil or bot == "" then
		return {}
	end
	local own: { Subbot } = {}
	local shared: { Subbot } = {}
	for _, s in M.now:get().rows do
		if not s.worker and not s.done then
			if s.scope == "own" and s.owner == bot then
				table.insert(own, s)
			elseif s.scope == "shared" then
				table.insert(shared, s)
			end
		end
	end
	for _, s in shared do
		table.insert(own, s)
	end
	return own
end

-- The named subbot `bot` may run, by name or id (the `worker` answers to its
-- own name too): what a bound id resolves to for a page's words.
function M.named(bot: string?, value: string?): Subbot?
	if value == nil or value == "" then
		return nil
	end
	for _, s in M.of_bot(bot) do
		if s.id == value or s.name == value then
			return s
		end
	end
	return nil
end

local function bot_row(bot: string?): sessions.Bot?
	if bot == nil or bot == "" then
		return nil
	end
	for _, b in sessions.bots:get() do
		if b.id == bot then
			return b
		end
	end
	return nil
end

-- The template a binding answers for: its id, or nil for the bot-wide fallback
-- (a row written before templates existed, or one that names every workflow).
local function template_of(binding: any): string?
	local template = binding.template
	if type(template) == "string" and template ~= "" then
		return template
	end
	return nil
end

local function same_template(bound: string?, asked: string?): boolean
	if bound == nil or asked == nil then
		return bound == nil and asked == nil
	end
	return string.lower(bound) == string.lower(asked)
end

-- The subbot bound at one level for `bot`, as its row keeps the binding: an id,
-- nil when that level is unassigned (the level above answers, the worker last).
-- `template` names the workflow's own binding; nil is the bot-wide fallback
-- every template without one runs. The `worker` is said as unassigned — naming
-- it is the same choice, and the pages show one of them.
function M.bound(bot: string?, role: string, template: string?): string?
	local row = bot_row(bot)
	if row == nil or type(row.roles) ~= "table" then
		return nil
	end
	for _, binding in row.roles do
		if type(binding.role) == "string"
			and string.lower(binding.role) == string.lower(role)
			and same_template(template_of(binding), template) then
			local id = binding.subbotId
			if type(id) == "string" and id ~= "" and string.sub(id, -#":worker") ~= ":worker" then
				return id
			end
			return nil
		end
	end
	return nil
end

-- The bot's bindings as its row keeps them, each with the template it answers
-- for (nil: every workflow) — what a pane reads to show the levels beside the
-- templates' own sections, and the bindings no template names any more.
function M.bindings(bot: string?): { { role: string, subbotId: string, template: string? } }
	local row = bot_row(bot)
	local out: { { role: string, subbotId: string, template: string? } } = {}
	if row == nil or type(row.roles) ~= "table" then
		return out
	end
	for _, binding in row.roles do
		if type(binding.role) == "string" and binding.role ~= "" then
			table.insert(out, {
				role = binding.role,
				subbotId = if type(binding.subbotId) == "string" then binding.subbotId else "",
				template = template_of(binding),
			})
		end
	end
	return out
end

-- The templates' answer, as one call: a module function rather than a bare
-- `ui.call` so a fixture or a test can stand in for the engine's fold (an app's
-- `ui.actions` handler cannot answer with a value; a function can).
function M.roles_request(bot: string?, chat: string?): any
	return ui.call("bots.roles", { bot = bot, chat = chat })
end

-- Read the roles `bot`'s workflow templates name, grouped by template: the
-- bundled `development` template plus whatever its home's `workflows/*.yaml`
-- declares (`chat` is the bot's conversation — where the engine reads its home
-- from).
function M.load_roles(bot: string?, chat: string?)
	if bot == nil or bot == "" then
		return
	end
	local ok, promise = pcall(M.roles_request, bot, chat)
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local sections: { RoleSection } = {}
		for _, entry in (if type(answer) == "table" and type(answer.sections) == "table" then answer.sections else {}) do
			if type(entry) == "table" and type(entry.id) == "string" and entry.id ~= "" then
				local roles: { string } = {}
				for _, role in (if type(entry.roles) == "table" then entry.roles else {}) do
					if type(role) == "string" and role ~= "" then
						table.insert(roles, role)
					end
				end
				if #roles > 0 then
					table.insert(sections, {
						id = entry.id,
						title = if type(entry.title) == "string" then entry.title else "",
						bundled = entry.bundled == true,
						roles = roles,
					})
				end
			end
		end
		if #sections > 0 then
			M.role_sections:set_key({ bot }, sections)
		end
	end, function() end)
end

-- Write one role's subbot at one level (`SetBotRole`): `template` scopes it to
-- that workflow, nil writes the bot-wide fallback. The promise is the bot's row,
-- and WatchBots brings it back to `sessions.bots`, so every surface reading the
-- binding shows the new value. `subbot` nil (or the `worker`) clears that level.
function M.set_role(bot: string, role: string, subbot_id: string?, template: string?): any
	local value = subbot_id
	if value and string.sub(value, -#":worker") == ":worker" then
		value = nil
	end
	return ui.call("bots.set_role", { bot = bot, role = role, subbot = value, template = template })
end

-- Make a subbot: `{ name, scope ("own" | "shared"), bot? (its owner), model?,
-- memory?, readOnly? }`. The id is the host's to mint; the engine refuses a
-- name already taken by name.
function M.create(write: { name: string, scope: string, bot: string?, model: Model?, memory: string?, readOnly: boolean? }): any
	local model = write.model
	return ui.call("subbots.create", {
		name = write.name,
		scope = write.scope,
		bot = write.bot,
		modelInherit = if model then (if model.inherit then "true" else "false") else nil,
		harness = if model then model.harness else nil,
		model = if model then model.model else nil,
		reasoning = if model then model.reasoning else nil,
		memory = write.memory,
		readOnly = if write.readOnly then "true" else nil,
	})
end

-- Change one field or several (`ConfigureSubbot`): each is applied only when
-- named, so a page that edits one row does not undo another's.
function M.configure(id: string, write: {
	name: string?,
	model: Model?,
	memory: string?,
	readOnly: boolean?,
}): any
	local model = write.model
	return ui.call("subbots.configure", {
		subbot = id,
		name = write.name,
		modelInherit = if model then (if model.inherit then "true" else "false") else nil,
		harness = if model then model.harness else nil,
		model = if model then model.model else nil,
		reasoning = if model then model.reasoning else nil,
		memory = write.memory,
		readOnly = if write.readOnly == nil then nil else (if write.readOnly then "true" else "false"),
	})
end

-- Retire a subbot, or bring it back (`SetSubbotDone`). A done subbot is kept —
-- its row, home and memory stay readable — and starts no run.
function M.done(id: string, done: boolean): any
	return ui.call("subbots.done", { subbot = id, done = if done then "true" else "false" })
end

-- A subbot's model as a person reads it: the parent bot's, or its own in the
-- composer's spelling.
function M.describe(s: Subbot): string
	if s.model.inherit then
		local owner = s.owner
		local row = if owner then bot_row(owner) else nil
		if row == nil then
			return ui.t("settings.subbots.model.inherited_shared"):get()
		end
		return ui.t("settings.subbots.model.inherited", { bot = row.name }):get()
	end
	local model = s.model.model
	if model == nil then
		return if s.model.harness then `{s.model.harness} · {ui.t("settings.subbots.model.agent_default"):get()}` else ""
	end
	local value = if s.model.harness then `{s.model.harness}/{model}` else model
	return if s.model.reasoning then `{value} · {s.model.reasoning}` else value
end

-- Who a row belongs to, in words: every bot's, or the bot it answers for.
function M.scope_label(s: Subbot): string
	if s.scope ~= "own" then
		return ui.t("settings.subbots.scope.everyone"):get()
	end
	local owner = s.owner
	if owner == nil then
		return ui.t("settings.subbots.scope.one_bot"):get()
	end
	local row = bot_row(owner)
	return if row then row.name else owner
end

-- (A fixture's: the rows it was given, and no engine behind them.)
function M.seed(rows: { Subbot })
	M.now:set({ state = "ready", rows = rows })
	M.publish_names(rows)
end

return M

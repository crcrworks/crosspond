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
--   subbots.role_list:get()      the account's workflow-role bindings (issue
--                                #365): one row per role any template names,
--                                `{ role, subbot, templates }` — one answer per
--                                role, which every bot's workflows run
--   subbots.roles               that listing's state (`{ state }`)
--   subbots.roles_request()        the listing as one call (a fixture may stand
--                                in for it)
--   subbots.load_roles()          read it (the page's first look, and after a
--                                write)
--   subbots.set_role(role, subbot?)  a promise of the account's listing (naming
--                                nobody clears the role: every bot's worker
--                                answers)
--   subbots.pickable()           the subbots a role may pick: every bot's own
--                                and the shared ones, retired ones left out
--   subbots.create/configure/done  a promise of the row written
--   subbots.describe(s)          its model in the picker's spelling
--
-- Everything is written through the engine's own calls (`CreateSubbot`,
-- `ConfigureSubbot`, `SetSubbotDone`, `SetRoleBinding`), which is also what the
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

-- The account's workflow-role bindings (ADR 0046 §5, issues #241 and #365):
-- one row per role any bot's templates name, each with the subbot bound to it
-- (`subbotId` absent when unbound) and the templates that ask for it — plus a
-- binding whose workflow went away, so it can be cleared. One answer per role,
-- which every bot's workflows run; an unbound role runs each bot's `worker`.
export type RoleRow = {
	role: string,
	subbot: string?,
	templates: { string },
}

export type Roles = { state: string }

-- (The bundled `development`'s roles until the account's listing is read, so the
-- page's rows are there at once — and they are the rows a first read replaces.)
local bundled: { RoleRow } = {}
for _, role in { "implementer", "reviewer" } do
	table.insert(bundled, { role = role, templates = { "development" } })
end

M.roles = ui.shared("subbots.roles", { state = "looking" } :: Roles)

-- The rows themselves, as a list, so the page can `ui.each` them (a `ui.each`
-- takes the list's own state, not a record's field).
M.role_list = ui.shared("subbots.role_list", bundled :: { RoleRow })

-- The memory policies a subbot may hold, in the order the pages offer them.
M.MEMORIES = { "inherit", "own", "off" }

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

-- Every subbot this profile may pick for a workflow role — the account's, so
-- not scoped to one bot: its own rows and the shared ones, retired ones left
-- out (they start no run), by scope then name.
function M.pickable(): { Subbot }
	local own: { Subbot } = {}
	local shared: { Subbot } = {}
	for _, s in M.now:get().rows do
		if not s.worker and not s.done then
			if s.scope == "own" then
				table.insert(own, s)
			else
				table.insert(shared, s)
			end
		end
	end
	table.sort(own, function(a: Subbot, b: Subbot): boolean
		return if a.name == b.name then a.id < b.id else a.name < b.name
	end)
	table.sort(shared, function(a: Subbot, b: Subbot): boolean
		return if a.name == b.name then a.id < b.id else a.name < b.name
	end)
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

-- The account's role listing, as one call: a module function rather than a bare
-- `ui.call` so a fixture or a test can stand in for the engine's answer (an
-- app's `ui.actions` handler cannot answer with a value; a function can).
function M.roles_request(): any
	return ui.call("roles.list", {})
end

-- Read the account's workflow-role listing: every role a template names, the
-- subbot bound to it, and the templates that ask for it.
function M.load_roles()
	local ok, promise = pcall(M.roles_request)
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local rows: { RoleRow } = {}
		if type(answer) == "table" and type(answer.roles) == "table" then
			for _, row in answer.roles do
				if type(row) == "table" and type(row.role) == "string" and row.role ~= "" then
					local templates: { string } = {}
					for _, id in (if type(row.templates) == "table" then row.templates else {}) do
						if type(id) == "string" and id ~= "" then
							table.insert(templates, id)
						end
					end
					table.insert(rows, {
						role = row.role,
						subbot = if type(row.subbotId) == "string" and row.subbotId ~= "" then row.subbotId else nil,
						templates = templates,
					})
				end
			end
		end
		M.role_list:set(rows)
		M.roles:set({ state = "ready" })
	end, function()
		M.roles:set({ state = "failed" })
	end)
end

-- Bind one workflow role to a subbot (`SetRoleBinding`), or clear it with nil
-- so every bot's own `worker` answers. The binding is the account's, so this
-- takes no bot: a role is the same job whichever bot's workflow runs it.
function M.set_role(role: string, subbot_id: string?): any
	local value = subbot_id
	if value and string.sub(value, -#":worker") == ":worker" then
		value = nil
	end
	return ui.call("roles.set", { role = role, subbot = value })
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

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
--   subbots.of_bot(bot)          the rows `bot` may run: its own, then the
--                                shared ones — the `worker` is not among them,
--                                since every bot already has it
--   subbots.roles(bot)           the workflow roles `bot`'s templates name
--                                (`implementer`, `reviewer`, …), then any role
--                                its row binds but no template declares — so a
--                                binding whose template went away can be undone
--   subbots.bound(bot, role)     the subbot bound to that role, nil when the
--                                role is unassigned (and so falls back to the
--                                bot's `worker`)
--   subbots.role_names:get()[bot]  the declared roles, once read
--   subbots.role_templates:get()[bot][role]  the workflow templates that
--                                name that role (the bundled `development`
--                                first) — a role's row says where it comes
--                                from (issue #307); nil for a bot never read
--   subbots.templates_of(bot, role)  those templates, or the bundled ones
--                                before the engine answers, or none for a
--                                binding no template names any more
--   subbots.load_roles(bot, chat)  read what its templates declare (the pane's
--                                first look; `chat` is the bot's conversation,
--                                where its own templates live)
--   subbots.set_role(bot, role, subbot?)  a promise of the bot's row (naming
--                                nobody clears the binding: the worker
--                                answers, which is the same thing)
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

-- The roles each bot's workflow templates declare, by bot id (`bots.roles`,
-- read once while a pane or page shows them).
M.role_names = ui.shared("subbots.roles", {} :: { [string]: { string } })

-- Which templates name each role, by bot id then by the role's lowercase name
-- (`bots.roles` answers them beside the roles): the pane's rows say where a
-- role comes from, so a role of the bundled `development` and a role of a
-- bot's own YAML read apart (issue #307). A bot absent here has not been read:
-- before the engine answers, the bundled roles are the ones the pane shows.
M.role_templates = ui.shared("subbots.role_templates", {} :: { [string]: { [string]: { string } } })

-- The memory policies a subbot may hold, in the order the pages offer them.
M.MEMORIES = { "inherit", "own", "off" }

-- The roles the bundled `development` workflow names: what a bot's pane shows
-- while its templates have not been read yet, so the rows are there at once.
M.BUNDLED_ROLES = { "implementer", "reviewer" }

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

function M.load()
	-- (A host without the action — a fixture's, a test's — keeps what it has
	-- rather than the page failing.)
	local ok, promise = pcall(ui.call, "subbots.list", {})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local rows: { Subbot } = {}
		if type(answer) == "table" and type(answer.subbots) == "table" then
			for _, row in answer.subbots do
				table.insert(rows, subbot(row))
			end
		end
		M.now:set({ state = "ready", rows = rows })
	end, function()
		M.now:set({ state = "failed", rows = M.now:peek().rows })
	end)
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

-- The subbot bound to `role` for `bot`, as its row keeps the binding: an id,
-- nil when the role is unassigned. The `worker` is said as unassigned — naming
-- it is the same choice, and the pages show one of them.
function M.bound(bot: string?, role: string): string?
	local row = bot_row(bot)
	if row == nil or type(row.roles) ~= "table" then
		return nil
	end
	for _, binding in row.roles do
		if type(binding.role) == "string" and string.lower(binding.role) == string.lower(role) then
			local id = binding.subbotId
			if type(id) == "string" and id ~= "" and string.sub(id, -#":worker") ~= ":worker" then
				return id
			end
			return nil
		end
	end
	return nil
end

-- The workflow templates that name `role` for `bot`: what the engine last
-- answered, or — before it answers — the bundled ones, since those are the
-- rows a pane shows against `BUNDLED_ROLES`. A role its templates no longer
-- name reads as none, which is how a stale binding says so.
function M.templates_of(bot: string?, role: string): { string }
	local known = if bot then M.role_templates:get()[bot] else nil
	if known ~= nil then
		return known[string.lower(role)] or {}
	end
	for _, bundled in M.BUNDLED_ROLES do
		if string.lower(bundled) == string.lower(role) then
			return { "development" }
		end
	end
	return {}
end

-- The roles to show for `bot`: what its templates declare (or the bundled
-- ones, before they are read), then any role its row binds that no template
-- names any more — a stale binding a person can still clear.
function M.roles(bot: string?): { string }
	local out: { string } = {}
	local declared = if bot then M.role_names:get()[bot] else nil
	for _, role in declared or M.BUNDLED_ROLES do
		table.insert(out, role)
	end
	local row = bot_row(bot)
	if row and type(row.roles) == "table" then
		for _, binding in row.roles do
			local role = binding.role
			if type(role) == "string" and role ~= "" then
				local seen = false
				for _, known in out do
					if string.lower(known) == string.lower(role) then
						seen = true
					end
				end
				if not seen then
					table.insert(out, role)
				end
			end
		end
	end
	return out
end

-- Read the roles `bot`'s workflow templates name: the bundled `development`
-- template plus whatever its home's `workflows/*.yaml` declares (`chat` is the
-- bot's conversation — where the engine reads its home from).
function M.load_roles(bot: string?, chat: string?)
	if bot == nil or bot == "" then
		return
	end
	local ok, promise = pcall(ui.call, "bots.roles", { bot = bot, chat = chat })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local roles: { string } = {}
		local templates: { [string]: { string } } = {}
		for _, entry in (if type(answer) == "table" and type(answer.roles) == "table" then answer.roles else {}) do
			-- (An entry is its role and the templates that name it; a host that
			-- answers the roles alone still lists them, with no source to say.)
			local role = if type(entry) == "string" then entry else entry.role
			if type(role) == "string" and role ~= "" then
				table.insert(roles, role)
				local named: { string } = {}
				if type(entry) == "table" and type(entry.templates) == "table" then
					for _, id in entry.templates do
						if type(id) == "string" and id ~= "" then
							table.insert(named, id)
						end
					end
				end
				templates[string.lower(role)] = named
			end
		end
		-- (The sources land first: the rows are built from the roles.)
		M.role_templates:set_key({ bot }, templates)
		M.role_names:set_key({ bot }, roles)
	end, function() end)
end

-- Write one role's subbot (`SetBotRole`): the promise is the bot's row, and
-- WatchBots brings it back to `sessions.bots`, so every surface reading the
-- binding shows the new value. `subbot` nil (or the `worker`) clears it.
function M.set_role(bot: string, role: string, subbot_id: string?): any
	local value = subbot_id
	if value and string.sub(value, -#":worker") == ":worker" then
		value = nil
	end
	return ui.call("bots.set_role", { bot = bot, role = role, subbot = value })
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
end

return M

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
--   subbots.set_role(role, write?)   a promise of the account's listing: who
--                                fills the role and/or what it runs (naming
--                                nobody clears it: every bot's worker answers)
--   subbots.bot_roles(bot)        one bot's role rows — the account's answers,
--                                that bot's overrides and each `resolved`
--                                (`{layer, model, explanation, …}`), read
--                                through `ListRoleBindings {bot}` (issue #387)
--   subbots.pickable()           the subbots a role may pick: every bot's own
--                                and the shared ones, archived ones left out
--   subbots.create/configure/archive  a promise of the row written
--   subbots.describe(s)          its model in the picker's spelling
--
-- Everything is written through the engine's own calls (`CreateSubbot`,
-- `ConfigureSubbot`, `SetSubbotDone`, `SetRoleBinding`), which is also what the
-- settings bot uses over IPC/MCP: nothing here is UI-only, and a refusal's
-- words (a name already taken, a subbot this bot may not run) are the engine's,
-- never this store's.
--
-- A row: `{ id, name, description, scope, owner?, device, home?, model, memory,
-- readOnly, done, archived, worker }`. `done` (the engine's `doneAt`) is the
-- archived state: kept as reference, left out of pickers and lists, restored
-- from Settings → Archived. `description` is when to use it, in the person's
-- words (issue #452): the one line a bot reads beside the name when it decides
-- where work belongs, so the pickers show it beside the name. `scope` is "own" (one bot's) or "shared" (every bot's);
-- `model` is `{ inherit, harness?, model?, reasoning? }` — `inherit` meaning the
-- parent bot's model, which is what a subbot follows unless told otherwise;
-- `memory` is "off" (none, the default), "inherit" (the bot's memory) or
-- "own" (a memory of its own); `readOnly` clamps every run of it to read-only,
-- whatever the chat row says.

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
	description: string,
	scope: string,
	owner: string?,
	device: string,
	home: string?,
	model: Model,
	memory: string,
	readOnly: boolean,
	done: boolean,
	archived: boolean?,
	worker: boolean,
}

export type Now = { state: string, rows: { Subbot } }

M.now = ui.shared("subbots.registry", { state = "looking", rows = {} } :: Now)

-- The account's workflow-role bindings (ADR 0046 §5, issues #241 and #365):
-- one row per role any bot's templates name, each with the subbot bound to it
-- (`subbotId` absent when unbound) and the templates that ask for it — plus a
-- binding whose workflow went away, so it can be cleared. One answer per role,
-- which every bot's workflows run; an unbound role runs each bot's `worker`.
-- A model a role runs, in the engine's `BotBinding` shape (nil where the layer
-- names none: the layer below answers).
export type RoleModel = { harness: string, model: string?, reasoning: string? }

-- What a run of one role actually uses, and why (issue #387): the layer's name
-- (`bot override` / `account default` / `thread model` / `its subbot`), the
-- identity and model it resolved to, and the one line a person reads.
export type RoleResolved = {
	layer: string,
	subbot: string?,
	harness: string?,
	model: string?,
	reasoning: string?,
	explanation: string,
}

export type RoleRow = {
	role: string,
	subbot: string?,
	model: RoleModel?,
	templates: { string },
	-- Whether the role may decide a judged stage (so its model picker offers
	-- Decision Models: Gemini, Jev, … as well as standard models).
	decision: boolean?,
	-- (A bot's view: what that bot says instead of the account, and what a run
	-- of the role uses there.)
	bot: string?,
	override_subbot: string?,
	override_model: RoleModel?,
	resolved: RoleResolved?,
	resolved_error: string?,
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

-- Whether a subbot is archived (the engine's `doneAt`, the old Retire): kept
-- with its settings as reference, but out of the Subbots list and every picker.
function M.is_archived(s: Subbot): boolean
	return s.done == true or (s.archived :: boolean?) == true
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
		description = if type(row.description) == "string" then row.description else "",
		scope = if row.scope == "own" then "own" else "shared",
		owner = if type(row.ownerBotId) == "string" and row.ownerBotId ~= "" then row.ownerBotId else nil,
		device = if type(row.deviceId) == "string" then row.deviceId else "",
		home = if type(row.home) == "string" and row.home ~= "" then row.home else nil,
		model = model_of(row),
		memory = if type(row.memory) == "string" then row.memory else "off",
		readOnly = row.readOnly == true,
		done = type(row.doneAt) == "string",
		archived = type(row.doneAt) == "string",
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

-- When the rows were last read (0: never). There is no WatchSubbots stream
-- mirroring WatchBots, so this cache is the only freshness there is: a subbot
-- created by a bot over MCP or on another device reaches it only when
-- something asks again (issue #621).
local loaded_at = 0
-- How long a ready listing is trusted before `ensure` reads it again. Short
-- enough that a just-created subbot appears promptly, long enough that a
-- chat mounting (or `@` being typed, keystroke by keystroke) does not turn
-- into one ListSubbots call per mount.
local FRESH_FOR = 30
-- Whether a read is already in flight. A stale (or failed) listing stays
-- stale until its read lands, so without this the `@` keystrokes that ask
-- again (`screens/chat/completions`) would each issue their own read.
local loading = false

function M.load()
	if loading then
		return
	end
	-- (A host without the action — a fixture's, a test's — keeps what it has
	-- rather than the page failing.)
	local ok, promise = pcall(ui.call, "subbots.list", {})
	if not ok then
		return
	end
	loading = true
	promise:after(function(answer: any)
		loading = false
		local rows = rows_of(answer)
		loaded_at = os.time()
		M.now:set({ state = "ready", rows = rows })
		M.publish_names(rows)
	end, function()
		loading = false
		M.now:set({ state = "failed", rows = M.now:peek().rows })
	end)
end

-- Read the rows unless they are already here and fresh: a transcript asks for
-- them as it mounts (a thread that runs as a subbot names it over its words,
-- issue #385). A listing that failed is retried (it used to stay failed until
-- a restart), and a ready one is re-read once it is older than FRESH_FOR, so
-- a subbot created elsewhere shows up without one (issue #621).
function M.ensure()
	local state = M.now:peek().state
	if state == "looking" or state == "failed" or os.time() - loaded_at > FRESH_FOR then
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

-- The account's live subbots (the Subbots list and every picker): archived
-- ones are kept out of these, and read from `M.archived()` in Archived.
function M.live(): { Subbot }
	local out: { Subbot } = {}
	for _, s in M.now:get().rows do
		if not M.is_archived(s) then
			table.insert(out, s)
		end
	end
	return out
end

-- The account's archived subbots (Settings → Archived): names and restores.
function M.archived(): { Subbot }
	local out: { Subbot } = {}
	for _, s in M.now:get().rows do
		if M.is_archived(s) and not s.worker then
			table.insert(out, s)
		end
	end
	return out
end

-- The subbots `bot` may run: its own first, then the shared ones, by name —
-- the order the engine resolves them in. An archived one is left out of the
-- pickers (it starts no run), and stands in Settings → Archived, where a person
-- restores it.
function M.of_bot(bot: string?): { Subbot }
	if bot == nil or bot == "" then
		return {}
	end
	local own: { Subbot } = {}
	local shared: { Subbot } = {}
	for _, s in M.now:get().rows do
		if not s.worker and not M.is_archived(s) then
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
-- not scoped to one bot: its own rows and the shared ones, archived ones left
-- out (they start no run), by scope then name.
function M.pickable(): { Subbot }
	local own: { Subbot } = {}
	local shared: { Subbot } = {}
	for _, s in M.now:get().rows do
		if not s.worker and not M.is_archived(s) then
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

-- One model as a role keeps one: `{ harness, model?, reasoning? }`, nil where
-- the engine names none (the layer below answers).
local function role_model(raw: any): RoleModel?
	if type(raw) ~= "table" or type(raw.harness) ~= "string" or raw.harness == "" then
		return nil
	end
	return {
		harness = raw.harness,
		model = if type(raw.model) == "string" and raw.model ~= "" then raw.model else nil,
		reasoning = if type(raw.reasoning) == "string" and raw.reasoning ~= "" then raw.reasoning else nil,
	}
end

-- What a run resolves to, as `ListRoleBindings {bot}` answers `resolved`.
local function role_resolved(raw: any): RoleResolved?
	if type(raw) ~= "table" then
		return nil
	end
	return {
		layer = if type(raw.layer) == "string" then raw.layer else "",
		subbot = if type(raw.subbotId) == "string" and raw.subbotId ~= "" then raw.subbotId else nil,
		harness = if type(raw.harness) == "string" and raw.harness ~= "" then raw.harness else nil,
		model = if type(raw.model) == "string" and raw.model ~= "" then raw.model else nil,
		reasoning = if type(raw.reasoning) == "string" and raw.reasoning ~= "" then raw.reasoning else nil,
		explanation = if type(raw.explanation) == "string" then raw.explanation else "",
	}
end

-- The engine's row as this store keeps it: the account's answer, one bot's
-- override (on a bot's view) and what a run resolves to.
local function role_row(raw: any): RoleRow
	local templates: { string } = {}
	for _, id in (if type(raw.templates) == "table" then raw.templates else {}) do
		if type(id) == "string" and id ~= "" then
			table.insert(templates, id)
		end
	end
	local decision: boolean? = nil
	if type(raw.decision) == "boolean" then
		decision = raw.decision
	else
		-- (An older host/fixture that does not send the flag: the default judge
		-- and the bundled entry gate's decision role still offer Decision
		-- Models, as they may decide a judged stage.)
		local lowered = string.lower(tostring(raw.role or ""))
		decision = lowered == "reviewer" or lowered == "triage" or lowered == "decision"
	end
	return {
		role = raw.role,
		subbot = if type(raw.subbotId) == "string" and raw.subbotId ~= "" then raw.subbotId else nil,
		model = role_model(raw.model),
		templates = templates,
		decision = decision,
		bot = if type(raw.botId) == "string" and raw.botId ~= "" then raw.botId else nil,
		override_subbot = if type(raw.overrideSubbotId) == "string" and raw.overrideSubbotId ~= "" then raw.overrideSubbotId else nil,
		override_model = role_model(raw.overrideModel),
		resolved = role_resolved(raw.resolved),
		resolved_error = if type(raw.resolvedError) == "string" then raw.resolvedError else nil,
	}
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
					table.insert(rows, role_row(row))
				end
			end
		end
		M.role_list:set(rows)
		M.roles:set({ state = "ready" })
	end, function()
		M.roles:set({ state = "failed" })
	end)
end

-- Write one workflow role (`SetRoleBinding`): who fills it (`subbot`) and/or
-- what it runs (`model`, a `{ harness, model?, reasoning? }`), for the account
-- or for one bot (`bot`, an override of the account's answer). A named `worker`
-- is "nobody in particular", which is no identity at all; `clear_subbot` and
-- `clear_model` take one fact away and leave the other (issues #365, #387).
function M.set_role(role: string, write: {
	bot: string?,
	subbot: string?,
	model: RoleModel?,
	clear_subbot: boolean?,
	clear_model: boolean?,
	targetDeviceId: string?,
}?): any
	local w = write or {}
	local subbot = w.subbot
	if subbot and string.sub(subbot, -#":worker") == ":worker" then
		subbot = nil
	end
	local target = w.targetDeviceId
	if (target == nil or target == "") and w.bot then
		for _, b in sessions.bots:get() do
			if b.id == w.bot then
				target = b.device
				break
			end
		end
	end
	-- (The host's fields are its own spelling: `clearSubbot` / `clearModel`.)
	return ui.call("roles.set", {
		role = role,
		bot = w.bot,
		subbot = subbot,
		harness = if w.model then w.model.harness else nil,
		model = if w.model then w.model.model else nil,
		reasoning = if w.model then w.model.reasoning else nil,
		clearSubbot = if w.clear_subbot then "true" else nil,
		clearModel = if w.clear_model then "true" else nil,
		targetDeviceId = if target ~= nil and target ~= "" then target else nil,
	})
end

-- One bot's role rows (`ListRoleBindings {bot}`, issue #387): the account's
-- answers, that bot's overrides, and each `resolved` — the layer that answered
-- and the model a run of the role uses. Kept per bot, apart from the account's
-- listing the page shows.
M.bot_role_list = ui.shared("subbots.bot_role_list", {} :: { [string]: { RoleRow } })

-- The read itself, as a module function so a fixture or a test can stand in for
-- the engine's answer (the same seam `roles_request` is).
function M.bot_roles_request(bot: string): any
	return ui.call("roles.list", { bot = bot })
end

-- Read one bot's role rows. A bot the engine refuses answers no rows rather
-- than failing a pane that is only drawing them.
function M.load_bot_roles(bot: string?)
	if bot == nil or bot == "" then
		return
	end
	local ok, promise = pcall(M.bot_roles_request, bot)
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local rows: { RoleRow } = {}
		if type(answer) == "table" and type(answer.roles) == "table" then
			for _, row in answer.roles do
				if type(row) == "table" and type(row.role) == "string" and row.role ~= "" then
					table.insert(rows, role_row(row))
				end
			end
		end
		M.bot_role_list:set_key({ bot }, rows)
	end, function() end)
end

-- One bot's role rows as last read (empty until it is).
function M.bot_roles(bot: string?): { RoleRow }
	if bot == nil or bot == "" then
		return {}
	end
	return M.bot_role_list:get()[bot] or {}
end

-- A role's resolved line, in the picker's spelling: "" where no layer names a
-- model (the agent's own default decides).
function M.resolved_model(row: RoleRow): string
	local r = row.resolved
	if r == nil or r.harness == nil or r.model == nil then
		return ""
	end
	return `{r.harness}/{r.model}`
end

-- Make a subbot: `{ name, description?, scope ("own" | "shared"), bot? (its
-- owner), model?, memory?, readOnly? }`. The id is the host's to mint; the
-- engine refuses a name already taken by name, and memory defaults to none.
function M.create(write: {
	name: string,
	description: string?,
	scope: string,
	bot: string?,
	model: Model?,
	memory: string?,
	readOnly: boolean?,
	targetDeviceId: string?,
}): any
	local model = write.model
	return ui.call("subbots.create", {
		name = write.name,
		description = write.description,
		scope = write.scope,
		bot = write.bot,
		modelInherit = if model then (if model.inherit then "true" else "false") else nil,
		harness = if model then model.harness else nil,
		model = if model then model.model else nil,
		reasoning = if model then model.reasoning else nil,
		memory = write.memory,
		readOnly = if write.readOnly then "true" else nil,
		targetDeviceId = write.targetDeviceId,
	})
end

-- Change one field or several (`ConfigureSubbot`): each is applied only when
-- named, so a page that edits one row does not undo another's.
function M.configure(id: string, write: {
	name: string?,
	description: string?,
	clear_description: boolean?,
	model: Model?,
	memory: string?,
	readOnly: boolean?,
	targetDeviceId: string?,
}): any
	local model = write.model
	-- The page writes what the person left in the field: an emptied one is "no
	-- description", which the engine spells `clearDescription` (issue #452). A
	-- description left out of the write is the one the row keeps.
	local description = if write.description == nil
		then nil
		else (string.gsub(write.description, "^%s*(.-)%s*$", "%1"))
	local clear = write.clear_description or description == ""
	return ui.call("subbots.configure", {
		subbot = id,
		name = write.name,
		description = if description == "" then nil else description,
		clearDescription = if clear then "true" else nil,
		modelInherit = if model then (if model.inherit then "true" else "false") else nil,
		harness = if model then model.harness else nil,
		model = if model then model.model else nil,
		reasoning = if model then model.reasoning else nil,
		memory = write.memory,
		readOnly = if write.readOnly == nil then nil else (if write.readOnly then "true" else "false"),
		targetDeviceId = write.targetDeviceId,
	})
end

-- Archive a subbot, or bring it back (`SetSubbotDone`): the engine's `doneAt`
-- is the archived state. An archived subbot is kept — its row, home and memory
-- stay — but it starts no run and stands in Settings → Archived.
function M.archive(id: string, archived: boolean): any
	return ui.call("subbots.archive", { subbot = id, archived = if archived then "true" else "false" })
end

-- The old name of the same write, kept for callers that still say `done`.
function M.done(id: string, done: boolean): any
	return M.archive(id, done)
end

-- What a picker says beside a subbot's name: what it is for, when the person
-- wrote it down (issue #452). The name alone is what it was before.
--
-- One line, whatever the row holds: a description is a sentence in a menu row,
-- and a newline in it would break the row's layout rather than inform. The
-- engine already stores one line, so this only covers a row written by a peer or
-- an older build.
function M.hint(s: Subbot): string?
	local description = string.gsub(s.description or "", "%s+", " ")
	description = string.gsub(description, "^%s*(.-)%s*$", "%1")
	return if description == "" then nil else description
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
	loaded_at = os.time()
	local kept: { Subbot } = {}
	for _, s in rows do
		local row = table.clone(s)
		row.done = s.done == true or (s.archived :: boolean?) == true
		row.archived = row.done
		table.insert(kept, row)
	end
	M.now:set({ state = "ready", rows = kept })
	M.publish_names(kept)
end

return M

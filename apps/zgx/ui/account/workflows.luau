--!strict
-- Workflow templates (issue #145, read for Settings → Workflow, issue #642):
-- the procedure side of a bot's configuration — what stages a task walks and
-- which role names those stages ask for. A template carries no subbot and no
-- model; bots bind those.
--
--   workflows.now:get()  { state = "looking" | "ready" | "failed", templates, rejected }
--   workflows.load(chat?) read them (the bundled templates, or the chosen bot's)
--   workflows.updates:get() { state = "looking" | "ready" | "failed", updates }
--   workflows.load_updates() read locally modified seeded pairs (issue #849)
--   workflows.update(bot, template?) overwrite with the bundled pair
--   workflows.keep(bot, template?) keep mine for the current hashes

local host = require("@app/screens/settings/host")

local M = {}

export type Contract = { stage: string, role: string?, produces: { string }, judged: boolean, fanout: boolean }
export type Template = {
	id: string,
	title: string,
	entry: string,
	terminal: string,
	stages: { string },
	roles: { string },
	contracts: { Contract },
	bundled: boolean,
	skillFile: string?,
	hasSkill: boolean?,
	staleSeeded: boolean?,
	updateAvailable: boolean?,
	locallyModified: boolean?,
	kept: boolean?,
	bundledHash: string?,
	localHash: string?,
}
export type Rejected = { id: string, file: string?, error: string }
export type Now = { state: string, templates: { Template }, rejected: { Rejected } }

export type DiffLine = { kind: string, old: number?, new: number?, text: string }
export type Diff = { added: number, removed: number, more: number, lines: { DiffLine } }
export type UpdateFile = {
	name: string,
	kind: string,
	locallyModified: boolean,
	updateAvailable: boolean,
	localHash: string,
	bundledHash: string,
	diff: Diff,
}
export type Update = {
	botId: string,
	botName: string,
	templateId: string,
	title: string,
	bundledHash: string,
	localHash: string,
	locallyModified: boolean,
	updateAvailable: boolean,
	kept: boolean,
	files: { UpdateFile },
}
export type UpdatesNow = { state: string, updates: { Update } }

M.now = ui.shared("workflows.templates", { state = "looking", templates = {}, rejected = {} } :: Now)
M.updates = ui.shared("workflows.updates", { state = "looking", updates = {} } :: UpdatesNow)

-- The notice key: the toast and the person's dismissal share this exact shape
-- (issue #849) — a change to either side, or another bot/template, is a new
-- notice.
function M.update_key(u: Update): string
	return `{u.botId}:{u.templateId}@{u.bundledHash}:{u.localHash}`
end

local function template(raw: any): Template?
	if type(raw) ~= "table" or type(raw.id) ~= "string" or raw.id == "" then
		return nil
	end
	local stages: { string } = {}
	for _, s in (if type(raw.stages) == "table" then raw.stages else {}) do
		if type(s) == "string" then
			table.insert(stages, s)
		end
	end
	local contracts: { Contract } = {}
	local roles: { string } = {}
	local seen: { [string]: boolean } = {}
	for _, c in (if type(raw.contracts) == "table" then raw.contracts else {}) do
		if type(c) == "table" and type(c.stage) == "string" then
			local role = if type(c.role) == "string" and c.role ~= "" then c.role else nil
			local produces: { string } = {}
			for _, p in (if type(c.produces) == "table" then c.produces else {}) do
				if type(p) == "string" then
					table.insert(produces, p)
				end
			end
			table.insert(contracts, {
				stage = c.stage,
				role = role,
				produces = produces,
				judged = c.judged == true,
				fanout = c.fanout == true,
			})
			if role and not seen[role] then
				seen[role] = true
				table.insert(roles, role)
			end
		end
	end
	return {
		id = raw.id,
		title = if type(raw.title) == "string" and raw.title ~= "" then raw.title else raw.id,
		entry = if type(raw.entry) == "string" then raw.entry else "",
		terminal = if type(raw.terminal) == "string" then raw.terminal else "",
		stages = stages,
		roles = roles,
		contracts = contracts,
		bundled = raw.bundled == true,
		skillFile = if type(raw.skillFile) == "string" and raw.skillFile ~= "" then raw.skillFile else nil,
		hasSkill = raw.hasSkill == true,
		staleSeeded = raw.staleSeeded == true,
		updateAvailable = raw.updateAvailable == true,
		locallyModified = raw.locallyModified == true,
		kept = raw.kept == true,
		bundledHash = if type(raw.bundledHash) == "string" then raw.bundledHash else nil,
		localHash = if type(raw.localHash) == "string" then raw.localHash else nil,
	}
end

function M.load(chat: string?)
	local ok, promise = pcall(host.call, "workflows.list", { chat = chat })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local templates: { Template } = {}
		local rejected: { Rejected } = {}
		if type(answer) == "table" then
			for _, raw in (if type(answer.templates) == "table" then answer.templates else {}) do
				local one = template(raw)
				if one then
					table.insert(templates, one)
				end
			end
			for _, raw in (if type(answer.rejected) == "table" then answer.rejected else {}) do
				if type(raw) == "table" and type(raw.id) == "string" then
					table.insert(rejected, {
						id = raw.id,
						file = if type(raw.file) == "string" then raw.file else nil,
						error = if type(raw.error) == "string" then raw.error else "",
					})
				end
			end
		end
		M.now:set({ state = "ready", templates = templates, rejected = rejected })
	end, function()
		M.now:set({ state = "failed", templates = M.now:peek().templates, rejected = M.now:peek().rejected })
	end)
end

local function diff_of(raw: any): Diff
	local lines: { DiffLine } = {}
	for _, l in (if type(raw) == "table" and type(raw.lines) == "table" then raw.lines else {}) do
		if type(l) == "table" then
			table.insert(lines, {
				kind = if type(l.kind) == "string" then l.kind else " ",
				old = if type(l.old) == "number" then l.old else nil,
				new = if type(l.new) == "number" then l.new else nil,
				text = if type(l.text) == "string" then l.text else "",
			})
		end
	end
	return {
		added = if type(raw) == "table" and type(raw.added) == "number" then raw.added else 0,
		removed = if type(raw) == "table" and type(raw.removed) == "number" then raw.removed else 0,
		more = if type(raw) == "table" and type(raw.more) == "number" then raw.more else 0,
		lines = lines,
	}
end

local function update_of(raw: any): Update?
	if type(raw) ~= "table" or type(raw.botId) ~= "string" or type(raw.templateId) ~= "string" then
		return nil
	end
	local files: { UpdateFile } = {}
	for _, f in (if type(raw.files) == "table" then raw.files else {}) do
		if type(f) == "table" and type(f.name) == "string" then
			table.insert(files, {
				name = f.name,
				kind = if type(f.kind) == "string" then f.kind else "template",
				locallyModified = f.locallyModified == true,
				updateAvailable = f.updateAvailable == true,
				localHash = if type(f.localHash) == "string" then f.localHash else "",
				bundledHash = if type(f.bundledHash) == "string" then f.bundledHash else "",
				diff = diff_of(f.diff),
			})
		end
	end
	return {
		botId = raw.botId,
		botName = if type(raw.botName) == "string" and raw.botName ~= "" then raw.botName else raw.botId,
		templateId = raw.templateId,
		title = if type(raw.title) == "string" and raw.title ~= "" then raw.title else raw.templateId,
		bundledHash = if type(raw.bundledHash) == "string" then raw.bundledHash else "",
		localHash = if type(raw.localHash) == "string" then raw.localHash else "",
		locallyModified = raw.locallyModified == true,
		updateAvailable = raw.updateAvailable == true,
		kept = raw.kept == true,
		files = files,
	}
end

function M.load_updates()
	local ok, promise = pcall(host.call, "workflows.updates", {})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local updates: { Update } = {}
		if type(answer) == "table" and type(answer.updates) == "table" then
			for _, raw in answer.updates do
				local one = update_of(raw)
				if one then
					table.insert(updates, one)
				end
			end
		end
		M.updates:set({ state = "ready", updates = updates })
	end, function()
		M.updates:set({ state = "failed", updates = M.updates:peek().updates })
	end)
end

function M.update(bot: string, template: string?): any
	return host.call("workflows.update", { bot = bot, template = template })
end

function M.keep(bot: string, template: string?): any
	return host.call("workflows.keep", { bot = bot, template = template })
end

return M

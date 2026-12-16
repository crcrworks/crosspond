--!strict
-- Workflow templates (issue #145, read for Settings → Workflow, issue #642):
-- the procedure side of a bot's configuration — what stages a task walks and
-- which role names those stages ask for. A template carries no subbot and no
-- model; bots bind those.
--
--   workflows.now:get()  { state = "looking" | "ready" | "failed", templates, rejected }
--   workflows.load(chat?) read them (the bundled templates, or the chosen bot's)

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
}
export type Rejected = { id: string, file: string?, error: string }
export type Now = { state: string, templates: { Template }, rejected: { Rejected } }

M.now = ui.shared("workflows.templates", { state = "looking", templates = {}, rejected = {} } :: Now)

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

return M

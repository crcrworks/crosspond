--!strict
-- Preset recipes (issue #640, phase 2 of #634): a saved combination of a bot's
-- main model, its Threads setting and workflow role bindings. A preset is a
-- synced registry row; applying it copies the items it declares onto a bot,
-- never a live link.
--
-- The engine seeds the **Default** preset (issue #1081): it is the recipe every
-- new bot is born from unless a caller names another one, it is edited in place
-- (not duplicated first), and it cannot be deleted. `DEFAULT_ID` is its id.
--
--   presets.now:get()              { state = "looking" | "ready" | "failed", rows }
--   presets.load()                 read them (the page's first look, after a write)
--   presets.update(id, changes)    a promise of the preset as saved
--   presets.duplicate(id, name?)   a promise of the editable copy
--   presets.delete(id)             a promise of `{ deleted }`
--   presets.preview_apply(id, bot) a promise of `{ presetId, botId, changes, hasChanges }`
--   presets.apply(id, bot)         a promise of `{ bot, presetId, changes, hasChanges }`
--
-- The engine validates models, enforces preview-before-apply semantics and
-- refuses deleting the Default preset; this store only reads and writes the
-- shapes the page draws.

local host = require("@app/screens/settings/host")

local M = {}

-- The id of the engine-seeded Default preset (issue #1081).
M.DEFAULT_ID = "default"

export type Binding = { harness: string, model: string?, reasoning: string? }
export type Threads = { model: Binding? }
export type RoleBinding = { role: string, subbotId: string?, model: Binding? }
export type Preset = {
	id: string,
	name: string,
	description: string?,
	backend: Binding?,
	threads: Threads?,
	toolProfile: any?,
	roles: { RoleBinding },
	bundled: boolean,
	createdAt: string?,
	updatedAt: string?,
}
export type Now = { state: string, rows: { Preset } }

export type UpdateInput = {
	name: string?,
	description: string?,
	backend: Binding?,
	threads: Threads?,
	roles: { RoleBinding }?,
	toolProfile: any?,
	clearDescription: boolean?,
	clearBackend: boolean?,
	clearThreads: boolean?,
	clearToolProfile: boolean?,
}

M.now = ui.shared("presets.registry", { state = "looking", rows = {} } :: Now)

local function binding(raw: any): Binding?
	if type(raw) ~= "table" or type(raw.harness) ~= "string" or raw.harness == "" then
		return nil
	end
	return {
		harness = raw.harness,
		model = if type(raw.model) == "string" and raw.model ~= "" then raw.model else nil,
		reasoning = if type(raw.reasoning) == "string" and raw.reasoning ~= "" then raw.reasoning else nil,
	}
end

local function threads(raw: any): Threads?
	if type(raw) ~= "table" then
		return nil
	end
	return {
		model = binding(raw.model),
	}
end

local function role(raw: any): RoleBinding?
	if type(raw) ~= "table" or type(raw.role) ~= "string" or raw.role == "" then
		return nil
	end
	return {
		role = raw.role,
		subbotId = if type(raw.subbotId) == "string" and raw.subbotId ~= "" then raw.subbotId else nil,
		model = binding(raw.model),
	}
end

local function preset(raw: any): Preset
	local roles: { RoleBinding } = {}
	for _, r in (if type(raw.roles) == "table" then raw.roles else {}) do
		local one = role(r)
		if one then
			table.insert(roles, one)
		end
	end
	return {
		id = if type(raw.id) == "string" then raw.id else "",
		name = if type(raw.name) == "string" then raw.name else "",
		description = if type(raw.description) == "string" and raw.description ~= "" then raw.description else nil,
		backend = binding(raw.backend),
		threads = threads(raw.threads),
		toolProfile = if type(raw.toolProfile) == "table" then raw.toolProfile else nil,
		roles = roles,
		bundled = raw.bundled == true,
		createdAt = if type(raw.createdAt) == "string" then raw.createdAt else nil,
		updatedAt = if type(raw.updatedAt) == "string" then raw.updatedAt else nil,
	}
end

function M.load()
	local ok, promise = pcall(host.call, "presets.list", {})
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local rows: { Preset } = {}
		if type(answer) == "table" and type(answer.presets) == "table" then
			for _, raw in answer.presets do
				if type(raw) == "table" then
					table.insert(rows, preset(raw))
				end
			end
		end
		M.now:set({ state = "ready", rows = rows })
	end, function()
		M.now:set({ state = "failed", rows = M.now:peek().rows })
	end)
end

function M.get(id: string?): Preset?
	if id == nil then
		return nil
	end
	for _, row in M.now:get().rows do
		if row.id == id then
			return row
		end
	end
	return nil
end

local function raw_binding(value: Binding?): any
	if value == nil then
		return nil
	end
	if value.harness == nil or value.harness == "" then
		return nil
	end
	return {
		harness = value.harness,
		model = value.model,
		reasoning = value.reasoning,
	}
end

-- The page's store shapes as the host's update call reads them: each declared
-- item in the engine's spelling, and a clear flag as the host's `"true"`.
local function encoded(input: any): { [string]: any }
	local out: { [string]: any } = {}
	for _, key in { "name", "description", "toolProfile" } do
		if input[key] ~= nil then
			out[key] = input[key]
		end
	end
	if input.backend ~= nil then
		out.backend = raw_binding(input.backend)
	end
	if input.threads ~= nil then
		out.threads = {
			model = raw_binding(input.threads.model),
		}
	end
	if input.roles ~= nil then
		local roles: { any } = {}
		for _, r in input.roles do
			table.insert(roles, {
				role = r.role,
				subbotId = if r.subbotId == nil or r.subbotId == "" then nil else r.subbotId,
				model = raw_binding(r.model),
			})
		end
		out.roles = roles
	end
	for _, key in { "clearDescription", "clearBackend", "clearThreads", "clearToolProfile" } do
		if input[key] == true then
			out[key] = "true"
		end
	end
	return out
end

function M.update(id: string, changes: UpdateInput, device: string?): any
	local request = encoded(changes)
	request.preset = id
	if device ~= nil and device ~= "" then
		request.targetDeviceId = device
	end
	return host.call("presets.update", request)
end

function M.duplicate(id: string, name: string?): any
	return host.call("presets.duplicate", { preset = id, name = name })
end

function M.delete(id: string): any
	return host.call("presets.delete", { preset = id })
end

function M.preview_apply(id: string, bot: string, device: string?): any
	return host.call("presets.preview_apply", {
		preset = id,
		bot = bot,
		targetDeviceId = if device ~= nil and device ~= "" then device else nil,
	})
end

function M.apply(id: string, bot: string, device: string?): any
	return host.call("presets.apply", {
		preset = id,
		bot = bot,
		targetDeviceId = if device ~= nil and device ~= "" then device else nil,
	})
end

-- A binding as a line a person reads (`claude-code/opus-4.5`, or the agent
-- alone when no model is pinned).
function M.binding_words(raw: Binding?): string
	if raw == nil or raw.harness == "" then
		return ""
	end
	if raw.model == nil or raw.model == "" then
		return raw.harness
	end
	return `{raw.harness}/{raw.model}`
end

return M

-- Whether a coding agent on this computer can answer a turn right now, as
-- setup's Your agents and its ending both read it. Installed is not enough:
-- the agent has to be switched on and have a sign-in (an account, a key, or
-- the agent's own `signed_in`). Setup asks the engine for agents once a visit
-- (`@account/agents`): this module only reads what it answered.
--
-- The states:
--   looking     the agents haven't answered yet
--   unavailable this computer couldn't be checked
--   install     no agent is installed
--   disabled    agents are installed, but every one is switched off
--   signin      an agent is on, but none is signed in
--   found       at least one installed, switched-on agent is signed in

local agents = require("@account/agents")

local M = {}

export type Kind = "looking" | "unavailable" | "install" | "disabled" | "signin" | "found"

local function now(): agents.Now
	return agents.now:get() :: agents.Now
end

function M.load()
	agents.load()
end

-- The agents shown: those with a mark (every one Crosspond runs but a test
-- rig), and those added from the ACP registry.
function M.shown(): { agents.Agent }
	local out = {}
	for _, a in now().list do
		if a.mark or (a :: any).registry then
			table.insert(out, a)
		end
	end
	return out
end

function M.installed(): { agents.Agent }
	local out = {}
	for _, a in M.shown() do
		if a.installed then
			table.insert(out, a)
		end
	end
	return out
end

-- Agents setup's cards can draw: those with a mark. An agent from the ACP
-- registry has an icon and no mark, so it still counts in `kind` and `ready`
-- (it can answer a turn) but stays out of ProviderCard's mark-only rows.
function M.marked(): { agents.Agent }
	local out = {}
	for _, a in M.shown() do
		if a.mark then
			table.insert(out, a)
		end
	end
	return out
end

function M.marked_installed(): { agents.Agent }
	local out = {}
	for _, a in M.installed() do
		if a.mark then
			table.insert(out, a)
		end
	end
	return out
end

local function enabled(): { agents.Agent }
	local out = {}
	for _, a in M.installed() do
		if a.enabled then
			table.insert(out, a)
		end
	end
	return out
end

-- Whether an agent has a sign-in. Accounts can be its own (Claude Code,
-- Codex, …) or a group's (Pi, OpenCode, Hermes); an agent from the ACP
-- registry says so itself. (A credential that has expired can still count
-- here until the agent reports it — issue #568 — so the guidance is always
-- "sign in if you haven't", never a refusal to go on.)
function M.signed_in(a: agents.Agent): boolean
	if (a :: any).signed_in == true then
		return true
	end
	for _, acc in a.accounts or {} do
		if acc.id or acc.email ~= "" then
			return true
		end
	end
	for _, g in a.groups or {} do
		for _, acc in g.accounts or {} do
			if acc.id or acc.email ~= "" then
				return true
			end
		end
	end
	return false
end

-- Agents that can answer now: installed, switched on and signed in.
function M.ready(): { agents.Agent }
	local out = {}
	for _, a in enabled() do
		if M.signed_in(a) then
			table.insert(out, a)
		end
	end
	return out
end

function M.kind(): Kind
	local state = now().state
	if state == "looking" or state == "unavailable" then
		return state :: Kind
	end
	if #M.installed() == 0 then
		return "install"
	end
	if #enabled() == 0 then
		return "disabled"
	end
	if #M.ready() == 0 then
		return "signin"
	end
	return "found"
end

-- Whether setup can go on with an agent that works; otherwise Skip for now
-- is the explicit way past it.
function M.ok(): boolean
	return M.kind() == "found"
end

return M

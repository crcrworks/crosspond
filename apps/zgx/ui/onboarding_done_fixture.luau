-- Setup's ending, mounted on its own with agents made up here (issue #752):
-- the agent row says what is missing and where to fix it until an agent is
-- installed and signed in. ui/tests/onboarding_guidance.test.luau drives it.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local agents = require("@account/agents")
local state = require("@screens/onboarding/state")
local done = require("@screens/onboarding/done")

state.step:set("done")

local function publish(kind: string)
	local list = {}
	if kind ~= "install" then
		table.insert(list, {
			id = "claude-code",
			name = "Claude Code",
			mark = "claude",
			installed = true,
			can_install = true,
			enabled = true,
			version = "1.0.0",
			installing = false,
			login = "idle",
			accounts = if kind == "ready"
				then { { id = "a1", email = "ada@example.com", plan = "Max", session = 0.1, week = 0.2, active = true } }
				else {},
		})
	end
	agents.now:set({ state = "ready", list = list } :: any)
end

local stub = agents :: any
stub.load = function() end

publish("signin")

for _, kind in { "install", "signin", "ready" } do
	ui.command {
		id = kind,
		title = `Agents: {kind}`,
		run = function()
			publish(kind)
		end,
	}
end

return ds.Onboarding.Frame {
	done { on_back = function() end },
}

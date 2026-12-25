-- Onboarding: a step at a time in setup's window (ds.Onboarding.Frame),
-- each step its own module with its footer, the numbered ones with their
-- dots. One way through (state.ORDER): the look, GitHub for Cloud, the
-- agents, the Default preset every new bot starts from, and You're all set.
-- Setup is this computer's (ADR 0083): nothing is registered to an account,
-- and every change is also in Settings.

local ds = require("@ds")
local Onboarding = ds.Onboarding
local state = require("@self/state")
local actions = require("@self/actions")
local appearance = require("@self/appearance")
local github = require("@self/github")
local providers = require("@self/providers")
local preset = require("@self/preset")
local done = require("@self/done")

-- The ways back and on. (The dots are the frame's, drawn once over every
-- step, so a step draws none of its own.)
local function nav(_step: state.Step): { [string]: any }
	return { on_back = actions.back, on_continue = actions.next }
end

-- While the intro hands over (the host's `onboarding.arrived` false), the
-- window holds opaque: the intro's copy of it, drawn over it, has no glass
-- under it, and the two must match until the copy goes.
local arrived = ui.shared("onboarding.arrived", true)

local STEPS: { [state.Step]: () -> Node } = {
	appearance = function()
		return appearance(nav("appearance") :: any)
	end,
	github = function()
		return github(nav("github") :: any)
	end,
	providers = function()
		return providers(nav("providers") :: any)
	end,
	preset = function()
		return preset(nav("preset") :: any)
	end,
	done = function()
		return done(nav("done") :: any)
	end,
}

return function(): Node
	-- A launch jumps to the first page left once it knows which were
	-- finished before (the marker is read here, not stored). A run that
	-- starts on a page the person already finished (a hot reload) is not
	-- moved.
	local started = false
	ui.effect(function()
		if started then
			return
		end
		started = true
		ui.after(0, function()
			if state.passed:peek() and next(state.passed:peek() :: any) ~= nil then
				return
			end
			actions.start_run()
		end)
	end)
	-- The scheme chosen, from the start and as it's picked (Make it yours
	-- sets it; every step is seen in it).
	ui.effect(function()
		actions.apply_scheme(state.appearance:get())
	end)
	return Onboarding.Frame {
		opaque = function()
			return not arrived:get()
		end,
		steps = {
			count = function(): number
				local _, count = state.position(state.step:get())
				return count
			end,
			current = function(): number?
				local n = state.position(state.step:get())
				return n
			end,
		},
		ui.presence(state.step, function(s: state.Step)
			local build = STEPS[s] or STEPS.appearance
			return build()
		end, {
			w_full = true,
			h_full = true,
			mode = "wait",
			enter = { opacity = { 0, 1 }, y = { 12, 0 }, blur = { 8, 0 }, duration = 420, ease = "outExpo" },
			exit = { opacity = 0, y = -8, duration = 160, ease = "inQuad" },
		}),
	}
end

-- What onboarding does: move through the flow, apply the look, finish. With
-- no account there is nothing to sign in to and nothing to register: setup
-- is this computer's look, its agents, and on.

local state = require("./state")
local material = require("@ds/material")
local palettes = require("@ds/palettes")

local M = {}

function M.go(step: state.Step)
	state.step:set(step)
end

-- On to the step after this one in the active path.
function M.next()
	local step = state.step:peek()
	M.finished(step)
	local order = state.order()
	local past = false
	for _, s in state.ORDER do
		if past and table.find(order, s) then
			state.step:set(s)
			return
		end
		past = past or s == step
	end
end

-- Back to the step before this one in the active path.
function M.back()
	local step = state.step:peek()
	local order = state.order()
	local i = table.find(order, step) or 1
	while i > 1 do
		i -= 1
		state.step:set(order[i])
		return
	end
end

-- A run starts: it opens on the first page not finished before it; with
-- none left, on done.
function M.start_run()
	local passed: { [string]: boolean } = {}
	if not state.replay then
		for id, done in state.device_done:peek() do
			passed[id] = done
		end
	end
	state.passed:set(passed)
	local first: state.Step? = nil
	for _, s in state.order() do
		if not passed[s] then
			first = s
			break
		end
	end
	-- None left: setup is done. (Until the shell exists there's nothing to
	-- open in setup's place, and a window closing at launch reads as a
	-- crash: it stands on all set instead.)
	state.step:set(first or "done")
end

-- A page left forwards is finished, on this Mac.
function M.finished(step: state.Step)
	if state.PAGES[step] then
		local done = table.clone(state.device_done:peek())
		done[step] = true
		state.device_done:set(done)
	end
end

-- The colour scheme, as chosen: the theme, and the window's own chrome
-- (its traffic lights) in the same appearance.
function M.apply_scheme(mode: state.Appearance)
	if mode == "system" then
		ui.theme.follow_system { dark = palettes.scheme.dark, light = palettes.scheme.light }
		ui.invoke("appearance", ui.null)
	else
		-- (Through `current`, following the system off first: at zgx 06debe9
		-- `ui.theme.set` can be undone by the theme mirror's own effect on a
		-- fresh launch, leaving the window in the other scheme.)
		ui.theme.follow_system(false)
		ui.theme.current:set(if mode == "dark" then palettes.scheme.dark else palettes.scheme.light)
		ui.invoke("appearance", mode == "dark")
	end
end

function M.appearance(mode: state.Appearance)
	state.appearance:set(mode)
	M.apply_scheme(mode)
end

-- Frosted or opaque, for the whole app (ds.material).
M.frosted = material.frosted

-- Setup's done: the host opens the main window in this one's place
-- (remembering setup's done, so the next launch opens there).
function M.finish()
	ui.invoke("app.open_main")
end

return M

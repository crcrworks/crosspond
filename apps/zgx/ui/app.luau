-- Crosspond in zgx: the windows' entry. The design lint first (before anything
-- builds), then the design system's themes, then the window's screen: the
-- host says which (`window`): setup ("onboarding", the default), or the
-- main window ("main": the shell, screens/shell). Each screen is required
-- as `@app/screens/…`, so a trusted plugin can replace it whole.

-- While the window changes hands (a template switch's first load, which
-- only takes what ran before away: as the host says, `window.switching`),
-- nothing.
local asked, switching = pcall(ui.call_sync, "window.switching", nil)
if asked and switching == true then
	return ui.column {}
end

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
-- The language chosen (Settings → General), before any screen builds.
require("@app/screens/language")

if ui.shared("window", "onboarding"):peek() == "main" then
	-- Plugins: their page in Settings, and what they're shown of Crosspond.
	require("@app/screens/plugins")
	-- A bot's browser tabs (issue #472): what the host asks of a page is
	-- drained by this effect, once per window, and the pages no panel shows
	-- mount in a dedicated hidden host window of their own (so they outlive
	-- the main window's visibility and minimization; it closes with it).
	local browser_bot = require("@app/screens/panel/browser_bot")
	browser_bot.install()
	browser_bot.declare_host()
	local shell = require("@app/screens/shell")
	return shell()
end

local onboarding = require("@app/screens/onboarding")
local state = require("@app/screens/onboarding/state")
local actions = require("@app/screens/onboarding/actions")

-- The look chosen in an earlier run.
actions.appearance(state.appearance:peek())

return onboarding()

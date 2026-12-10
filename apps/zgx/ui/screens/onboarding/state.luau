-- Onboarding's state. `step` is plain state, kept across hot reloads, so a
-- save shows the step being worked on; `ZERON_ZGX_STEP` (through the host's
-- `onboarding.start`) picks where a launch starts.
--
-- There is no account to set up any more (ADR 0083): setup is this
-- computer's look, the agents it runs, and that is all. The steps that
-- asked for a name, a card, an organization or invitations went with the
-- account.

export type Step = "appearance" | "github" | "providers" | "done"
export type Appearance = "system" | "dark" | "light"

local M = {}

-- The way through, in order: the look, GitHub for Cloud, the agents, and
-- You're all set.
M.ORDER = { "appearance", "github", "providers", "done" } :: { Step }

-- Someone who already had Crosspond, first in this interface: the intro,
-- then the look and on.
M.WELCOME = { "appearance", "done" } :: { Step }
M.welcome = ui.shared("onboarding.welcome", false):peek() == true

-- Which steps are pages that are finished once and remembered on this Mac.
-- Done is not a page; a page added later (a "what's new") gets an id of its
-- own, and anyone who finished the others sees only it; a page redesigned
-- to be seen again gets a new id.
export type Scope = "device"
M.PAGES = {
	appearance = "device",
	github = "device",
	providers = "device",
} :: { [string]: Scope }
-- Pages that announce something (a release's what's new): finishing setup
-- marks them all done, so a fresh install never meets news of what it's
-- seeing for the first time.
M.NEWS = {} :: { string }

-- The device's pages finished on this Mac.
M.device_done = ui.persist("onboarding_done", {} :: { [string]: boolean })
-- The pages finished before this run: the run opens on the first one left.
-- They stay in the path, so Back and Continue go through every step in
-- order from there, and the dots don't move. Taken once, as the run starts.
M.passed = ui.state("passed", {} :: { [string]: boolean })
-- `ZERON_ZGX_REPLAY`: every page, as if none were finished.
M.replay = ui.shared("onboarding.replay", false):peek() == true

local start = ui.shared("onboarding.start", "appearance"):peek() :: Step
M.step = ui.state("step", start)
M.appearance = ui.persist("appearance", "system" :: Appearance)

-- Each time a step opens, a visit (screens/visits, as Settings' pages have
-- them): what a step asks Crosspond as it opens (its agents) is asked once a
-- visit, not again as a hot reload builds the step again.
local visits = require("@app/screens/visits").new("onboarding", function(): string?
	return M.step:get()
end)
M.visit = visits.visit
M.once_a_visit = visits.once
M.ask_until_answered = visits.ask_until_answered
M.answered = visits.answered
M.answer = visits.answer

-- The way through this run takes.
local function way(): { Step }
	return if M.welcome then M.WELCOME else M.ORDER
end

-- The active path's steps.
function M.order(): { Step }
	return way()
end

-- Where a step stands among the numbered ones (all but done is drawn with
-- dots), and how many there are.
function M.position(step: Step): (number?, number)
	local n: number? = nil
	local count = 0
	for _, s in way() do
		if s ~= "appearance" then
			count += 1
			if s == step then
				n = count
			end
		end
	end
	return n, count
end

return M

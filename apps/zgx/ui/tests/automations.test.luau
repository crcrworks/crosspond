-- A bot's automations in the right sidebar (ADR 0017, issue #31): each row
-- says what fires when, its state (active, paused, held), when it fires next
-- or what came of the last run; the pause and delete it carries act on the
-- engine's row.
--
-- The rows are the store's (`account/automations`), seeded here as the
-- engine's `ListAutomations` would list them
-- (ui/panel_automations_fixture.luau).

test("the section lists what will wake the bot, and how each stands", function()
	local app = mount("panel_automations_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- Its name, the trigger in words, and the state.
	expect(app:has('~"Morning report"')).to_be(true)
	expect(app:has('~"every day at 07:00 (Asia/Tokyo)"')).to_be(true)
	expect(app:has('~"Dentist reminder"')).to_be(true)
	expect(app:has('~"once on 2026-12-01 08:00 (Asia/Tokyo)"')).to_be(true)
	-- The states are said: active, paused, and held while the person is away.
	expect(app:has('~"Active"')).to_be(true)
	expect(app:has('~"Paused"')).to_be(true)
	expect(app:has('~"Held"')).to_be(true)
	-- An active automation offers Pause; a paused one offers Resume.
	expect(app:has('role:button "Pause"')).to_be(true)
	expect(app:has('role:button "Resume"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a failed last run and a refused action are said where they happened", function()
	local app = mount("panel_automations_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- The active row whose run failed keeps its headline: it is active, and its
	-- last run is the separate fact under it (issue #268: a bare triangle beside
	-- "Active" said two things and explained neither).
	expect(app:has("#automation-au4-note")).to_be(true)
	expect(app:has("#automation-au4-note >> ~\"Last run failed\"")).to_be(true)
	-- What a refused pause or delete came back with, under its row.
	expect(app:has("#automation-au4-problem")).to_be(true)
	expect(app:has("#automation-au4-problem >> ~\"the automation ledger is not wired here\"")).to_be(true)
	-- A row with nothing wrong says nothing extra.
	expect(app:has("#automation-au1-note")).to_be(false)
	expect(app:has("#automation-au1-problem")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("one automation is one row, however often the list repeats it", function()
	local app = mount("panel_automations_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- The seed repeats au1: the section lists it once.
	expect(app:count("#automation-au1")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("a row's open detail says what came of the last run", function()
	local app = mount("panel_automations_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:click("#automation-au4-toggle")
	app:frames(30)
	expect(app:has("#automation-au4-detail >> ~\"Last run\"")).to_be(true)
	expect(app:has("#automation-au4-detail >> ~\"Failed\"")).to_be(true)
	-- A row that never ran says that, rather than nothing.
	app:click("#automation-au2-toggle")
	app:frames(30)
	expect(app:has("#automation-au2-detail >> ~\"Hasn't run yet\"")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("pause and delete act on the row the card acts on", function()
	local app = mount("panel_automations_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- (Resume on the paused row: the store is asked to unpause it.)
	app:click('role:button "Resume"')
	app:frames(30)
	expect(app:state("calls")).to_contain("pause:au2:off")
	-- (Pause on an active one: the store is asked to pause it.)
	-- (Two rows are active, so the button is named by its row.)
	app:click("#automation-au1-pause")
	app:frames(30)
	expect(app:state("calls")).to_contain("pause:au1:on")
	app:click("#automation-au1-delete")
	app:frames(30)
	expect(app:state("calls")).to_contain("delete:au1")
	expect(app:error()).to_be(nil)
end)

test("a row opens onto the automation's own definition, read-only", function()
	local app = mount("panel_automations_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- Closed, a row says its name, its state and its next slot, and nothing
	-- of what the automation is asked to do.
	expect(app:has("#automation-au1-detail")).to_be(false)
	expect(app:has([[~"Summarise what the project's threads"]])).to_be(false)
	app:click("#automation-au1-toggle")
	app:frames(30)
	-- Open, the whole definition is checkable here: the goal it is asked to
	-- do, the trigger in words, when it fires next, where its runs are read,
	-- and what a slot it was not awake for does.
	expect(app:has("#automation-au1-detail")).to_be(true)
	expect(app:has([[~"Summarise what the project's threads did overnight, and say what needs me today."]])).to_be(true)
	expect(app:has([[~"every day at 07:00 (Asia/Tokyo)"]])).to_be(true)
	expect(app:has([[~"Next"]])).to_be(true)
	expect(app:has([[~"The Bot Dashboard"]])).to_be(true)
	expect(app:has([[~"Skip the slot"]])).to_be(true)
	-- A one-shot that surfaces in the chat that made it says where it is read,
	-- and what a missed slot does, in its own words.
	app:click("#automation-au2-toggle")
	app:frames(30)
	expect(app:has([[~"The chat that made it"]])).to_be(true)
	expect(app:has([[~"Catch up when it can"]])).to_be(true)
	-- Closed again, the row is what it was.
	app:click("#automation-au1-toggle")
	app:frames(30)
	expect(app:has("#automation-au1-detail")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a card says what fires, for which bot, and offers pause and delete", function()
	local app = mount("automation_card_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- The trigger in words, and the bot it wakes.
	expect(app:has('~"every day at 07:00 (Asia/Tokyo) · wakes Ada"')).to_be(true)
	-- The states its rows stand in.
	expect(app:has('~"Active"')).to_be(true)
	expect(app:has('~"Paused"')).to_be(true)
	expect(app:has('~"Ran"')).to_be(true)
	-- An active automation's card offers Pause; a paused one offers Resume.
	expect(app:has('role:button "Pause"')).to_be(true)
	expect(app:has('role:button "Resume"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a card says why its pause or delete was refused", function()
	local app = mount("automation_card_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	expect(app:has("#automation-card-au2-problem")).to_be(true)
	expect(app:has("#automation-card-au2-problem >> ~\"the automation's bot is archived\"")).to_be(true)
	-- The card that was not refused says nothing extra.
	expect(app:has("#automation-card-au1-problem")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the card's pause and delete act on the automation's own row", function()
	local app = mount("automation_card_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	-- (The active card's Pause, on the row the card carries.)
	app:click("#automation-card-au1-pause")
	app:frames(30)
	expect(app:state("calls")).to_contain("pause:au1:on")
	-- (The paused card's Resume: the same row, the other way.)
	app:click("#automation-card-au2-pause")
	app:frames(30)
	expect(app:state("calls")).to_contain("pause:au2:off")
	app:click("#automation-card-au1-delete")
	app:frames(30)
	expect(app:state("calls")).to_contain("delete:au1")
	-- A one-shot that ran is over: there is no row left to pause or delete.
	expect(app:has("#automation-card-au3-pause")).to_be(false)
	expect(app:has("#automation-card-au3-delete")).to_be(false)
	expect(app:error()).to_be(nil)
end)

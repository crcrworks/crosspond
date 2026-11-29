-- A bot's automations in the right sidebar (ADR 0015, issue #31): each row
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

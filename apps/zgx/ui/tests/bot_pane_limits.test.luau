-- A bot's pane, its Thread limits card (issue #406, revised by #453), when the
-- bot already has an override of its own (issue #438): the card reads the bot's
-- flat row (`sessions.Bot.threadLimits`, `{openPerBot?, maxPerTask?}`), so a cap
-- the bot set shows its number and says it is the bot's own, and a cap it left
-- alone says it follows the device's default.
--
-- There is no per-turn cap any more (issue #453): it refused ordinary work — a
-- thread stopped and restarted as another subbot, a `start_task` after a
-- `create_thread` — and the open cap already bounds a runaway loop. The card has
-- two rows, and neither is a number of threads per turn.
--
-- The bug it guards (issue #438): `@account/limits` read the bot's row with the
-- parser it uses for this device's `GetThreadLimits` answer, which is wrapped in
-- `settings`. The flat row has no such field, so every cap read as unset — the
-- pane showed the device's defaults again after a rebuild and, worse, wrote nil
-- for the caps it had not touched, clearing the bot's other overrides.
--
-- On ui/bot_pane_fixture.luau: `test.bot_pane_overridden_limits` gives Ada
-- `{maxPerTask = 20}` over this device's `{6, 12}`, so `openPerBot` is the one
-- cap she follows the device on.

local BODY = "#panel-bot-info-group-limits-body"

local function open(): any
	local app = mount("bot_pane_fixture.luau")
	-- Tall enough for the whole settings stack: Thread limits follows the Model,
	-- Projects and Send-mode cards.
	app:resize(460, 2000)
	app:frames(30)
	app:command("test.bot_pane_overridden_limits")
	app:frames(20)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open the one under test.
	app:click("#panel-bot-info-group-limits")
	app:frames(30)
	return app
end

local function calls(app: any): string
	return (app:state("test_bot_pane_calls") :: any) or ""
end

-- How many lines of the card's body say `text` (a row's own line says whose
-- number it carries, one line per cap).
local function said(app: any, text: string): number
	local n = 0
	for line in (app:tree(BODY) or ""):gmatch("[^\n]+") do
		if line:find(text, 1, true) then
			n += 1
		end
	end
	return n
end

-- A stepper's number, as the field holds it: the spinbutton's own value.
local function number(app: any, id: string): string
	local line = app:tree(`{id} >> role:spinbutton`) or ""
	return string.match(line, '="([%d%.]+)"') or ""
end

test("a bot's thread limits show the numbers it set, and who each one is", function()
	local app = open()
	expect(app:has("#panel-bot-info-group-limits")).to_be(true)
	-- What the bot holds, not the device's defaults: 20 per task.
	expect(number(app, "#panel-bot-info-limits-task")).to_be("20")
	-- The cap she left alone is the device's 6.
	expect(number(app, "#panel-bot-info-limits-open")).to_be("6")
	-- There is no per-turn row: the cap is gone, not hidden.
	expect(app:has("#panel-bot-info-limits-per-turn")).to_be(false)
	-- And each row says whose number it is: the one she set, the one she follows.
	expect(said(app, "This bot's own")).to_be(1)
	expect(said(app, "The device's default (6)")).to_be(1)
	-- An overridden cap can be handed back; the one on the device has no reset.
	expect(app:has("#panel-bot-info-limits-task-reset")).to_be(true)
	expect(app:has("#panel-bot-info-limits-open-reset")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("stepping one cap keeps the bot's other overrides", function()
	local app = open()
	-- `openPerBot` is the cap she follows the device on: a step makes it hers,
	-- and the write still carries the cap she already had.
	app:click('#panel-bot-info-limits-open >> role:button ~"Increase"')
	app:frames(20)
	expect(calls(app)).to_contain("limits:Ada:openPerBot=7:maxPerTask=20")
	-- The row reads back what landed: both are the bot's own now.
	expect(number(app, "#panel-bot-info-limits-open")).to_be("7")
	expect(number(app, "#panel-bot-info-limits-task")).to_be("20")
	expect(said(app, "This bot's own")).to_be(2)
	-- The other cap kept its number through the write, so a later step does
	-- not resend the device's default for it.
	app:click('#panel-bot-info-limits-task >> role:button ~"Increase"')
	app:frames(20)
	expect(calls(app)).to_contain("limits:Ada:openPerBot=7:maxPerTask=21")
	expect(number(app, "#panel-bot-info-limits-open")).to_be("7")
	expect(app:error()).to_be(nil)
end)

test("handing one cap back leaves the bot's other overrides alone", function()
	local app = open()
	-- `maxPerTask` goes back to the device's default (12); `openPerBot` stays
	-- the device's too, because she never set it.
	app:click("#panel-bot-info-limits-task-reset")
	app:frames(20)
	expect(calls(app)).to_contain("limits:Ada:openPerBot=default:maxPerTask=default")
	expect(number(app, "#panel-bot-info-limits-task")).to_be("12")
	expect(said(app, "The device's default (12)")).to_be(1)
	expect(said(app, "The device's default (6)")).to_be(1)
	expect(app:error()).to_be(nil)
end)

-- A bot's pane, its Thread limits card (issue #406), when the bot already has
-- overrides of its own (issue #438): the card reads the bot's flat row
-- (`sessions.Bot.threadLimits`, `{perTurn?, openPerBot?, maxPerTask?}`), so a
-- cap the bot set shows its number and says it is the bot's own, and a cap it
-- left alone says it follows the device's default.
--
-- The bug: `@account/limits` read the bot's row with the parser it uses for this
-- device's `GetThreadLimits` answer, which is wrapped in `settings`. The flat row
-- has no such field, so every cap read as unset — the pane showed the device's
-- defaults again after a rebuild and, worse, wrote nil for the caps it had not
-- touched, clearing the bot's other overrides.
--
-- On ui/bot_pane_fixture.luau: `test.bot_pane_overridden_limits` gives Ada
-- `{perTurn = 5, maxPerTask = 20}` over this device's `{3, 6, 12}`, so
-- `openPerBot` is the one cap she follows the device on.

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
	-- What the bot holds, not the device's defaults: 5 per turn, 20 per task.
	expect(number(app, "#panel-bot-info-limits-per-turn")).to_be("5")
	expect(number(app, "#panel-bot-info-limits-task")).to_be("20")
	-- The one cap she left alone is the device's 6.
	expect(number(app, "#panel-bot-info-limits-open")).to_be("6")
	-- And each row says whose number it is: the two she set, the one she follows.
	expect(said(app, "This bot's own")).to_be(2)
	expect(said(app, "The device's default (6)")).to_be(1)
	-- An overridden cap can be handed back; the one on the device has no reset.
	expect(app:has("#panel-bot-info-limits-per-turn-reset")).to_be(true)
	expect(app:has("#panel-bot-info-limits-task-reset")).to_be(true)
	expect(app:has("#panel-bot-info-limits-open-reset")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("stepping one cap keeps the bot's other overrides", function()
	local app = open()
	-- `openPerBot` is the cap she follows the device on: a step makes it hers,
	-- and the write still carries the two caps she already had.
	app:click('#panel-bot-info-limits-open >> role:button ~"Increase"')
	app:frames(20)
	expect(calls(app)).to_contain("limits:Ada:perTurn=5:openPerBot=7:maxPerTask=20")
	-- The row reads back what landed: all three are the bot's own now.
	expect(number(app, "#panel-bot-info-limits-open")).to_be("7")
	expect(number(app, "#panel-bot-info-limits-per-turn")).to_be("5")
	expect(number(app, "#panel-bot-info-limits-task")).to_be("20")
	expect(said(app, "This bot's own")).to_be(3)
	-- The other two kept their numbers through the write, so a later step does
	-- not resend the device's defaults for them.
	app:click('#panel-bot-info-limits-task >> role:button ~"Increase"')
	app:frames(20)
	expect(calls(app)).to_contain("limits:Ada:perTurn=5:openPerBot=7:maxPerTask=21")
	expect(number(app, "#panel-bot-info-limits-per-turn")).to_be("5")
	expect(app:error()).to_be(nil)
end)

test("handing one cap back leaves the bot's other overrides alone", function()
	local app = open()
	app:click("#panel-bot-info-limits-per-turn-reset")
	app:frames(20)
	-- `perTurn` goes back to the device's default, and `maxPerTask` stays hers.
	expect(calls(app)).to_contain("limits:Ada:perTurn=default:openPerBot=default:maxPerTask=20")
	expect(number(app, "#panel-bot-info-limits-per-turn")).to_be("3")
	expect(said(app, "The device's default (3)")).to_be(1)
	expect(said(app, "This bot's own")).to_be(1)
	expect(number(app, "#panel-bot-info-limits-task")).to_be("20")
	expect(app:error()).to_be(nil)
end)

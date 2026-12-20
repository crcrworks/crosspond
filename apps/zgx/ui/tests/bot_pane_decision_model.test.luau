-- A bot's dedicated decision model (ADR 0091) in the shared detail card: the
-- first group of the card Settings → Bot and the bot pane both draw, separate
-- from the Conversation and Threads model pickers. Unset it says the stage
-- uses the reviewer fallback; a pick writes `SetBotDecisionModel`; clearing it
-- returns to that fallback.
--
-- On ui/bot_pane_fixture.luau (Ada's conversation and her pane).

local function calls(app: TestApp): string
	return app:state("test_bot_pane_calls") or ""
end

local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

local function open_settings(): any
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1600)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	return app
end

test("a bot's decision model group is first and says the reviewer fallback", function()
	local app = open_settings()
	-- It stands above Profile, at the very top of the shared detail card.
	local _, dy = bounds(app, "#panel-bot-info-group-decision-model")
	local _, py = bounds(app, "#panel-bot-info-group-profile")
	expect(dy < py).to_be(true)
	-- Folded, the summary already says what judges the stages today.
	expect(app:has('#panel-bot-info-group-decision-model >> ~"Reviewer fallback"')).to_be(true)
	-- Groups start closed (issue #740): open it for the picker and its note.
	expect(app:has("#panel-bot-info-group-decision-model-body")).to_be(false)
	app:click("#panel-bot-info-group-decision-model")
	app:frames(30)
	expect(app:has("#panel-bot-info-decision-model >> role:button")).to_be(true)
	expect(app:has('#panel-bot-info-decision-model >> ~"Not set — judged stages use the reviewer fallback."')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's decision model pick writes SetBotDecisionModel and shows the model", function()
	local app = open_settings()
	app:click("#panel-bot-info-group-decision-model")
	app:frames(30)
	app:click("#panel-bot-info-decision-model >> role:button")
	app:frames(20)
	app:click('#panel-bot-info-decision-model >> role:option ~"Sonnet 5"')
	app:frames(20)
	expect(calls(app)).to_contain("decision_model:Ada:harness=claude-code:model=sonnet-5")
	-- The row reads back the write (`WatchBots` brings the binding): the
	-- picker names it and the unset fallback note goes.
	expect(app:tree("#panel-bot-info-decision-model")).to_contain("Sonnet 5")
	expect(app:has('#panel-bot-info-decision-model >> ~"Not set — judged stages use the reviewer fallback."')).to_be(false)
	-- Folded again, the summary names the model too.
	app:click("#panel-bot-info-group-decision-model")
	app:frames(20)
	expect(app:has('#panel-bot-info-group-decision-model >> ~"Sonnet 5"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a bot's decision model clears back to the reviewer fallback", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1600)
	app:frames(30)
	app:command("test.bot_pane_decision_model")
	app:frames(20)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- A configured model shows as soon as the card opens.
	expect(app:has('#panel-bot-info-group-decision-model >> ~"Opus 4.5"')).to_be(true)
	app:click("#panel-bot-info-group-decision-model")
	app:frames(30)
	expect(app:tree("#panel-bot-info-decision-model")).to_contain("Opus 4.5")
	app:click("#panel-bot-info-decision-model >> role:button")
	app:frames(20)
	app:click("#panel-bot-info-decision-model-picker-clear")
	app:frames(20)
	expect(calls(app)).to_contain("decision_model:Ada:clear=true")
	-- Cleared: the picker says the fallback and the unset note returns.
	expect(app:has('#panel-bot-info-decision-model >> ~"Not set — judged stages use the reviewer fallback."')).to_be(true)
	app:click("#panel-bot-info-group-decision-model")
	app:frames(20)
	expect(app:has('#panel-bot-info-group-decision-model >> ~"Reviewer fallback"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

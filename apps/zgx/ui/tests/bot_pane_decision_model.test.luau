-- Decision Model and Title Model moved out of the per-bot settings card to the
-- device-wide common card in Settings → Bot. The bot pane draws the same
-- detail card as Settings, so neither group appears there any more — even when
-- a legacy per-bot row still carries a value (read through by the engine).
--
-- On ui/bot_pane_fixture.luau (Ada's conversation and her pane).

local function open_settings(): any
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1600)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	return app
end

test("a bot's pane shows neither decision model nor title model", function()
	local app = open_settings()
	expect(app:has("#panel-bot-info-group-decision-model")).to_be(false)
	expect(app:has("#panel-bot-info-group-title-model")).to_be(false)
	expect(app:has("#panel-bot-info-decision-model")).to_be(false)
	expect(app:has("#panel-bot-info-title-model")).to_be(false)
	-- The rest of the shared detail card is still there.
	expect(app:has("#panel-bot-info-group-profile")).to_be(true)
	expect(app:has("#panel-bot-info-group-model")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a legacy per-bot decision model does not bring the row back", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1600)
	app:frames(30)
	app:command("test.bot_pane_decision_model")
	app:frames(20)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-group-decision-model")).to_be(false)
	expect(app:has("#panel-bot-info-group-title-model")).to_be(false)
	expect(app:error()).to_be(nil)
end)

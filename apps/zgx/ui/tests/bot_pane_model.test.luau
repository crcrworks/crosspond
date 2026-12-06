-- A bot's pane, its Model section (issues #158, #243 and #365): labels and
-- values only.
--
-- The two models this bot sets: what its own conversation runs, and what its
-- worker runs when a thread names no subbot. Which subbot fills a workflow role
-- is the account's list, in Settings → Bots, so no role rows stand here. A
-- thread runs the model of the subbot it was started as (ADR 0046), so the
-- section has no thread-default row and no purpose-label list to read beside
-- it: the pane says nothing about how a model is resolved — that is the docs'
-- to explain, not a row's.
--
-- On ui/bot_pane_fixture.luau (a bot's conversation and its pane).

test("a bot's Model section shows its model and its worker's, and no roles or thread models", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-group-model-body")).to_be(true)
	-- The model the bot's own conversation runs, as the catalog names it.
	expect(app:has('#panel-bot-info-model >> ~"Opus 4.5"')).to_be(true)
	-- The worker's model, under its own part; no role rows, which are the
	-- account's (issue #365).
	expect(app:has("#panel-bot-info-model-part-worker")).to_be(true)
	expect(app:has("#panel-bot-info-worker-model")).to_be(true)
	expect(app:has("#panel-bot-info-role-development-implementer")).to_be(false)
	-- No thread-default row, no purpose labels: a thread's model is its
	-- subbot's configuration, not a setting of the bot's.
	expect(app:has("#panel-bot-info-thread-default")).to_be(false)
	expect(app:has("#panel-bot-info-thread-default-answers")).to_be(false)
	expect(app:has("#panel-bot-info-preset-add")).to_be(false)
	expect(app:has("#panel-bot-info-threads-empty")).to_be(false)
	-- Nothing in the section explains how a model is resolved.
	expect(app:has('#panel-bot-info-model >> ~"A thread started with a purpose label"')).to_be(false)
	expect(app:has('#panel-bot-info-model >> ~"inherited"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

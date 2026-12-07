-- A bot's pane, its Model section (issues #158, #243, #365 and #387): labels and
-- values, in the three parts a person sets.
--
-- **Conversation** is what the bot's own chat runs. **Threads** is what a thread
-- that names no workflow role runs (the row the `worker` holds). **Workflow
-- roles** is what each role runs *for this bot*: the overall setting's answer
-- with the model it resolves to, unless this bot overrode it there — so the pane
-- mirrors the account's page in Settings → Bots by the same item names, and only
-- a row this bot overrode is its own to change.
--
-- On ui/bot_pane_fixture.luau (a bot's conversation and its pane).

test("a bot's Model section has conversation, threads and workflow roles, each a value", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-group-model-body")).to_be(true)
	-- The model the bot's own conversation runs, as the catalog names it.
	expect(app:has('#panel-bot-info-model >> ~"Opus 4.5"')).to_be(true)
	-- The threads model, under its own part.
	expect(app:has("#panel-bot-info-model-part-worker")).to_be(true)
	expect(app:has("#panel-bot-info-worker-model")).to_be(true)
	-- And the workflow roles (issue #387), each with the model it resolves to —
	-- the same item names the account's page uses.
	expect(app:has("#panel-bot-info-model-part-roles")).to_be(true)
	expect(app:has("#panel-bot-info-role-implementer")).to_be(true)
	expect(app:has("#panel-bot-info-role-model-implementer >> role:button")).to_be(true)
	expect(app:tree("#panel-bot-info-role-model-implementer")).to_contain("Fusion")
	-- A role this bot overrides says so, and one it inherits names the layer.
	expect(app:tree("#panel-bot-info-role-model-reviewer")).to_contain("Sonnet 5")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("This bot overrides the overall setting")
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

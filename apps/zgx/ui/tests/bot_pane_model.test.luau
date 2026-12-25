-- A bot's pane, its Model section (issues #158, #243, #365 and #387): labels and
-- values, in the three parts a person sets.
--
-- **Conversation** is what the bot's own chat runs. **Threads** is what a thread
-- that names no workflow role runs (the row the `worker` holds). **Workflow
-- roles** is what each role runs for this bot: its subbot or direct model
-- binding, and the model that role resolves to.
-- The bot's detail card is the shared component Settings → Bot opens too.
--
-- On ui/bot_pane_fixture.luau (a bot's conversation and its pane).

test("a bot's Model section has conversation, threads and workflow roles, each a value", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Every settings group starts closed (issue #740): only its header shows.
	for _, key in { "profile", "model", "limits", "send-mode", "projects", "mcp", "tools", "skills", "memory", "automations" } do
		expect(app:has(`#panel-bot-info-group-{key}`)).to_be(true)
		expect(app:has(`#panel-bot-info-group-{key}-body`)).to_be(false)
	end
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	expect(app:has("#panel-bot-info-group-model-body")).to_be(true)
	-- The model the bot's own conversation runs, as the catalog names it.
	expect(app:has('#panel-bot-info-model >> ~"Opus 4.5"')).to_be(true)
	-- The threads model, under its own part.
	expect(app:has("#panel-bot-info-model-part-worker")).to_be(true)
	expect(app:has("#panel-bot-info-worker-model")).to_be(true)
	-- And the workflow roles (issue #387), each with one picker (subbot tab or
	-- direct model) and only the plain resolved model below it.
	expect(app:has("#panel-bot-info-model-part-roles")).to_be(true)
	expect(app:has("#panel-bot-info-role-implementer")).to_be(true)
	expect(app:has("#panel-bot-info-role-model-implementer")).to_be(true)
	expect(app:has("#panel-bot-info-role-model-reviewer")).to_be(true)
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("claude-code/fusion")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("Threads model")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("→")
	-- The reviewer runs its own subbot's model, with the bot's Own badge.
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("claude-code/sonnet-5")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("Subbot's own model")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("→")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("Own")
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

test("Conversation and Threads pickers hide the Subbot tab", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1800)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	for _, id in { "panel-bot-info-model", "panel-bot-info-worker-model" } do
		app:click(`#{id} >> role:button`)
		app:frames(20)
		if app:has(`#{id} >> .folded`) then
			app:click(`#{id} >> .folded`)
			app:frames(20)
		end
		local tree = app:tree(`#{id}`)
		expect(tree).to_contain("tab")
		expect(tree).never.to_contain('tab "Subbot"')
		app:key("Escape")
		app:frames(10)
		app:key("Escape")
		app:frames(10)
	end
	expect(app:error()).to_be(nil)
end)

-- A bot's pane, its Workflow roles part (issues #387, #642 and #689): the roles
-- belong to this bot, so its own detail card is where each role's subbot is
-- bound. Settings → Workflow lists only template role names; the old
-- account-wide role section in Settings → Bot is gone, and a role has no model
-- picker — its model comes from its subbot or the bot's threads model.
--
-- A row this bot sets is its own to change; one it leaves unset names the layer
-- that answered (the threads model or the subbot's own model). Choosing the bot
-- itself clears the subbot.
--
-- On ui/bot_pane_fixture.luau: `implementer` names no subbot or model (threads
-- model Fusion) and `reviewer` is Ada's own (subbot s11, its own model Sonnet 5).

local function calls(app: TestApp): string
	return app:state("test_bot_pane_calls")
end

test("a bot's workflow roles show the model each resolves to, and which layer answered", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	expect(app:has("#panel-bot-info-model-part-roles")).to_be(true)
	-- The threads model, said with its layer: no subbot means the bot itself.
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("the threads model → claude-code/fusion")
	expect(app:tree("#panel-bot-info-role-subbot-implementer")).to_contain("The bot itself")
	-- The reviewer runs its own subbot's model, said with that layer.
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("the subbot's own model → claude-code/sonnet-5")
	expect(app:error()).to_be(nil)
end)

test("a bot's roles have no model picker; subbot binding alone is changed here", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	-- No per-role model picker in the Workflow roles part (issue #689).
	expect(app:has("#panel-bot-info-role-model-implementer")).to_be(false)
	expect(app:has("#panel-bot-info-role-model-reviewer")).to_be(false)
	-- Clearing the reviewer's subbot hands the role back to the bot itself,
	-- which falls to this bot's threads model.
	app:click("#panel-bot-info-role-subbot-reviewer >> role:button")
	app:frames(20)
	app:click('#panel-bot-info-role-subbot-reviewer >> role:menuitem "The bot itself"')
	app:frames(20)
	expect(calls(app)).to_contain("role:role=reviewer:bot=Ada:clearSubbot=true")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("the threads model → claude-code/fusion")
	expect(app:error()).to_be(nil)
end)

test("a bot's role subbot is the same item, and overriding it writes only that bot", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2400)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	-- The bot itself is the first choice and what the row shows while no subbot
	-- is bound.
	expect(app:tree("#panel-bot-info-role-subbot-implementer")).to_contain("The bot itself")
	app:click("#panel-bot-info-role-subbot-implementer >> role:button")
	app:frames(20)
	-- What each one is for comes before what it runs (issue #452): a role picker
	-- chooses a specialist, and a name alone says little.
	expect(app:tree()).to_contain("Reviews a diff, never the author.")
	-- (The menu lists this profile's subbots; `Ada's reviewer` is one of them.)
	app:click("#panel-bot-info-role-subbot-implementer >> role:menuitem ~\"Ada's reviewer\"")
	app:frames(20)
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:subbot=s11")
	expect(app:error()).to_be(nil)
end)

test("a bot with no workflow shows no role rows, only the empty state", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:command("test.bot_pane_no_roles")
	app:frames(20)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	expect(app:has("#panel-bot-info-model-part-roles")).to_be(true)
	expect(app:has("#panel-bot-info-role-implementer")).to_be(false)
	expect(app:has("#panel-bot-info-role-reviewer")).to_be(false)
	expect(app:has("#panel-bot-info-role-triage")).to_be(false)
	expect(app:tree()).to_contain("No workflow names a role yet")
	expect(app:error()).to_be(nil)
end)

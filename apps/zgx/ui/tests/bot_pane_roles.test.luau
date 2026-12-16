-- A bot's pane, its Workflow roles part (issues #387 and #642): the roles
-- belong to this bot, so its own detail card is where each role's subbot and
-- model are bound. Settings → Workflow lists only template role names; the
-- old account-wide role section in Settings → Bot is gone.
--
-- A row this bot sets is its own to change; one it leaves unset names the layer
-- that answered (the threads model or the subbot's own model). Clearing a model
-- hands it back to the threads model; choosing the bot itself clears the subbot.
--
-- On ui/bot_pane_fixture.luau: `implementer` names no subbot or model (threads
-- model Fusion) and `reviewer` is Ada's own (subbot s11, Sonnet 5).

local function calls(app: TestApp): string
	return app:state("test_bot_pane_calls")
end

-- Open a role's model picker: the composer's own (ds.ModelSetting), so a picker
-- showing a model opens folded onto it and is opened out to pick another.
local function open(app: TestApp, handle: string)
	app:click(`{handle} >> role:button`)
	app:frames(20)
	if app:has(`{handle} >> .folded`) then
		app:click(`{handle} >> .folded`)
		app:frames(20)
	end
end

test("a bot's workflow roles show the model each resolves to, and which layer answered", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-model-part-roles")).to_be(true)
	-- The threads model, said with its layer: no subbot means the bot itself.
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("the threads model → claude-code/fusion")
	expect(app:tree("#panel-bot-info-role-subbot-implementer")).to_contain("The bot itself")
	-- Ada's own role says so.
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("This bot sets this role itself.")
	expect(app:error()).to_be(nil)
end)

test("a bot's role override is written for that bot alone, and cleared back to the threads model", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- An override on the role every bot inherits: the write names Ada, so no
	-- other bot's implementer moves. (The row's current model is the account's
	-- Fusion; the agent's tab narrows the list to the models to pick from.)
	open(app, "#panel-bot-info-role-model-implementer")
	app:click('#panel-bot-info-role-model-implementer >> role:tab "Claude Code"')
	app:frames(10)
	app:click('#panel-bot-info-role-model-implementer >> role:option ~"Sonnet 5"')
	app:frames(20)
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:harness=claude-code:model=sonnet-5")
	-- The card follows the listing: the row now says it is Ada's own.
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("This bot sets this role itself.")
	-- Clearing it hands the role back to the threads model.
	open(app, "#panel-bot-info-role-model-implementer")
	app:click("#panel-bot-info-role-model-implementer-clear")
	app:frames(20)
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:clearModel=true")
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("the threads model → claude-code/fusion")
	expect(app:error()).to_be(nil)
end)

test("a bot's role subbot is the same item, and overriding it writes only that bot", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2400)
	app:frames(30)
	app:click("#panel-bot-info-gear")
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

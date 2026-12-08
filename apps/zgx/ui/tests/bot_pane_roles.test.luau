-- A bot's pane, its Workflow roles part (issue #387): the same items the
-- account's Settings → Bots page shows — a role and the model it runs — with the
-- value a run of *this bot* resolves to.
--
-- A row this bot overrode is its own to change; one it inherits names the layer
-- that answered (the overall setting, or the threads model) and holds no value of
-- the bot's, so a person changes the overall setting once rather than per bot.
-- Clearing an override hands the role back to the account's answer — the pane
-- then reads that model again, never the one the card last showed.
--
-- On ui/bot_pane_fixture.luau: `implementer` inherits (the account's Fusion) and
-- `reviewer` is Ada's own (Sonnet 5).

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
	-- The account's answer, said with its layer; the row holds no value of the
	-- bot's own (the write it would make is an override, not the setting).
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("The overall setting → claude-code/fusion")
	-- Ada's override says so, and clearing it is what makes the row hers again.
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("shared implementer")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("This bot overrides the overall setting.")
	expect(app:error()).to_be(nil)
end)

test("a bot's role override is written for that bot alone, and cleared back to the account's answer", function()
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
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("This bot overrides the overall setting.")
	-- Clearing it hands the role back: the menu's own clear takes the override
	-- away (only it — the account's answer stays where it is), and the card
	-- reads the account's model again.
	open(app, "#panel-bot-info-role-model-implementer")
	app:click("#panel-bot-info-role-model-implementer-clear")
	app:frames(20)
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:clearModel=true")
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("The overall setting → claude-code/fusion")
	expect(app:error()).to_be(nil)
end)

test("a bot's role subbot is the same item, and overriding it writes only that bot", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2400)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The overall setting's subbot is the first choice and what the row shows
	-- while this bot names nobody of its own.
	expect(app:tree("#panel-bot-info-role-subbot-implementer")).to_contain("The overall setting (shared implementer)")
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

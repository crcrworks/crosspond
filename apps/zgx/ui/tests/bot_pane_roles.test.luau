-- A bot's pane, its Workflow roles part (issues #387, #642, #689 and the
-- single-picker follow-up): the roles belong to this bot, so its own detail
-- card is where each role is bound. Settings → Workflow lists only template
-- role names. Each role has one picker: its opt-in Subbot tab chooses a named
-- subbot (whose own model configuration then answers), the model tabs choose a
-- direct model for the bot itself (with reasoning), and the reset row clears
-- both to inherit the layer below.
--
-- A row this bot sets is its own to change; below the picker it shows only the
-- plain resolved model (never a source layer or arrow). Selecting a subbot
-- clears any direct model override; selecting a direct model clears the subbot
-- identity.
--
-- On ui/bot_pane_fixture.luau: `implementer` names no subbot or model (threads
-- model Fusion) and `reviewer` is Ada's own (subbot s11, its own model Sonnet 5).

local function calls(app: TestApp): string
	return app:state("test_bot_pane_calls")
end

local function open_model_group(app: any)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
end

test("a bot's workflow roles show the model each resolves to", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	open_model_group(app)
	expect(app:has("#panel-bot-info-model-part-roles")).to_be(true)
	-- The threads model, plain: no subbot means the bot itself.
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("claude-code/fusion")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("Threads model")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("→")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("Own")
	expect(app:tree("#panel-bot-info-role-model-implementer")).to_contain("The bot itself")
	-- The reviewer runs its own subbot's model: the picker already names it, so
	-- it appears once (no source label, arrow, or repeated model below).
	local reviewer = app:tree("#panel-bot-info-role-reviewer")
	expect(reviewer).to_contain("claude-code/sonnet-5")
	expect(select(2, string.gsub(reviewer, "claude%-code/sonnet%-5", ""))).to_be(1)
	expect(reviewer).never.to_contain("Subbot's own model")
	expect(reviewer).never.to_contain("→")
	expect(reviewer).to_contain("Own")
	expect(app:tree("#panel-bot-info-role-model-reviewer")).to_contain("Ada's reviewer")
	expect(app:error()).to_be(nil)
end)

test("a bot's role picker resets both subbot and direct model to inherit", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	open_model_group(app)
	-- The old separate subbot select is gone; one picker serves the role.
	expect(app:has("#panel-bot-info-role-subbot-reviewer")).to_be(false)
	expect(app:has("#panel-bot-info-role-model-reviewer")).to_be(true)
	-- Clearing the reviewer's subbot hands the role back to the bot itself,
	-- which falls to this bot's threads model.
	app:click('#panel-bot-info-role-model-reviewer >> role:button')
	app:frames(20)
	expect(app:has('#panel-bot-info-role-model-reviewer >> role:tab "Subbot"')).to_be(true)
	-- Only the footer's `× The bot itself` reset row: no duplicate list row.
	expect(app:has('#panel-bot-info-role-model-reviewer >> role:option "The bot itself"')).to_be(false)
	expect(app:has('#panel-bot-info-role-model-reviewer >> role:button "The bot itself"')).to_be(true)
	app:click('#panel-bot-info-role-model-reviewer >> role:button "The bot itself"')
	app:frames(20)
	expect(calls(app)).to_contain("role:role=reviewer:bot=Ada:clearSubbot=true:clearModel=true")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("claude-code/fusion")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("Threads model")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("→")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("Own")
	expect(app:error()).to_be(nil)
end)

test("a bot's role subbot is the same item, and overriding it writes only that bot", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2400)
	open_model_group(app)
	-- The bot itself is what the row shows while no subbot is bound.
	expect(app:tree("#panel-bot-info-role-model-implementer")).to_contain("The bot itself")
	app:click('#panel-bot-info-role-model-implementer >> role:button')
	app:frames(20)
	if app:has('#panel-bot-info-role-model-implementer >> .folded') then
		app:click('#panel-bot-info-role-model-implementer >> .folded')
		app:frames(20)
	end
	app:click('#panel-bot-info-role-model-implementer >> role:tab "Subbot"')
	app:frames(20)
	-- What each one is for comes before what it runs (issue #452): a role picker
	-- chooses a specialist, and a name alone says little.
	expect(app:tree("#panel-bot-info-role-model-implementer")).to_contain("Reviews a diff, never the author.")
	expect(app:tree("#panel-bot-info-role-model-implementer")).to_contain("claude-code/sonnet-5")
	-- (The tab lists this profile's subbots; `Ada's reviewer` is one of them.)
	app:click('#panel-bot-info-role-model-implementer >> role:option ~"Ada\'s reviewer"')
	app:frames(20)
	-- The subbot's own model answers: any stale direct model override is cleared
	-- in the same write.
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:subbot=s11:clearModel=true")
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("claude-code/sonnet-5")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("Subbot's own model")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("→")
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("Own")
	expect(app:error()).to_be(nil)
end)

test("a bot's role direct model clears the subbot and offers its reasoning", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2400)
	open_model_group(app)
	app:set_state("test_bot_pane_calls", "")
	app:click('#panel-bot-info-role-model-reviewer >> role:button')
	app:frames(20)
	-- A subbot is bound, so its reasoning is not exposed here: choose a direct
	-- model from the agent's tab instead.
	app:click('#panel-bot-info-role-model-reviewer >> role:tab "Claude Code"')
	app:frames(20)
	app:click('#panel-bot-info-role-model-reviewer >> role:option ~"Opus 4.5"')
	app:frames(20)
	-- The direct model runs as the bot itself: clearSubbot in the same write.
	expect(calls(app)).to_contain("role:role=reviewer:bot=Ada:harness=claude-code:model=opus-4.5:clearSubbot=true")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("Opus 4.5")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("Bot override")
	expect(app:tree("#panel-bot-info-role-reviewer")).never.to_contain("→")
	expect(app:tree("#panel-bot-info-role-reviewer")).to_contain("Own")
	-- The direct model's reasoning slider is available (the subbot is gone).
	app:click('#panel-bot-info-role-model-reviewer >> role:button')
	app:frames(20)
	expect(app:has('#panel-bot-info-role-model-reviewer >> ~"REASONING"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("switching a role from a direct model to a subbot clears the stale override", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 2400)
	open_model_group(app)
	app:set_state("test_bot_pane_calls", "")
	-- Pin a direct model first.
	app:click('#panel-bot-info-role-model-implementer >> role:button')
	app:frames(20)
	app:click('#panel-bot-info-role-model-implementer >> role:option ~"Opus 4.5"')
	app:frames(20)
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:harness=claude-code:model=opus-4.5:clearSubbot=true")
	-- Then switch the role to a named subbot: the model override goes with the
	-- same write, and its reasoning slider is not exposed for the subbot.
	app:click('#panel-bot-info-role-model-implementer >> role:button')
	app:frames(20)
	app:click('#panel-bot-info-role-model-implementer >> .folded')
	app:frames(20)
	app:click('#panel-bot-info-role-model-implementer >> role:tab "Subbot"')
	app:frames(10)
	app:click('#panel-bot-info-role-model-implementer >> role:option ~"Ada\'s reviewer"')
	app:frames(20)
	expect(calls(app)).to_contain("role:role=implementer:bot=Ada:subbot=s11:clearModel=true")
	app:click('#panel-bot-info-role-model-implementer >> role:button')
	app:frames(20)
	expect(app:has('#panel-bot-info-role-model-implementer >> ~"REASONING"')).to_be(false)
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("claude-code/sonnet-5")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("Subbot's own model")
	expect(app:tree("#panel-bot-info-role-implementer")).never.to_contain("→")
	expect(app:tree("#panel-bot-info-role-implementer")).to_contain("Own")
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

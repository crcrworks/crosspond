-- The opt-in Subbot tab: shown only where subbots are accepted, listing the
-- usable subbots with their effective model, mutually exclusive with a direct
-- model pick, and absent (not disabled) from standard and Decision pickers.
local function settle(app: any)
	app:frames(30)
end

local function calls(app: any): { string }
	return (app:state("subbot_calls") :: any) or {}
end

local function open_role(app: any)
	settle(app)
	app:click('#subbot-picker >> role:button "Role"')
	settle(app)
	if app:has("#subbot-picker >> .folded") then
		app:click("#subbot-picker >> .folded")
		settle(app)
	end
end

test("the Subbot tab is opt-in and lists subbots with their effective model", function()
	local app = mount("picker_subbot_fixture.luau")
	app:resize(900, 700)
	open_role(app)
	expect(app:has('#subbot-picker >> role:tab "Subbot"')).to_be(true)
	app:click('#subbot-picker >> role:tab "Subbot"')
	settle(app)
	-- The effective model is said beside what the subbot is for.
	expect(app:tree("#subbot-picker")).to_contain("Follows Ada's model")
	expect(app:tree("#subbot-picker")).to_contain("claude-code/sonnet-5")
	expect(app:has('#subbot-picker >> role:option ~"reviewer"')).to_be(true)
	-- The tab has no `The bot itself` list row: the footer's reset row is the
	-- only one.
	expect(app:has('#subbot-picker >> role:option "The bot itself"')).to_be(false)
	expect(app:has('#subbot-picker >> role:button "The bot itself"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a subbot row wears its effective model's harness mark, or the robot when none resolves", function()
	local app = mount("picker_subbot_fixture.luau")
	app:resize(900, 700)
	open_role(app)
	app:click('#subbot-picker >> role:tab "Subbot"')
	settle(app)
	-- The writer runs Factory Droid (`acp.factory-droid`): its row draws that
	-- agent's mark, as a model row in the same harness does.
	expect(app:has('#subbot-picker >> role:option ~"writer" >> .registry-mark-glyph')).to_be(true)
	-- The reviewer follows a model this fixture cannot resolve to a harness:
	-- no mark from another agent, the robot instead.
	expect(app:has('#subbot-picker >> role:option ~"reviewer" >> .registry-mark-glyph')).to_be(false)
	expect(app:has('#subbot-picker >> role:option ~"implementer" >> .registry-mark-glyph')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a standard or Decision picker hides the Subbot tab completely", function()
	local app = mount("picker_subbot_fixture.luau")
	app:resize(900, 700)
	settle(app)
	app:click('#plain-picker >> role:button "Model"')
	settle(app)
	expect(app:has("#plain-picker >> role:tab")).to_be(true)
	expect(app:has('#plain-picker >> role:tab "Subbot"')).to_be(false)
	app:click('#decision-picker >> role:button "Model"')
	settle(app)
	expect(app:has('#decision-picker >> role:tab "Decision Model"')).to_be(true)
	expect(app:has('#decision-picker >> role:tab "Subbot"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("picking a subbot clears the direct model and hides the reasoning slider", function()
	local app = mount("picker_subbot_fixture.luau")
	app:resize(900, 700)
	app:set_state("subbot_model", "mock/mock-1")
	app:set_state("subbot_effort", "high")
	open_role(app)
	-- A direct model has its reasoning.
	expect(app:has('#subbot-picker >> ~"REASONING"')).to_be(true)
	app:click('#subbot-picker >> role:tab "Subbot"')
	settle(app)
	app:click('#subbot-picker >> role:option ~"implementer"')
	settle(app)
	expect(app:state("subbot_model")).to_be_nil()
	expect(app:state("subbot_id")).to_be("s2")
	expect(app:tree("#subbot-picker")).to_contain("implementer")
	expect(app:tree("#subbot-picker")).never.to_contain("REASONING")
	expect(calls(app)).to_contain("subbot:s2")
	expect(app:error()).to_be(nil)
end)

test("picking a direct model clears the subbot, and the default row resets to inherit", function()
	local app = mount("picker_subbot_fixture.luau")
	app:resize(900, 700)
	app:set_state("subbot_id", "s1")
	open_role(app)
	app:click('#subbot-picker >> role:tab "Subbot"')
	settle(app)
	app:click('#subbot-picker >> role:button "The bot itself"')
	settle(app)
	expect(app:state("subbot_id")).to_be(nil)
	expect(app:state("subbot_model")).to_be_nil()
	expect(calls(app)).to_contain("subbot:nil")
	-- A direct model pick clears the subbot and keeps its reasoning capability.
	app:set_state("subbot_id", "s1")
	open_role(app)
	app:click('#subbot-picker >> role:tab "Mock"')
	settle(app)
	app:click('#subbot-picker >> role:option "Mock 1"')
	settle(app)
	expect(app:state("subbot_id")).to_be(nil)
	expect(app:state("subbot_model")).to_be("mock/mock-1")
	expect(calls(app)).to_contain("model:mock/mock-1")
	expect(app:error()).to_be(nil)
end)

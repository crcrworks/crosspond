-- Capability-flagged model pickers: a standard-only picker (chat, Conversation,
-- Threads) keeps Decision models listed but disabled; the Decision Model
-- picker offers both kinds. On ui/picker_kinds_fixture.luau.
--
-- A decision harness is one model with several providers: the tab reads
-- Decision Model (the harness's name) and its rows are the providers' models —
-- Gemini Decision 2 and Jev (jev-latest), both Decision models.
local function settle(app: any)
	app:frames(30)
end

test("a standard picker disables a Decision model and keeps its row", function()
	local app = mount("picker_kinds_fixture.luau")
	app:resize(900, 700)
	settle(app)
	app:click('#standard-picker >> role:button "Model"')
	settle(app)
	app:click(".folded")
	settle(app)
	expect(app:has('#standard-picker >> role:tab "Decision Model"')).to_be(true)
	app:click('#standard-picker >> role:tab "Decision Model"')
	settle(app)
	expect(app:has('#standard-picker >> role:option "Gemini Decision 2"')).to_be(true)
	-- Visible, but not a pick.
	app:click('#standard-picker >> role:option "Gemini Decision 2"')
	settle(app)
	expect(app:state("kinds_standard_model")).to_be("mock/mock-1")
	app:set_state("kinds_standard_model", "gemini-decision/gemini-decision-2")
	settle(app)
	expect(app:state("kinds_standard_model")).to_be("gemini-decision/gemini-decision-2")
	expect(app:error()).to_be(nil)
end)

test("a standard picker lists the new provider's row and disables it too", function()
	local app = mount("picker_kinds_fixture.luau")
	app:resize(900, 700)
	settle(app)
	app:click('#standard-picker >> role:button "Model"')
	settle(app)
	app:click(".folded")
	settle(app)
	app:click('#standard-picker >> role:tab "Decision Model"')
	settle(app)
	-- The second provider of the same harness: visible beside Gemini's row,
	-- and no more a conversation model than it.
	expect(app:has('#standard-picker >> role:option "Jev (jev-latest)"')).to_be(true)
	app:click('#standard-picker >> role:option "Jev (jev-latest)"')
	settle(app)
	expect(app:state("kinds_standard_model")).to_be("mock/mock-1")
	expect(app:error()).to_be(nil)
end)

test("the Decision Model picker offers standard models alongside Decision models", function()
	local app = mount("picker_kinds_fixture.luau")
	app:resize(900, 700)
	settle(app)
	app:click('#decision-picker >> role:button "Model"')
	settle(app)
	app:click('#decision-picker >> role:tab "Decision Model"')
	settle(app)
	app:click('#decision-picker >> role:option "Gemini Decision 2"')
	settle(app)
	expect(app:state("kinds_decision_model")).to_be("gemini-decision/gemini-decision-2")
	-- A decision binding may name the other provider's model too.
	app:click('#decision-picker >> .folded')
	settle(app)
	app:click('#decision-picker >> role:tab "Decision Model"')
	settle(app)
	app:click('#decision-picker >> role:option "Jev (jev-latest)"')
	settle(app)
	expect(app:state("kinds_decision_model")).to_be("gemini-decision/jev-latest")
	-- The same picker still offers the standard model too.
	app:click('#decision-picker >> .folded')
	settle(app)
	app:click('#decision-picker >> role:tab "Mock"')
	settle(app)
	app:click('#decision-picker >> role:option "Mock 1"')
	settle(app)
	expect(app:state("kinds_decision_model")).to_be("mock/mock-1")
	expect(app:error()).to_be(nil)
end)

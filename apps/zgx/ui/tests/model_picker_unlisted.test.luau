-- An agent configured here that lists no models is still a tab of the
-- picker, saying why (signed out, its command not installed, nothing to
-- offer): left out of the tabs, it read as if it were never set up (issue
-- 196). And one that lists its models in place stops saying why. On the
-- picker in ui/picker_unlisted_fixture.luau.

local function settle(app: any)
	app:frames(30)
end

-- Opened out on the chosen model's agent (Claude Code).
local function open(app: any)
	app:click('role:button "Model"')
	settle(app)
	app:click(".folded")
	settle(app)
end

test("every agent configured is a tab, one with no models saying why", function()
	local app = mount("picker_unlisted_fixture.luau")
	app:resize(600, 700)
	settle(app)
	open(app)
	-- All four, as tabs: the signed-out one and the missing one too.
	for _, agent in { "Claude Code", "OpenCode", "Hermes", "Devin" } do
		expect(app:has(`role:tab "{agent}"`)).to_be(true)
	end
	expect(app:count("role:option")).to_be(2)

	-- OpenCode: its tab opens, and says what to do about it.
	app:click('role:tab "OpenCode"')
	settle(app)
	expect(app:count("role:option")).to_be(0)
	expect(app:has('role:option ~"Grok"')).to_be(false)
	expect(app:has('"Sign in to OpenCode to see its models"')).to_be(true)
	-- The search says whose it looks in.
	expect(app:has('role:textbox "Search" >> "Search OpenCode models…"')).to_be(true)

	-- Hermes: its command isn't installed.
	app:click('role:tab "Hermes"')
	settle(app)
	expect(app:has('"Hermes isn’t installed on this Mac"')).to_be(true)

	-- Devin: no word from the host, so none to offer.
	app:click('role:tab "Devin"')
	settle(app)
	expect(app:has('"Devin has none to offer"')).to_be(true)

	-- Signed in while the picker is open (the host looks the catalog up
	-- again, its list in place): OpenCode's tab lists its models, and stops
	-- saying why.
	local harnesses = app:state("test_picker_harnesses") :: { any }
	local listed = {}
	for _, h in harnesses do
		local c = table.clone(h)
		if c.id == "opencode" then
			c.note = nil
		end
		table.insert(listed, c)
	end
	app:set_state("test_picker_harnesses", listed)
	local models = app:state("test_picker_models") :: { any }
	local signed_in = table.clone(models)
	table.insert(signed_in, { value = "opencode/grok", label = "Grok", harness = "opencode" })
	app:set_state("test_picker_models", signed_in)
	settle(app)
	app:click('role:tab "OpenCode"')
	settle(app)
	expect(app:has('role:option "Grok"')).to_be(true)
	expect(app:has('role:textbox "Search" >> "Search OpenCode models…"')).to_be(true)
	expect(app:has('"Sign in to OpenCode to see its models"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("the tabs' agents are laid out as the picker's, one with no models too", function()
	local app = mount("picker_unlisted_fixture.luau")
	app:resize(600, 700)
	settle(app)
	open(app)
	-- A tab with nothing under it is still the tab's own width and place: it
	-- opens, closes and opens again, never a strip without it.
	app:click('role:tab "Hermes"')
	settle(app)
	app:click('role:tab "Claude Code"')
	settle(app)
	expect(app:count("role:option")).to_be(2)
	app:click('role:tab "Hermes"')
	settle(app)
	expect(app:count("role:option")).to_be(0)
	expect(app:has('"Hermes isn’t installed on this Mac"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

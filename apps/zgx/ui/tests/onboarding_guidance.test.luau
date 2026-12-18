-- Onboarding's Your agents step when no coding agent can answer yet: it
-- says why (none installed, all switched off, or none signed in), offers
-- Check again, and keeps Continue back — Skip for now is the explicit way
-- past it, so setup never walks on silently to a Settings bot that can't
-- reply (issue #752). On ui/providers_fixture.luau.

local function settle(app: any)
	app:frames(30)
end

local function shows(app: any, text: string): boolean
	return app:tree():find(text, 1, true) ~= nil
end

test("onboarding Your agents guides to install and sign in when no agent can answer", function()
	local app = mount("providers_fixture.luau")
	app:resize(680, 500)
	settle(app)

	-- Codex is signed in: Continue goes on and there is no warning.
	expect(app:tree('role:button "Continue"')).never.to_contain("disabled")
	expect(shows(app, "Sign in to an agent")).to_be(false)

	-- Every agent signed out: guidance says so, Skip is the way past it.
	app:command("clear_accounts")
	settle(app)
	expect(shows(app, "Sign in to an agent")).to_be(true)
	expect(app:tree('role:button "Continue"')).to_contain("disabled")
	expect(app:has('role:button "Skip for now"')).to_be(true)
	local before = app:state("loads") :: number
	app:click('role:button "Check again"')
	settle(app)
	expect(app:state("loads")).to_be(before + 1)

	-- Every agent switched off.
	app:command("turn_off_all")
	settle(app)
	expect(shows(app, "Turn an agent on")).to_be(true)
	expect(app:tree('role:button "Continue"')).to_contain("disabled")

	-- Nothing installed: the install rows and the install guidance.
	app:command("uninstall_all")
	settle(app)
	expect(shows(app, "Install a coding agent")).to_be(true)
	expect(shows(app, "Install an agent")).to_be(true)
	expect(app:tree('role:button "Continue"')).to_contain("disabled")
	expect(app:has('role:button "Skip for now"')).to_be(true)
end)

test("onboarding ending says which agent is missing and when one is ready", function()
	local app = mount("onboarding_done_fixture.luau")
	app:resize(680, 500)
	settle(app)

	-- Installed but not signed in: the ending says so, and where to fix it.
	expect(shows(app, "No coding agent is signed in yet")).to_be(true)
	expect(shows(app, "Settings → Providers")).to_be(true)

	app:command("install")
	settle(app)
	expect(shows(app, "No coding agent is installed yet")).to_be(true)
	expect(shows(app, "Settings → Providers")).to_be(true)

	app:command("ready")
	settle(app)
	expect(shows(app, "Coding agent ready")).to_be(true)
	expect(shows(app, "Signed in: Claude Code")).to_be(true)
	expect(shows(app, "Settings → Providers")).to_be(false)
end)

test("onboarding Your agents counts ACP registry agents without drawing them in mark-only rows", function()
	local app = mount("providers_fixture.luau")
	app:resize(680, 500)
	settle(app)

	-- Offered as one of the agents to install (no mark): the install list
	-- still renders the mark agents, and the registry agent is not one of
	-- them (ProviderCard.InstallRow draws a mark only).
	app:command("registry_uninstalled")
	settle(app)
	expect(shows(app, "Install a coding agent")).to_be(true)
	expect(shows(app, "Claude Code")).to_be(true)
	expect(shows(app, "Example ACP")).to_be(false)

	-- Installed and signed in it counts as ready (the step goes on), though
	-- its mark-less card isn't drawn as a mark agent's.
	app:command("registry_ready")
	settle(app)
	expect(shows(app, "1 agent is ready to use")).to_be(true)
	expect(shows(app, "Example ACP")).to_be(false)
end)

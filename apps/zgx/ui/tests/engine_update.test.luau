-- An engine older than the one on disk: started again at once when it's
-- this app's and idle; offered ("Restart to update") when it's this app's
-- and busy; someone else's is never restarted on its own, but its chip
-- asks first and then restarts it. On the chip in
-- ui/engine_update_fixture.luau.

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	local tries = math.ceil((ms or 15000) / 50)
	for _ = 1, tries do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function open(): any
	local app = mount("engine_update_fixture.luau")
	app:frames(10)
	expect(app:error()).to_be_nil()
	return app
end

test("current: nothing shown, nothing restarted", function()
	local app = open()
	app:set_state("engine.update", { stale = false, ours = true })
	app:frames(10)
	expect(app:has("#engine-update")).to_be(false)
	expect(app:state("test_engine_restarts")).to_be(0)
end)

test("stale, this app's and idle: started again at once, nothing shown", function()
	local app = open()
	app:set_state("engine.update", { stale = true, ours = true })
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
	app:frames(10)
	expect(app:has("#engine-update")).to_be(false)
end)

test("stale, this app's and busy: offered, restarted only when asked", function()
	local app = open()
	app:set_state("test_engine_chats", { { id = "c1", title = "Working", device = "mac", status = "working", updated = 1, created = 1 } })
	app:frames(5)
	app:set_state("engine.update", { stale = true, ours = true })
	expect(app:wait('role:button "Restart to update"', { timeout_ms = 15000 })).to_be(true)
	expect(app:state("test_engine_restarts")).to_be(0)
	app:click('role:button "Restart to update"')
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
end)

test("stale, someone else's: asks first, then restarts on confirmation", function()
	local app = open()
	app:set_state("engine.update", { stale = true, ours = false })
	expect(app:wait('"Engine out of date"', { timeout_ms = 15000 })).to_be(true)
	-- Pressing the chip asks; nothing restarts yet.
	app:click("#engine-update")
	expect(app:wait('"Restart the engine?"', { timeout_ms = 15000 })).to_be(true)
	app:frames(20)
	expect(app:state("test_engine_restarts")).to_be(0)
	-- Cancel leaves it running and the chip still there.
	app:click('role:button "Cancel"')
	app:frames(20)
	expect(app:state("test_engine_restarts")).to_be(0)
	expect(app:has("#engine-update")).to_be(true)
	-- Press and confirm: the restart is asked.
	app:click("#engine-update")
	expect(app:wait('role:button "Restart engine"', { timeout_ms = 15000 })).to_be(true)
	app:frames(20)
	expect(app:state("test_engine_restarts")).to_be(0)
	app:click('role:button "Restart engine"')
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
end)

test("stale, someone else's: a failed restart says why in the dialog", function()
	local app = open()
	app:set_state("test_engine_restart_error", "the binary is missing")
	app:set_state("engine.update", { stale = true, ours = false })
	expect(app:wait("#engine-update", { timeout_ms = 15000 })).to_be(true)
	app:click("#engine-update")
	expect(app:wait('role:button "Restart engine"', { timeout_ms = 15000 })).to_be(true)
	app:frames(20)
	app:click('role:button "Restart engine"')
	expect(eventually(app, function(): boolean
		return app:has('"the binary is missing"')
	end)).to_be(true)
	-- The dialog stays open for another try, and the chip is back after cancel.
	expect(app:has('role:button "Restart engine"')).to_be(true)
	app:click('role:button "Cancel"')
	app:frames(20)
	expect(app:has("#engine-update")).to_be(true)
end)

-- The beta's check: an engine that doesn't serve this interface (the stable
-- app's, from before the beta) is started again into the bundle's at once
-- when idle, as a stale one of this app's is; one that still can't, once
-- restarted, says Crosspond needs a newer engine and leads to About & updates.
test("an engine too old for this interface: restarted, then the way back to Stable", function()
	local app = open()
	app:set_state("engine.interface", { supported = false })
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
	expect(app:wait('role:button "This Crosspond needs a newer engine"', { timeout_ms = 15000 })).to_be(true)
	expect(app:state("test_engine_restarts")).to_be(1)
	-- A newer engine serves it: nothing shown.
	app:set_state("engine.interface", { supported = true })
	app:frames(10)
	expect(app:has("#engine-update")).to_be(false)
end)

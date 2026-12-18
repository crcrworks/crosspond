-- Generic approval cards in the composer (issue #745): Always allow is offered
-- only when the structured approval says it can be granted, sends the grant
-- request, and multiple pending cards show their counts and can be stepped
-- through one at a time.

local function settle(app: any)
	app:frames(30)
end

local function open(app: any, id: string)
	app:command(`go_{id}`)
	settle(app)
end

test("a grantable approval offers Always allow and sends the grant decision", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	open(app, "s1")
	app:command("ask_approval_grantable")
	settle(app)
	expect(app:has('~"cargo test"')).to_be(true)
	expect(app:has('role:button "Always allow"')).to_be(true)
	app:click('role:button "Always allow"')
	settle(app)
	expect(app:state("calls")).to_contain("approve:s1:r2:always")
	expect(app:error()).to_be(nil)
end)

test("several pending asks show counts and can be stepped through one at a time", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	open(app, "s1")
	app:command("ask_many")
	settle(app)
	expect(app:has('~"1 approvals · 1 questions"')).to_be(true)
	expect(app:has('~"cargo test"')).to_be(true)
	expect(app:has('role:button "Next request"')).to_be(true)
	app:click('role:button "Next request"')
	settle(app)
	expect(app:has('~"Which branch should the fix go on?"')).to_be(true)
	expect(app:has('role:button "Previous request"')).to_be(true)
	app:click('role:button "Previous request"')
	settle(app)
	expect(app:has('~"cargo test"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

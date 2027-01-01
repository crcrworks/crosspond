-- The administrator-command card in the composer pill: it shows the command
-- and why, takes the password in a masked field (never the plain-text chat
-- draft), submits it once through the device-local privileged-command path,
-- and cancels cleanly. The call log and the transcript never carry the
-- password.

test("Administrator command card masks the password, submits once and cancels cleanly", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 720)
	app:command("go_s1")
	app:command("ask_privileged_command")
	app:frames(30)

	expect(app:has('~"Run with administrator privileges: brew services restart nginx"')).to_be(true)
	expect(app:has('~"brew services restart nginx"')).to_be(true)
	expect(app:has('~"/Users/test/project"')).to_be(true)
	expect(app:has('~"ADMINISTRATOR COMMAND"')).to_be(true)
	expect(app:has('role:textbox')).to_be(true)
	expect(app:has('role:button "Cancel"')).to_be(true)
	expect(app:has('role:button "Run once"')).to_be(true)

	-- The plain-text chat draft is not on the composer while the masked
	-- field is: the password never goes into the chat's own draft.
	expect(app:has('role:textbox "Message"')).to_be(false)
	app:fill('role:textbox "Password"', "fixture-sudo-password")
	app:frames(10)
	app:click('role:button "Run once"')
	app:frames(10)
	expect(app:state("calls")).to_contain("privileged_submit:s1:p1:21")
	expect(string.find(app:state("calls"), "fixture-sudo-password", 1, true)).to_be(nil)
	expect(app:has('~"fixture-sudo-password"')).to_be(false)

	-- Cancel closes the card and runs nothing.
	app:command("ask_privileged_command")
	app:frames(20)
	app:click('role:button "Cancel"')
	app:frames(10)
	expect(app:state("calls")).to_contain("privileged_cancel:s1:p1")
	expect(app:error()).to_be(nil)
end)

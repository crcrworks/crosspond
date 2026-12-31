-- The Vault secret card in the composer pill: one masked field (never the
-- plain-text chat draft), Save to Vault submits the typed value through the
-- device-local `RespondVaultSecret` path, Cancel closes the card, and the
-- value is never echoed into the transcript or call log.

test("Vault secret card masks entry, saves to the Vault and cancels cleanly", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 720)
	app:command("go_s1")
	app:command("ask_vault_secret")
	app:frames(30)

	expect(app:has('~"Enter the API key secret for openrouter"')).to_be(true)
	expect(app:has('~"openrouter · API key · api_key"')).to_be(true)
	expect(app:has('~"VAULT SECRET"')).to_be(true)
	expect(app:has('role:textbox')).to_be(true)
	expect(app:has('role:button "Cancel"')).to_be(true)
	expect(app:has('role:button "Save to Vault"')).to_be(true)

	-- Typing the secret in the masked field and submitting sends it once
	-- through the vault path, and the call log carries only its length.
	-- The plain-text chat draft is not on the composer while the masked field
	-- is (the secret never goes into the chat's own draft).
	expect(app:has('role:textbox "Message"')).to_be(false)
	app:fill('role:textbox "Secret value"', "sk-or-v1-fixture-secret")
	app:frames(10)
	app:click('role:button "Save to Vault"')
	app:frames(10)
	expect(app:state("calls")).to_contain("vault_submit:s1:v1:23")
	expect(string.find(app:state("calls"), "sk-or-v1-fixture-secret", 1, true)).to_be(nil)
	expect(app:has('~"sk-or-v1-fixture-secret"')).to_be(false)

	-- Cancel closes the card with no vault reference and nothing sent.
	app:command("ask_vault_secret")
	app:frames(20)
	app:click('role:button "Cancel"')
	app:frames(10)
	expect(app:state("calls")).to_contain("vault_cancel:s1:v1")
	expect(app:error()).to_be(nil)
end)

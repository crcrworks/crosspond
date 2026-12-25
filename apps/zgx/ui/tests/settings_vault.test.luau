-- Settings → Vault: the Local Vault's page — masked list, person-only reveal
-- in a dialog, the kill switch, deletion, the owner-only key-file notice, a
-- read failure, and the stdio disclosure in the MCP form. On the shell with
-- Settings' host calls answered by ui/settings_stub.luau.

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local function mount_settings(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	return app
end

local function open_vault(app: any): any
	app:click(`{NAV} >> role:tab "Vault"`)
	app:frames(30)
	return app
end

test("Vault: lists masked records, reveals only in a dialog, and logs the reveal", function()
	local app = open_vault(mount_settings())
	expect(shows(app, PAGE, "OpenRouter ····WXYZ")).to_be(true)
	expect(shows(app, PAGE, "Notion")).to_be(true)
	-- The full value never sits in the page before a person asks for it.
	expect(shows(app, PAGE, "fixture-not-a-real-key-WXYZ")).to_be(false)
	expect(asked(app, "vault.list")).to_be(true)
	expect(asked(app, "vault.audit")).to_be(true)

	app:click(`{PAGE} >> role:button "Reveal OpenRouter ····WXYZ"`)
	app:frames(20)
	local dialog = 'role:dialog "Reveal secret"'
	expect(app:has(dialog)).to_be(true)
	expect(shows(app, dialog, "fixture-not-a-real-key-WXYZ")).to_be(false)
	app:click(`{dialog} >> role:button "Reveal"`)
	app:frames(20)
	expect(asked(app, "vault.reveal:api-key:pi:openrouter:0123456789abcdef")).to_be(true)
	expect(shows(app, dialog, "fixture-not-a-real-key-WXYZ")).to_be(true)
	app:click(`{dialog} >> role:button "Done"`)
	app:frames(10)
	expect(app:state("settings_vault_reveal_open")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Vault: the kill switch stops reveals and keeps metadata listed", function()
	local app = open_vault(mount_settings())
	local sw = `{PAGE} >> role:switch "Disable Local Vault decryption"`
	app:click(sw)
	app:frames(20)
	expect(asked(app, "vault.set_kill_switch")).to_be(true)
	expect(shows(app, PAGE, "Local Vault decryption is disabled")).to_be(true)
	expect(shows(app, PAGE, "OpenRouter ····WXYZ")).to_be(true)
	expect(app:tree(`{PAGE} >> role:button "Reveal OpenRouter ····WXYZ"`)).to_contain("disabled")
	-- Turning it back off restores reveal and the notice goes away.
	app:click(sw)
	app:frames(20)
	expect(shows(app, PAGE, "Local Vault decryption is disabled")).to_be(false)
	expect(app:tree(`{PAGE} >> role:button "Reveal OpenRouter ····WXYZ"`)).never.to_contain("disabled")
	expect(app:error()).to_be_nil()
end)

test("Vault: deleting asks first, removes the record, and keeps the rest", function()
	local app = open_vault(mount_settings())
	app:click(`{PAGE} >> role:button "Delete OpenRouter ····WXYZ"`)
	app:frames(20)
	local dialog = 'role:dialog "Delete this secret?"'
	expect(app:has(dialog)).to_be(true)
	app:click(`{dialog} >> role:button "Delete"`)
	app:frames(120)
	expect(asked(app, "vault.delete:api-key:pi:openrouter:0123456789abcdef")).to_be(true)
	expect(app:state("settings_vault_remove_open")).to_be(false)
	local left = app:state("settings_vault_records")
	expect(#left).to_be(1)
	expect(left[1].id).to_be("mcp:notion:credentials")
	expect(shows(app, PAGE, "Notion")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Vault: the owner-only key-file fallback shows its warning and badge", function()
	local app = mount_settings()
	app:command("settings_stub.vault_key_file")
	app:frames(10)
	open_vault(app)
	expect(shows(app, PAGE, "Kept in an owner-only key file on this device")).to_be(true)
	expect(shows(app, PAGE, "Secure system storage is unavailable")).to_be(true)
	expect(shows(app, PAGE, "Key file")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Vault: a read failure says so and offers retry", function()
	local app = mount_settings()
	app:command("settings_stub.vault_offline")
	app:frames(10)
	open_vault(app)
	expect(shows(app, PAGE, "Local Vault couldn't be read")).to_be(true)
	app:command("settings_stub.vault_offline")
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(30)
	expect(shows(app, PAGE, "Local Vault couldn't be read")).to_be(false)
	expect(shows(app, PAGE, "OpenRouter ····WXYZ")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("MCP: adding a local command discloses that the command receives the secrets given to it", function()
	local app = mount("mcp_page_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "MCP"`)
	app:frames(30)
	app:click(`{PAGE} >> "Custom server"`)
	app:frames(30)
	app:click('role:radio "Local command"')
	app:frames(20)
	expect(shows(app, "role:dialog", "Local commands receive the environment variables")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Vault: connections are listed and can be removed without deleting their secret", function()
	local app = open_vault(mount_settings())
	expect(shows(app, PAGE, "openrouter")).to_be(true)
	expect(shows(app, PAGE, "notion")).to_be(true)
	app:click(`{PAGE} >> role:button "Remove connection openrouter"`)
	app:frames(20)
	local dialog = 'role:dialog "Remove this connection?"'
	expect(app:has(dialog)).to_be(true)
	app:click(`{dialog} >> role:button "Remove"`)
	app:frames(120)
	expect(asked(app, "vault.delete_connection:provider:pi:openrouter:0123456789abcdef")).to_be(true)
	expect(app:state("settings_vault_conn_remove_open")).to_be(false)
	local left = app:state("settings_vault_connections")
	expect(#left).to_be(1)
	expect(left[1].id).to_be("mcp:notion")
	expect(#(app:state("settings_vault_records") :: any)).to_be(2)
	expect(app:has(`{PAGE} >> role:button "Remove connection openrouter"`)).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Remove connection notion"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)

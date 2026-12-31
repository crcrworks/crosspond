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

local function box(app: any, target: string): { x: number, y: number, w: number, h: number }
	local line = (app:tree(target):match("[^\n]+")) :: string
	local x, y, w, h = line:match("(%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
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

test("Vault: a long audit log scrolls in a bounded virtualized card, newest in view", function()
	local app = mount_settings()
	local src = app:state("settings_stub_vault") :: any
	local seeded = table.clone(src)
	local seeded_entries = {}
	for i = 1, 500 do
		table.insert(seeded_entries, {
			operation = string.format("audit-op-%04d", i),
			provider = "p",
			result = "ok",
			at = 1793600000000 + i * 1000,
		})
	end
	seeded.entries = seeded_entries
	app:set_state("settings_stub_vault", seeded)
	open_vault(app)
	app:scroll(PAGE, 100000)
	app:frames(30)
	expect(box(app, PAGE).h < 6000).to_be(true)
	expect(box(app, "#vault-audit-scroll").h <= 320).to_be(true)
	expect(box(app, "#vault-audit-scroll").h > 200).to_be(true)
	-- Only the rows the card shows (and its overscan) are built.
	local built = 0
	for line in app:tree(PAGE):gmatch("[^\n]+") do
		if line:find("audit-op-", 1, true) then
			built += 1
		end
	end
	expect(built > 0).to_be(true)
	expect(built < 40).to_be(true)
	-- The log reads oldest first, newest last: the newest end shows on open,
	-- and the card scrolls up to the oldest.
	expect(shows(app, PAGE, "audit-op-0500")).to_be(true)
	expect(shows(app, PAGE, "audit-op-0001")).to_be(false)
	-- End the page's wheel gesture before scrolling the card on its own.
	app:click("#vault-audit-scroll")
	app:scroll("#vault-audit-scroll", -100000)
	app:frames(20)
	expect(shows(app, PAGE, "audit-op-0001")).to_be(true)
	expect(shows(app, PAGE, "audit-op-0500")).to_be(false)
	expect(box(app, "#vault-audit-scroll").h <= 320).to_be(true)
	expect(box(app, PAGE).h < 6000).to_be(true)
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

local function count_called(app: any, entry: string): number
	local n = 0
	for _, c in calls(app) do
		if c == entry then
			n += 1
		end
	end
	return n
end

local function any_asked_prefix(app: any, prefix: string): boolean
	for _, c in calls(app) do
		if string.sub(c, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

local function seed_mail_connection(app: any)
	local src = app:state("settings_stub_vault") :: any
	local connections = {}
	for _, c in src.connections do
		table.insert(connections, c)
	end
	table.insert(connections, {
		id = "conn-mail-work",
		kind = "app_password",
		service = "mail",
		status = "connected",
		account_label = "Work mail",
		allowed_endpoints = { "https://mail.example" },
	})
	app:set_state("settings_stub_vault", {
		status = src.status,
		records = src.records,
		connections = connections,
		entries = src.entries,
		grants = src.grants,
		confirmations = src.confirmations,
		pending_oauth = src.pending_oauth,
	})
end

test("Vault: adding an app-password connection calls vault.save_connection and keeps the secret out of the page", function()
	local app = open_vault(mount_settings())
	app:click(`{PAGE} >> role:button "Add connection"`)
	app:frames(20)
	local dialog = 'role:dialog "Add connection"'
	expect(app:has(dialog)).to_be(true)
	app:fill(`{dialog} >> role:textbox "Account label"`, "Work mail")
	app:fill(`{dialog} >> role:textbox "App password"`, "fixture-app-password-1234")
	app:fill(`{dialog} >> role:textbox "Allowed endpoints"`, "https://mail.example")
	app:frames(5)
	app:click(`{dialog} >> role:button "Save connection"`)
	app:frames(120)
	expect(asked(app, "vault.save_connection")).to_be(true)
	expect(app:state("settings_vault_connect_open")).to_be(false)
	local connections = app:state("settings_vault_connections") :: any
	expect(#connections).to_be(3)
	local found = false
	for _, c in connections do
		if c.account_label == "Work mail" then
			found = true
		end
	end
	expect(found).to_be(true)
	expect(shows(app, PAGE, "Work mail")).to_be(true)
	expect(shows(app, PAGE, "fixture-app-password-1234")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Vault: OAuth sign-in starts, opens the authorization URL, and completes", function()
	local app = open_vault(mount_settings())
	app:click(`{PAGE} >> role:button "Add connection"`)
	app:frames(20)
	local dialog = 'role:dialog "Add connection"'
	app:click(`{dialog} >> role:radio "OAuth sign-in"`)
	app:frames(10)
	app:fill(`{dialog} >> role:textbox "Account label"`, "Google work")
	app:fill(`{dialog} >> role:textbox "Scopes"`, "https://mail.google.com/")
	app:fill(`{dialog} >> role:textbox "OAuth client ID"`, "client-123")
	app:fill(`{dialog} >> role:textbox "Authorization endpoint"`, "https://accounts.example.com/authorize")
	app:fill(`{dialog} >> role:textbox "Token endpoint"`, "https://accounts.example.com/token")
	app:fill(`{dialog} >> role:textbox "Allowed endpoints"`, "https://gmail.googleapis.com")
	app:frames(5)
	app:click(`{dialog} >> role:button "Start sign-in"`)
	app:frames(80)
	expect(asked(app, "vault.oauth_start")).to_be(true)
	expect(any_asked_prefix(app, "open_url:https://accounts.example.com/authorize")).to_be(true)
	expect(app:state("settings_vault_oauth_phase")).to_be("code")
	app:fill(`{dialog} >> role:textbox "Authorization code"`, "auth-code-1234")
	app:frames(5)
	app:click(`{dialog} >> role:button "Finish sign-in"`)
	app:frames(120)
	expect(asked(app, "vault.oauth_complete")).to_be(true)
	expect(app:state("settings_vault_connect_open")).to_be(false)
	expect(shows(app, PAGE, "Google work")).to_be(true)
	expect(shows(app, PAGE, "fixture-oauth-token-oauth-1")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Vault: a plugin can be allowed one connection and some actions, then revoked", function()
	local app = mount_settings()
	seed_mail_connection(app)
	open_vault(app)
	app:set_state("plugins", {
		state = "ready",
		list = {
			{
				id = "mail-helper",
				name = "Mail Helper",
				status = "on",
				permissions = { "vault.use" },
				allowed = { "vault.use" },
				vault = { services = { "mail" }, actions = { "mail.list", "mail.read", "mail.send" } },
			},
		},
	})
	app:resize(1200, 1600)
	app:frames(40)
	expect(shows(app, PAGE, "Mail Helper")).to_be(true)
	expect(asked(app, "vault.plugin_connections")).to_be(true)
	app:click(`{PAGE} >> role:button "Allow connection for Mail Helper"`)
	app:frames(20)
	local dialog = 'role:dialog "Allow connection for Mail Helper"'
	expect(app:has(dialog)).to_be(true)
	expect(shows(app, dialog, "Work mail")).to_be(true)
	app:click(`{dialog} >> role:checkbox "mail.send"`)
	app:frames(10)
	app:click(`{dialog} >> role:button "Allow"`)
	app:frames(120)
	expect(asked(app, "vault.plugin_allow")).to_be(true)
	expect(app:state("settings_vault_grant_open")).to_be(false)
	local v = app:state("settings_stub_vault") :: any
	expect(#v.grants).to_be(1)
	expect(v.grants[1].pluginId).to_be("mail-helper")
	expect(v.grants[1].connectionId).to_be("conn-mail-work")
	local has_send = false
	for _, a in v.grants[1].actions do
		if a == "mail.send" then
			has_send = true
		end
	end
	expect(has_send).to_be(false)
	app:frames(40)
	expect(shows(app, PAGE, "Mail Helper · Work mail")).to_be(true)
	app:click(`{PAGE} >> role:button "Revoke Mail Helper from Work mail"`)
	app:frames(120)
	expect(asked(app, "vault.plugin_revoke")).to_be(true)
	expect(#(app:state("settings_stub_vault") :: any).grants).to_be(0)
	expect(shows(app, PAGE, "Mail Helper · Work mail")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Vault: external action confirmation is reviewed, granted once, and cannot be granted again", function()
	local app = open_vault(mount_settings())
	app:scroll(PAGE, 4000)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Review confirmation"`)
	app:frames(20)
	local dialog = 'role:dialog "Confirm external action"'
	expect(app:has(dialog)).to_be(true)
	app:fill(`{dialog} >> role:textbox "Confirmation code"`, "confirm-mail-send-1")
	app:frames(5)
	app:click(`{dialog} >> role:button "Review"`)
	app:frames(80)
	expect(asked(app, "vault.action_get")).to_be(true)
	expect(shows(app, dialog, "Send Weekly update to ada@example.com")).to_be(true)
	expect(shows(app, dialog, "mail.send")).to_be(true)
	app:click(`{dialog} >> role:button "Confirm once"`)
	app:frames(100)
	expect(asked(app, "vault.action_confirm")).to_be(true)
	expect(app:state("settings_vault_confirm_phase")).to_be("confirmed")
	expect(shows(app, dialog, "Action confirmed")).to_be(true)
	local v = app:state("settings_stub_vault") :: any
	expect(v.confirmations[1].confirmed).to_be(true)
	app:click(`{dialog} >> role:button "Done"`)
	app:frames(30)
	expect(app:state("settings_vault_confirm_open")).to_be(false)

	-- Looking the same confirmation up again shows it was already given; the
	-- confirm button is disabled and no second action is sent.
	app:scroll(PAGE, 4000)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Review confirmation"`)
	app:frames(20)
	app:fill(`{dialog} >> role:textbox "Confirmation code"`, "confirm-mail-send-1")
	app:frames(5)
	app:click(`{dialog} >> role:button "Review"`)
	app:frames(80)
	expect(app:state("settings_vault_confirm_phase")).to_be("review")
	expect(shows(app, dialog, "Already confirmed")).to_be(true)
	expect(app:tree(`{dialog} >> role:button "Already confirmed"`)).to_contain("disabled")
	expect(count_called(app, "vault.action_confirm")).to_be(1)
	expect(app:error()).to_be_nil()
end)

test("Vault: cancelling an external action discards it through vault.action_confirm", function()
	local app = open_vault(mount_settings())
	app:scroll(PAGE, 4000)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Review confirmation"`)
	app:frames(20)
	local dialog = 'role:dialog "Confirm external action"'
	app:fill(`{dialog} >> role:textbox "Confirmation code"`, "confirm-mail-send-1")
	app:frames(5)
	app:click(`{dialog} >> role:button "Review"`)
	app:frames(80)
	app:click(`{dialog} >> role:button "Cancel action"`)
	app:frames(100)
	expect(asked(app, "vault.action_confirm")).to_be(true)
	expect(app:state("settings_vault_confirm_open")).to_be(false)
	expect(#(app:state("settings_stub_vault") :: any).confirmations).to_be(0)
	expect(app:error()).to_be_nil()
end)

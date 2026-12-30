-- Settings → Vault: this device's Local Vault. What it holds (never the
-- values, until a person asks to reveal one), how its key is kept (the OS
-- secure store, or the owner-only fallback file with its notice), the kill
-- switch, and the audit log. Reveal and delete are local-only engine calls;
-- a revealed value lives only in its dialog and is never written anywhere.

local ds = require("@ds")
local material = require("@ds/material")
local toast = require("@ds/toast")
local host = require("@app/screens/settings/host")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")

local M = {}

M.ID = "vault"
M.TITLE = "Vault"

search.index(M.ID, ui.t("settings.vault.title"), ui.t("settings.vault.terms"), {
	{ key = "storage", title = ui.t("settings.vault.storage.title"), terms = ui.t("settings.vault.storage.terms") },
	{ key = "records", title = ui.t("settings.vault.records.title"), terms = ui.t("settings.vault.records.terms") },
	{ key = "connections", title = ui.t("settings.vault.connections.title"), terms = ui.t("settings.vault.connections.terms") },
	{ key = "plugins", title = ui.t("settings.vault.plugins.title"), terms = ui.t("settings.vault.plugins.terms") },
	{ key = "confirmations", title = ui.t("settings.vault.confirmations.title"), terms = ui.t("settings.vault.confirmations.terms") },
	{ key = "kill_switch", title = ui.t("settings.vault.kill_switch.title"), terms = ui.t("settings.vault.kill_switch.terms") },
	{ key = "audit", title = ui.t("settings.vault.audit.title"), terms = ui.t("settings.vault.audit.terms") },
})

local loaded = ui.state("settings_vault_loaded", false)
local load_failed = ui.state("settings_vault_load_failed", false)
local status = ui.state("settings_vault_status", { storage = "owner_only_file", usingKeyFile = false, notice = "", killSwitch = false, records = 0, connections = 0 } :: any)
local records = ui.state("settings_vault_records", {} :: { any })
local connections = ui.state("settings_vault_connections", {} :: { any })
local entries = ui.state("settings_vault_audit", {} :: { any })
local kill_on = ui.state("settings_vault_kill_on", false)
local kill_busy = ui.state("settings_vault_kill_busy", false)

local reveal_open = ui.state("settings_vault_reveal_open", false)
local reveal_record = ui.state("settings_vault_reveal_record", nil :: any)
local reveal_busy = ui.state("settings_vault_reveal_busy", false)
local reveal_done = ui.state("settings_vault_reveal_done", false)
local reveal_text = ui.state("settings_vault_reveal_text", "")
local reveal_error = ui.state("settings_vault_reveal_error", "")

local remove_open = ui.state("settings_vault_remove_open", false)
local remove_record = ui.state("settings_vault_remove_record", nil :: any)
local remove_busy = ui.state("settings_vault_remove_busy", false)

local conn_remove_open = ui.state("settings_vault_conn_remove_open", false)
local conn_remove_item = ui.state("settings_vault_conn_remove_item", nil :: any)
local conn_remove_busy = ui.state("settings_vault_conn_remove_busy", false)

-- Adding a provider connection (app password or OAuth PKCE). Secret fields
-- live only while this dialog is open and are cleared when it closes.
local connect_open = ui.state("settings_vault_connect_open", false)
local connect_mode = ui.state("settings_vault_connect_mode", "password")
local connect_service = ui.state("settings_vault_connect_service", "mail")
local connect_label = ui.state("settings_vault_connect_label", "")
local connect_username = ui.state("settings_vault_connect_username", "")
local connect_email = ui.state("settings_vault_connect_email", "")
local connect_secret = ui.state("settings_vault_connect_secret", "")
local connect_totp = ui.state("settings_vault_connect_totp", "")
local connect_endpoints = ui.state("settings_vault_connect_endpoints", "")
local connect_scopes = ui.state("settings_vault_connect_scopes", "")
local connect_client_id = ui.state("settings_vault_connect_client_id", "")
local connect_client_secret = ui.state("settings_vault_connect_client_secret", "")
local connect_auth_endpoint = ui.state("settings_vault_connect_auth_endpoint", "")
local connect_token_endpoint = ui.state("settings_vault_connect_token_endpoint", "")
local connect_redirect_uri = ui.state("settings_vault_connect_redirect_uri", "http://localhost:38417/callback")
local connect_busy = ui.state("settings_vault_connect_busy", false)
local connect_error = ui.state("settings_vault_connect_error", "")
local oauth_phase = ui.state("settings_vault_oauth_phase", "form")
local oauth_state = ui.state("settings_vault_oauth_state", "")
local oauth_url = ui.state("settings_vault_oauth_url", "")
local oauth_code = ui.state("settings_vault_oauth_code", "")

-- Per-plugin connection grants (`vault.plugin_allow/revoke`).
local plugins_now = ui.shared("plugins", { state = "loading", list = {} } :: any)
local plugin_grants = ui.state("settings_vault_plugin_grants", {} :: { [string]: { any } })
local grant_open = ui.state("settings_vault_grant_open", false)
local grant_plugin = ui.state("settings_vault_grant_plugin", nil :: any)
local grant_connection = ui.state("settings_vault_grant_connection", "")
local grant_actions = ui.state("settings_vault_grant_actions", {} :: { [string]: boolean })
local grant_busy = ui.state("settings_vault_grant_busy", false)
local grant_error = ui.state("settings_vault_grant_error", "")
local grant_revoke_busy = ui.state("settings_vault_grant_revoke_busy", "")
local grants_key = ""

-- External-action confirmation (`vault.action_get/confirm`): one-time,
-- content-hash bound, never "always allow".
local confirm_open = ui.state("settings_vault_confirm_open", false)
local confirm_phase = ui.state("settings_vault_confirm_phase", "input")
local confirm_code = ui.state("settings_vault_confirm_code", "")
local confirm_info = ui.state("settings_vault_confirm_info", nil :: any)
local confirm_busy = ui.state("settings_vault_confirm_busy", false)
local confirm_error = ui.state("settings_vault_confirm_error", "")

local function message_of(err: any): string?
	if type(err) == "string" and err ~= "" then
		return err
	end
	if type(err) == "table" and type(err.message) == "string" and err.message ~= "" then
		return err.message
	end
	return nil
end

local function friendly(err: any): string
	local raw = message_of(err)
	if not raw then
		return ui.t("settings.vault.error.generic"):get()
	end
	if raw == "offline" or raw == "closed" then
		return ui.t("settings.engine.offline"):get()
	end
	local first = string.match(raw, "^[^\n]*") or raw
	if #first > 160 then
		first = string.sub(first, 1, 157) .. "…"
	end
	return first
end

local function set_status(s: any)
	if type(s) ~= "table" then
		return
	end
	status:set(s)
	kill_on:set(s.killSwitch == true)
end

local function load_audit()
	host.call("vault.audit"):after(function(v: any)
		entries:set(if type(v) == "table" and type(v.entries) == "table" then v.entries else {})
	end, function() end)
end

local function has_word(list: any, word: string): boolean
	if type(list) ~= "table" then
		return false
	end
	for _, value in list do
		if value == word then
			return true
		end
	end
	return false
end

local function vault_plugins_list(): { any }
	local out: { any } = {}
	for _, p in (plugins_now:get().list or {}) do
		local asks = p.vault ~= nil or has_word(p.permissions, "vault.use") or has_word(p.allowed, "vault.use")
		local usable = p.status ~= "pending" and p.status ~= "tampered" and p.status ~= "broken"
		if asks and usable then
			table.insert(out, p)
		end
	end
	table.sort(out, function(a: any, b: any): boolean
		return tostring(a.name or a.id or "") < tostring(b.name or b.id or "")
	end)
	return out
end

local function plugin_key(): string
	local parts: { string } = {}
	for _, p in vault_plugins_list() do
		table.insert(parts, tostring(p.id or ""))
	end
	return table.concat(parts, ",")
end

local function load_grants()
	local list = vault_plugins_list()
	local next_map: { [string]: { any } } = {}
	for _, p in list do
		next_map[tostring(p.id or "")] = {}
	end
	plugin_grants:set(next_map)
	for _, p in list do
		local plugin_id = tostring(p.id or "")
		host.call("vault.plugin_connections", { pluginId = plugin_id }):after(function(v: any)
			local current = table.clone(plugin_grants:peek())
			current[plugin_id] = if type(v) == "table" and type(v.connections) == "table" then v.connections else {}
			plugin_grants:set(current)
		end, function() end)
	end
end

local function load()
	host.call("vault.list"):after(function(v: any)
		ui.batch(function()
			loaded:set(true)
			load_failed:set(false)
			if type(v) == "table" then
				set_status(v.status)
				records:set(if type(v.records) == "table" then v.records else {})
				connections:set(if type(v.connections) == "table" then v.connections else {})
			end
		end)
		load_audit()
		grants_key = plugin_key()
		load_grants()
	end, function()
		ui.batch(function()
			loaded:set(true)
			load_failed:set(true)
		end)
	end)
end

local function set_kill_switch(enabled: boolean)
	if kill_busy:peek() then
		kill_on:set(not enabled)
		return
	end
	kill_busy:set(true)
	host.call("vault.set_kill_switch", { enabled = enabled }):after(function(v: any)
		kill_busy:set(false)
		set_status(v)
		toast.show {
			title = ui.t(if enabled then "settings.vault.kill_switch.toast_on" else "settings.vault.kill_switch.toast_off"):get(),
			tone = "neutral",
		}
		load_audit()
	end, function(err: any)
		kill_busy:set(false)
		kill_on:set(not enabled)
		toast.show { title = ui.t("settings.vault.kill_switch.toast_failed"):get(), body = friendly(err), tone = "danger" }
	end)
end

local function open_reveal(record: any)
	if kill_on:peek() then
		return
	end
	ui.batch(function()
		reveal_record:set(record)
		reveal_done:set(false)
		reveal_text:set("")
		reveal_error:set("")
		reveal_open:set(true)
	end)
end

local function format_value(value: any): string
	if value == nil then
		return ""
	end
	if type(value) == "string" then
		return value
	end
	if type(value) == "number" or type(value) == "boolean" then
		return tostring(value)
	end
	if type(value) == "table" then
		local keys: { string } = {}
		for k in pairs(value) do
			table.insert(keys, tostring(k))
		end
		table.sort(keys)
		local lines: { string } = {}
		for _, k in keys do
			local v = value[k]
			if type(v) == "table" then
				table.insert(lines, `{k}: {format_value(v)}`)
			else
				table.insert(lines, `{k}: {tostring(v)}`)
			end
		end
		return table.concat(lines, "\n")
	end
	return tostring(value)
end

local function do_reveal()
	if reveal_done:peek() then
		reveal_open:set(false)
		return
	end
	if reveal_busy:peek() then
		return
	end
	local record = reveal_record:peek()
	if not record or record.id == nil then
		return
	end
	reveal_busy:set(true)
	reveal_error:set("")
	host.call("vault.reveal", { id = record.id }):after(function(v: any)
		local value = if type(v) == "table" then v.value else nil
		ui.batch(function()
			reveal_busy:set(false)
			reveal_done:set(true)
			reveal_text:set(format_value(value))
		end)
		load_audit()
	end, function(err: any)
		ui.batch(function()
			reveal_busy:set(false)
			reveal_error:set(friendly(err))
		end)
		load_audit()
	end)
end

local function open_remove(record: any)
	ui.batch(function()
		remove_record:set(record)
		remove_open:set(true)
	end)
end

local function do_remove()
	if remove_busy:peek() then
		return
	end
	local record = remove_record:peek()
	if not record or record.id == nil then
		remove_open:set(false)
		return
	end
	remove_busy:set(true)
	host.call("vault.delete", { id = record.id }):after(function()
		ui.batch(function()
			remove_busy:set(false)
			remove_open:set(false)
		end)
		toast.show { title = ui.t("settings.vault.records.deleted", { name = record.label or record.id }):get(), tone = "success" }
		load()
	end, function(err: any)
		ui.batch(function()
			remove_busy:set(false)
			remove_open:set(false)
		end)
		toast.show { title = ui.t("settings.vault.records.delete_failed"):get(), body = friendly(err), tone = "danger" }
	end)
end

local function open_conn_remove(item: any)
	ui.batch(function()
		conn_remove_item:set(item)
		conn_remove_open:set(true)
	end)
end

local function connection_name(c: any): string
	local label = c.account_label
	if label == nil or label == "" then
		label = c.service
	end
	if label == nil or label == "" then
		label = c.id or ""
	end
	return label
end

local function do_conn_remove()
	if conn_remove_busy:peek() then
		return
	end
	local item = conn_remove_item:peek()
	if not item or item.id == nil then
		conn_remove_open:set(false)
		return
	end
	conn_remove_busy:set(true)
	host.call("vault.delete_connection", { id = item.id }):after(function()
		ui.batch(function()
			conn_remove_busy:set(false)
			conn_remove_open:set(false)
		end)
		toast.show { title = ui.t("settings.vault.connections.removed", { name = connection_name(item) }):get(), tone = "success" }
		load()
	end, function(err: any)
		ui.batch(function()
			conn_remove_busy:set(false)
			conn_remove_open:set(false)
		end)
		toast.show { title = ui.t("settings.vault.connections.remove_failed"):get(), body = friendly(err), tone = "danger" }
	end)
end

local function connection_description(c: any): string
	local bits: { string } = {}
	local kind = c.kind or ""
	if kind == "provider" then
		table.insert(bits, ui.t("settings.vault.connections.kind_provider"):get())
	elseif kind == "mcp" then
		table.insert(bits, ui.t("settings.vault.connections.kind_mcp"):get())
	elseif kind == "plugin" then
		table.insert(bits, ui.t("settings.vault.connections.kind_plugin"):get())
	elseif kind == "integration" then
		table.insert(bits, ui.t("settings.vault.connections.kind_integration"):get())
	elseif kind ~= "" then
		table.insert(bits, kind)
	end
	if type(c.service) == "string" and c.service ~= "" and c.service ~= connection_name(c) then
		table.insert(bits, c.service)
	end
	if c.status == "needs_reconnect" then
		table.insert(bits, ui.t("settings.vault.connections.status_needs_reconnect"):get())
	elseif c.status == "disabled" then
		table.insert(bits, ui.t("settings.vault.connections.status_disabled"):get())
	elseif c.status == "connected" then
		table.insert(bits, ui.t("settings.vault.connections.status_connected"):get())
	elseif type(c.status) == "string" and c.status ~= "" then
		table.insert(bits, c.status)
	end
	return table.concat(bits, " · ")
end

local function record_name(r: any): string
	local label = r.label
	if label == nil or label == "" then
		label = r.service
	end
	if label == nil or label == "" then
		label = r.id or ""
	end
	local suffix = if type(r.identifiers) == "table" then r.identifiers.keySuffix else nil
	if type(suffix) == "string" and suffix ~= "" then
		return ui.t("settings.vault.records.masked", { name = label, suffix = suffix }):get()
	end
	return label
end

local function record_description(r: any): string
	local bits: { string } = {}
	local kind = r.kind or ""
	if kind == "api_key" then
		table.insert(bits, ui.t("settings.vault.records.kind_api_key"):get())
	elseif kind == "mcp" then
		table.insert(bits, ui.t("settings.vault.records.kind_mcp"):get())
	elseif kind ~= "" then
		table.insert(bits, kind)
	end
	local provider = r.provider or r.service or ""
	if provider ~= "" then
		table.insert(bits, provider)
	end
	if r.status == "needs_reconnect" then
		table.insert(bits, ui.t("settings.vault.records.needs_reconnect"):get())
	end
	return table.concat(bits, " · ")
end

local function label_text(text: any): Node
	return ui.text {
		text,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		color = "$text.tertiary",
		wrap = true,
	}
end

local function copy_line(text: () -> string): Node
	local copied = ui.use_state(false)
	return ui.row {
		w_full = true,
		gap = "$space.2",
		items = "center",
		pl = "$space.3",
		pr = "$space.1",
		py = "$space.1",
		rounded = "$radius.lg",
		bg = "$zeron.secondary.bg",
		ui.text {
			text,
			grow = 1,
			min_w = 0,
			font = "$font.mono",
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.primary",
			wrap = true,
			selectable = true,
		},
		ds.IconButton {
			icon = function()
				return if copied:get() then "check" else "copy"
			end,
			label = ui.t("settings.vault.reveal.copy"),
			size = "sm",
			tone = "quiet",
			on_click = function()
				ui.clipboard.write(text())
				copied:set(true)
				ui.after(1400, function()
					copied:set(false)
				end)
			end,
		},
	}
end

local function format_time(at: any): string
	local ms = tonumber(at)
	if not ms then
		return ""
	end
	return os.date("%Y-%m-%d %H:%M", math.floor(ms / 1000)) :: any
end

local function trim(text: string): string
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

local function list_lines(text: string): { string }
	local out: { string } = {}
	for line in string.gmatch(text, "[^\r\n,]+") do
		local value = trim(line)
		if value ~= "" then
			table.insert(out, value)
		end
	end
	return out
end

local function list_words(text: string): { string }
	local out: { string } = {}
	for word in string.gmatch(text, "[^%s,]+") do
		local value = trim(word)
		if value ~= "" then
			table.insert(out, value)
		end
	end
	return out
end

local function service_label(service: string): string
	if service == "mail" then
		return ui.t("settings.vault.connect.service_mail"):get()
	elseif service == "google" then
		return ui.t("settings.vault.connect.service_google"):get()
	elseif service == "apple" then
		return ui.t("settings.vault.connect.service_apple"):get()
	end
	return service
end

local SERVICE_ACTIONS: { [string]: { string } } = {
	mail = { "mail.list", "mail.read", "mail.search", "mail.draft", "mail.send", "mail.delete" },
	google = { "google.list", "google.read", "google.search", "google.draft", "google.send", "google.delete" },
	apple = { "apple.list", "apple.read", "apple.search", "apple.draft", "apple.send", "apple.delete" },
}

local function plugin_name(p: any): string
	if type(p) ~= "table" then
		return ""
	end
	return tostring(p.name or p.id or "")
end

local function plugin_services(p: any): { string }
	local out: { string } = {}
	if type(p) == "table" and type(p.vault) == "table" and type(p.vault.services) == "table" then
		for _, service in p.vault.services do
			if type(service) == "string" and service ~= "" then
				table.insert(out, service)
			end
		end
	end
	if #out == 0 then
		return { "mail", "google", "apple" }
	end
	return out
end

local function plugin_declared_actions(p: any): { string }
	local out: { string } = {}
	if type(p) == "table" and type(p.vault) == "table" and type(p.vault.actions) == "table" then
		for _, action in p.vault.actions do
			if type(action) == "string" and action ~= "" then
				table.insert(out, action)
			end
		end
	end
	if #out == 0 then
		for _, service in { "mail", "google", "apple" } do
			for _, action in SERVICE_ACTIONS[service] do
				table.insert(out, action)
			end
		end
	end
	return out
end

local function actions_for_service(p: any, service: string): { string }
	local out: { string } = {}
	if service ~= "" then
		for _, action in plugin_declared_actions(p) do
			if string.sub(action, 1, #service + 1) == service .. "." then
				table.insert(out, action)
			end
		end
		if #out == 0 and SERVICE_ACTIONS[service] then
			for _, action in SERVICE_ACTIONS[service] do
				table.insert(out, action)
			end
		end
	end
	return out
end

local function plugin_connections_available(p: any): { any }
	local services = plugin_services(p)
	local out: { any } = {}
	for _, c in connections:get() do
		local service = if type(c.service) == "string" then c.service else ""
		local connected = c.status == "connected" or c.status == nil
		if c.kind ~= "plugin" and connected and has_word(services, service) then
			table.insert(out, c)
		end
	end
	return out
end

local plugin_list = ui.computed(vault_plugins_list)
local grant_rows = ui.computed(function(): { any }
	local out: { any } = {}
	local grants = plugin_grants:get()
	for _, p in plugin_list:get() do
		local plugin_id = tostring(p.id or "")
		for _, c in grants[plugin_id] or {} do
			table.insert(out, { plugin = p, plugin_id = plugin_id, connection = c })
		end
	end
	return out
end)

local function reset_connect_form()
	ui.batch(function()
		connect_mode:set("password")
		connect_service:set("mail")
		connect_label:set("")
		connect_username:set("")
		connect_email:set("")
		connect_secret:set("")
		connect_totp:set("")
		connect_endpoints:set("")
		connect_scopes:set("")
		connect_client_id:set("")
		connect_client_secret:set("")
		connect_auth_endpoint:set("")
		connect_token_endpoint:set("")
		connect_redirect_uri:set("http://localhost:38417/callback")
		connect_busy:set(false)
		connect_error:set("")
		oauth_phase:set("form")
		oauth_state:set("")
		oauth_url:set("")
		oauth_code:set("")
	end)
end

local function open_connect()
	reset_connect_form()
	connect_open:set(true)
end

local function close_connect()
	ui.batch(function()
		connect_open:set(false)
		connect_busy:set(false)
		connect_error:set("")
		connect_secret:set("")
		connect_totp:set("")
		connect_client_secret:set("")
		oauth_code:set("")
		oauth_state:set("")
		oauth_url:set("")
		oauth_phase:set("form")
	end)
end

local function submit_connect()
	if connect_busy:peek() then
		return
	end
	local mode = connect_mode:get()
	if mode == "oauth" then
		if oauth_phase:get() == "code" then
			local code = trim(oauth_code:get())
			if code == "" then
				connect_error:set(ui.t("settings.vault.connect.required"):get())
				return
			end
			connect_busy:set(true)
			connect_error:set("")
			host.call("vault.oauth_complete", { state = oauth_state:get(), code = code }):after(function(v: any)
				local conn = if type(v) == "table" then v.connection else nil
				local name = if type(conn) == "table" then connection_name(conn) else ""
				close_connect()
				toast.show {
					title = if name ~= ""
						then ui.t("settings.vault.connect.completed", { name = name }):get()
						else ui.t("settings.vault.connect.signed_in"):get(),
					tone = "success",
				}
				load()
			end, function(err: any)
				ui.batch(function()
					connect_busy:set(false)
					connect_error:set(friendly(err))
				end)
			end)
			return
		end
		local service = connect_service:get()
		local scopes = list_words(connect_scopes:get())
		local client_id = trim(connect_client_id:get())
		local auth_endpoint = trim(connect_auth_endpoint:get())
		local token_endpoint = trim(connect_token_endpoint:get())
		local redirect_uri = trim(connect_redirect_uri:get())
		if #scopes == 0
			or client_id == ""
			or auth_endpoint == ""
			or token_endpoint == ""
			or redirect_uri == ""
			or #list_lines(connect_endpoints:get()) == 0
		then
			connect_error:set(ui.t("settings.vault.connect.required"):get())
			return
		end
		local params: any = {
			service = service,
			scopes = scopes,
			clientId = client_id,
			authorizationEndpoint = auth_endpoint,
			tokenEndpoint = token_endpoint,
			redirectUri = redirect_uri,
			allowedEndpoints = list_lines(connect_endpoints:get()),
		}
		local label = trim(connect_label:get())
		if label ~= "" then
			params.accountLabel = label
		end
		local client_secret = connect_client_secret:get()
		if client_secret ~= "" then
			params.clientSecret = client_secret
		end
		connect_busy:set(true)
		connect_error:set("")
		host.call("vault.oauth_start", params):after(function(v: any)
			local state = if type(v) == "table" then v.state else nil
			local url = if type(v) == "table" then v.authorizationUrl else nil
			if type(state) ~= "string" or state == "" or type(url) ~= "string" or url == "" then
				ui.batch(function()
					connect_busy:set(false)
					connect_error:set(ui.t("settings.vault.connect.start_failed"):get())
				end)
				return
			end
			ui.batch(function()
				connect_busy:set(false)
				connect_error:set("")
				oauth_state:set(state)
				oauth_url:set(url)
				oauth_code:set("")
				oauth_phase:set("code")
			end)
			toast.show { title = ui.t("settings.vault.connect.started"):get(), tone = "neutral" }
			host.invoke("open_url", url)
		end, function(err: any)
			ui.batch(function()
				connect_busy:set(false)
				connect_error:set(friendly(err))
			end)
		end)
		return
	end

	local secret = connect_secret:get()
	if trim(secret) == "" or #list_lines(connect_endpoints:get()) == 0 then
		connect_error:set(ui.t("settings.vault.connect.required"):get())
		return
	end
	local params: any = {
		service = connect_service:get(),
		secret = secret,
		allowedEndpoints = list_lines(connect_endpoints:get()),
	}
	local label = trim(connect_label:get())
	if label ~= "" then
		params.accountLabel = label
	end
	local username = trim(connect_username:get())
	if username ~= "" then
		params.username = username
	end
	local email = trim(connect_email:get())
	if email ~= "" then
		params.email = email
	end
	local totp = trim(connect_totp:get())
	if totp ~= "" then
		params.totpSecret = totp
	end
	connect_busy:set(true)
	connect_error:set("")
	host.call("vault.save_connection", params):after(function(v: any)
		local conn = if type(v) == "table" then v.connection else nil
		local name = if type(conn) == "table" then connection_name(conn) else (if label ~= "" then label else service_label(connect_service:get()))
		close_connect()
		toast.show {
			title = ui.t("settings.vault.connect.saved", { name = name }):get(),
			tone = "success",
		}
		load()
	end, function(err: any)
		ui.batch(function()
			connect_busy:set(false)
			connect_error:set(friendly(err))
		end)
	end)
end

local function connection_by_id(id: string): any
	for _, c in connections:get() do
		if c.id == id then
			return c
		end
	end
	return nil
end

local function reset_grant_actions(p: any, connection_id: string)
	local map: { [string]: boolean } = {}
	local c = connection_by_id(connection_id)
	local service = if type(c) == "table" and type(c.service) == "string" then c.service else ""
	if service ~= "" then
		for _, action in actions_for_service(p, service) do
			map[action] = true
		end
	end
	grant_actions:set(map)
end

local function open_grant(p: any)
	local available = plugin_connections_available(p)
	local first = if #available > 0 then tostring(available[1].id) else ""
	ui.batch(function()
		grant_plugin:set(p)
		grant_connection:set(first)
		grant_actions:set({})
		grant_error:set("")
		grant_busy:set(false)
		grant_open:set(true)
	end)
	if first ~= "" then
		reset_grant_actions(p, first)
	end
end

local function grant_selected_actions(p: any): { string }
	local c = connection_by_id(grant_connection:get())
	local service = if type(c) == "table" and type(c.service) == "string" then c.service else ""
	local selected = grant_actions:get()
	local out: { string } = {}
	for _, action in actions_for_service(p, service) do
		if selected[action] then
			table.insert(out, action)
		end
	end
	return out
end

local function submit_grant()
	if grant_busy:peek() then
		return
	end
	local p = grant_plugin:get()
	if not p then
		grant_open:set(false)
		return
	end
	local plugin_id = tostring(p.id or "")
	local connection_id = grant_connection:get()
	local actions = grant_selected_actions(p)
	if plugin_id == "" or connection_id == "" or #actions == 0 then
		grant_error:set(ui.t("settings.vault.plugins.required"):get())
		return
	end
	grant_busy:set(true)
	grant_error:set("")
	host.call("vault.plugin_allow", {
		pluginId = plugin_id,
		connectionId = connection_id,
		actions = actions,
	}):after(function()
		local c = connection_by_id(connection_id)
		ui.batch(function()
			grant_busy:set(false)
			grant_open:set(false)
		end)
		toast.show {
			title = ui.t("settings.vault.plugins.allowed_toast", {
				name = plugin_name(p),
				connection = if type(c) == "table" then connection_name(c) else connection_id,
			}):get(),
			tone = "success",
		}
		load_grants()
		load_audit()
	end, function(err: any)
		ui.batch(function()
			grant_busy:set(false)
			grant_error:set(friendly(err))
		end)
	end)
end

local function revoke_grant(p: any, c: any)
	local plugin_id = tostring(p.id or "")
	local connection_id = tostring(c.id or "")
	local key = `{plugin_id}:{connection_id}`
	if grant_revoke_busy:peek() == key then
		return
	end
	grant_revoke_busy:set(key)
	host.call("vault.plugin_revoke", { pluginId = plugin_id, connectionId = connection_id }):after(function()
		if grant_revoke_busy:peek() == key then
			grant_revoke_busy:set("")
		end
		toast.show {
			title = ui.t("settings.vault.plugins.revoked_toast", {
				name = plugin_name(p),
				connection = connection_name(c),
			}):get(),
			tone = "success",
		}
		load_grants()
		load_audit()
	end, function(err: any)
		if grant_revoke_busy:peek() == key then
			grant_revoke_busy:set("")
		end
		toast.show {
			title = ui.t("settings.vault.plugins.revoke_failed"):get(),
			body = friendly(err),
			tone = "danger",
		}
		load_audit()
	end)
end

local function open_confirm()
	ui.batch(function()
		confirm_phase:set("input")
		confirm_code:set("")
		confirm_info:set(nil)
		confirm_error:set("")
		confirm_busy:set(false)
		confirm_open:set(true)
	end)
end

local function close_confirm()
	ui.batch(function()
		confirm_open:set(false)
		confirm_phase:set("input")
		confirm_code:set("")
		confirm_info:set(nil)
		confirm_error:set("")
		confirm_busy:set(false)
	end)
end

local function confirm_lookup()
	if confirm_busy:peek() then
		return
	end
	local id = trim(confirm_code:get())
	if id == "" then
		confirm_error:set(ui.t("settings.vault.confirmations.need_code"):get())
		return
	end
	confirm_busy:set(true)
	confirm_error:set("")
	host.call("vault.action_get", { confirmationId = id }):after(function(v: any)
		ui.batch(function()
			confirm_busy:set(false)
			if type(v) == "table" then
				confirm_info:set(v)
				confirm_phase:set("review")
				confirm_error:set("")
			else
				confirm_error:set(ui.t("settings.vault.confirmations.lookup_failed"):get())
			end
		end)
	end, function(err: any)
		ui.batch(function()
			confirm_busy:set(false)
			confirm_error:set(friendly(err))
		end)
	end)
end

local function confirm_allow()
	if confirm_busy:peek() then
		return
	end
	local info = confirm_info:peek()
	if not info or info.confirmed == true then
		return
	end
	local id = tostring(info.confirmationId or trim(confirm_code:peek()))
	confirm_busy:set(true)
	confirm_error:set("")
	host.call("vault.action_confirm", { confirmationId = id, allow = true }):after(function(v: any)
		local ok = type(v) == "table" and v.confirmed == true
		ui.batch(function()
			confirm_busy:set(false)
			if ok then
				local next_info = table.clone(info)
				next_info.confirmed = true
				confirm_info:set(next_info)
				confirm_phase:set("confirmed")
				confirm_error:set("")
			else
				confirm_error:set(ui.t("settings.vault.confirmations.confirm_failed"):get())
			end
		end)
	end, function(err: any)
		ui.batch(function()
			confirm_busy:set(false)
			confirm_error:set(friendly(err))
		end)
	end)
end

local function cancel_confirmation()
	if confirm_busy:peek() then
		return
	end
	local info = confirm_info:peek()
	local id = tostring((info and info.confirmationId) or trim(confirm_code:peek()))
	if id == "" then
		return
	end
	confirm_busy:set(true)
	confirm_error:set("")
	host.call("vault.action_confirm", { confirmationId = id, allow = false }):after(function()
		close_confirm()
		toast.show { title = ui.t("settings.vault.confirmations.cancelled_toast"):get(), tone = "neutral" }
	end, function(err: any)
		ui.batch(function()
			confirm_busy:set(false)
			confirm_error:set(friendly(err))
		end)
	end)
end

local function confirm_connection_name(info: any): string
	local id = if type(info) == "table" and info.connectionId ~= nil then tostring(info.connectionId) else ""
	if id == "" then
		return ""
	end
	local c = connection_by_id(id)
	return if c then connection_name(c) else id
end

local function confirm_summary(info: any): string
	if type(info) ~= "table" then
		return ""
	end
	local raw = info.summary
	if type(raw) == "string" then
		return raw
	end
	if type(raw) == "table" then
		local parts: { string } = {}
		for _, key in { "action", "service", "connectionId", "contentHash" } do
			local value = raw[key]
			if type(value) == "string" and value ~= "" then
				table.insert(parts, value)
			end
		end
		if #parts > 0 then
			return table.concat(parts, " · ")
		end
	end
	return ""
end

local function confirm_field(label: Message, value: () -> string, mono: boolean?): Node
	return ui.column {
		w_full = true,
		gap = "$space.1",
		label_text(label),
		ui.text {
			value,
			font = if mono then "$font.mono" else "$font.sans",
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.primary",
			wrap = true,
			selectable = true,
		},
	}
end

local PluginRow = ui.component(function(props: { now: State<any> }): Node
	local now = props.now
	return ds.Settings.Row {
		label = function(): string
			return plugin_name(now:get())
		end,
		description = function(): string
			local p = now:get()
			local names: { string } = {}
			for _, service in plugin_services(p) do
				table.insert(names, service_label(service))
			end
			local text = ui.t("settings.vault.plugins.requested", { services = table.concat(names, ", ") }):get()
			local grants = plugin_grants:get()[tostring(p.id or "")] or {}
			if #grants > 0 then
				local conn_names: { string } = {}
				for _, c in grants do
					table.insert(conn_names, connection_name(c))
				end
				text ..= " · " .. ui.t("settings.vault.plugins.allowed", { connections = table.concat(conn_names, ", ") }):get()
			end
			return text
		end,
		control = ds.Button {
			ui.t("settings.vault.plugins.add"),
			label = function(): string
				return ui.t("settings.vault.plugins.add_label", { name = plugin_name(now:get()) }):get()
			end,
			tone = "secondary",
			size = "sm",
			on_click = function()
				open_grant(now:peek())
			end,
		},
	}
end)

local GrantRow = ui.component(function(props: { now: State<any> }): Node
	local now = props.now
	return ds.Settings.Row {
		label = function(): string
			local item = now:get()
			return `{plugin_name(item.plugin)} · {connection_name(item.connection)}`
		end,
		description = function(): string
			return connection_description(now:get().connection)
		end,
		control = ds.Button {
			ui.t("settings.vault.plugins.revoke"),
			label = function(): string
				local item = now:get()
				return ui.t("settings.vault.plugins.revoke_label", {
					name = plugin_name(item.plugin),
					connection = connection_name(item.connection),
				}):get()
			end,
			tone = "secondary",
			size = "sm",
			busy = function(): boolean
				local item = now:get()
				return grant_revoke_busy:get() == `{tostring(item.plugin_id)}:{tostring(item.connection.id)}`
			end,
			on_click = function()
				local item = now:peek()
				revoke_grant(item.plugin, item.connection)
			end,
		},
	}
end)

local function audit_line(e: any): string
	local parts: { string } = {}
	if type(e.operation) == "string" and e.operation ~= "" then
		table.insert(parts, e.operation)
	end
	if type(e.provider) == "string" and e.provider ~= "" then
		table.insert(parts, e.provider)
	end
	if type(e.record_id) == "string" and e.record_id ~= "" then
		table.insert(parts, e.record_id)
	end
	if type(e.result) == "string" and e.result ~= "" then
		table.insert(parts, e.result)
	end
	return table.concat(parts, " · ")
end

local AuditRow = ui.component(function(props: { now: State<any> }): Node
	local now = props.now
	return ds.Settings.Row {
		truncate = true,
		label = function(): string
			return audit_line(now:get())
		end,
		description = function(): string
			return format_time(now:get().at)
		end,
	}
end)

-- The audit history, oldest first and newest last, in a card whose viewport
-- grows with its entries up to a fixed cap: past that the list scrolls
-- inside the card, built with virtualization, and stays at its newest end.
local AUDIT_MAX_H = 320

local AuditList = ui.component(function(props: { list: State<{ any }> }): Node
	local list = props.list
	local row_h = ui.computed(function(): number
		return ds.Settings.truncated_row_h()
	end)
	local function total_h(): number
		local n = #list:get()
		if n == 0 then
			return 0
		end
		return n * row_h:get() + (n - 1)
	end
	return ui.column {
		w_full = true,
		rounded = "$radius.xl",
		bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
		border = 1,
		border_color = "$zeron.settings.edge",
		overflow = "hidden",
		ui.scroll {
			id = "vault-audit-scroll",
			w_full = true,
			h = function(): number
				return math.min(total_h(), AUDIT_MAX_H)
			end,
			max_h = AUDIT_MAX_H,
			follow = true,
			scrollbar = true,
			overscroll = "contain",
			fade = { 12, 12 },
			fade_overflow = true,
			ui.list {
				data = list,
				heights = function(): { number }
					local out: { number } = {}
					local h = row_h:get()
					for i in list:get() do
						out[i] = h + (if i > 1 then 1 else 0)
					end
					return out
				end,
				row_text = function(i: number): string
					local e = list:peek()[i]
					return if e ~= nil then `{audit_line(e)}\t{format_time(e.at)}` else ""
				end,
				w_full = true,
				virtualize = "ancestor",
				row = function(_e: any, i: State<number>, now: State<any>): Node
					return ui.column {
						w_full = true,
						ui.show(function(): boolean
							return i:get() > 1
						end, ds.Settings.Rule()),
						AuditRow { now = now },
					}
				end,
			},
		},
	}
end)

local RecordRow = ui.component(function(props: { now: State<any> }): Node
	local now = props.now
	return ds.Settings.Row {
		label = function(): string
			return record_name(now:get())
		end,
		description = function(): string
			return record_description(now:get())
		end,
		control = ui.row {
			gap = "$space.2",
			items = "center",
			ds.Button {
				ui.t("settings.vault.records.reveal"),
				label = function(): string
					return ui.t("settings.vault.records.reveal_label", { name = record_name(now:get()) }):get()
				end,
				tone = "secondary",
				size = "sm",
				disabled = function(): boolean
					return kill_on:get()
				end,
				on_click = function()
					open_reveal(now:peek())
				end,
			},
			ds.IconButton {
				icon = "trash-bin-minimalistic",
				label = function(): string
					return ui.t("settings.vault.records.delete_label", { name = record_name(now:get()) }):get()
				end,
				size = "sm",
				tone = "quiet",
				on_click = function()
					open_remove(now:peek())
				end,
			},
		},
	}
end)

local ConnectionRow = ui.component(function(props: { now: State<any> }): Node
	local now = props.now
	return ds.Settings.Row {
		label = function(): string
			return connection_name(now:get())
		end,
		description = function(): string
			return connection_description(now:get())
		end,
		control = ds.IconButton {
			icon = "trash-bin-minimalistic",
			label = function(): string
				return ui.t("settings.vault.connections.delete_label", { name = connection_name(now:get()) }):get()
			end,
			size = "sm",
			tone = "quiet",
			on_click = function()
				open_conn_remove(now:peek())
			end,
		},
	}
end)

local function storage_text(): string
	local s = status:get()
	if s.storage == "os_secure_store" then
		return ui.t("settings.vault.storage.os"):get()
	end
	return ui.t("settings.vault.storage.key_file"):get()
end

local function storage_summary(): string
	local s = status:get()
	return ui.t("settings.vault.storage.summary", {
		records = tostring(s.records or 0),
		connections = tostring(s.connections or 0),
	}):get()
end

local function reveal_dialog(): Node
	return ds.Dialog {
		open = reveal_open,
		size = "md",
		title = ui.t("settings.vault.reveal.title"),
		body = function(): string
			local r = reveal_record:get()
			return ui.t("settings.vault.reveal.body", { name = if r then record_name(r) else "" }):get()
		end,
		hold = function(): boolean
			return reveal_busy:get()
		end,
		confirm = {
			label = function(): string
				return if reveal_done:get()
					then ui.t("settings.vault.reveal.done"):get()
					else ui.t("settings.vault.reveal.action"):get()
			end,
			keep_open = true,
			busy = function(): boolean
				return reveal_busy:get()
			end,
			on_click = do_reveal,
		},
		build = function(): Node
			return ui.column {
				w_full = true,
				gap = "$space.3",
				ui.show(function(): boolean
					return reveal_error:get() ~= ""
				end, ds.Callout {
					tone = "danger",
					title = ui.t("settings.vault.reveal.failed"),
					body = function(): string
						return reveal_error:get()
					end,
				}),
				ui.show(function(): boolean
					return reveal_done:get()
				end, ui.column {
					w_full = true,
					gap = "$space.2",
					label_text(ui.t("settings.vault.reveal.value")),
					copy_line(function(): string
						return reveal_text:get()
					end),
					label_text(ui.t("settings.vault.reveal.warning")),
				}),
			}
		end,
	}
end

local function conn_remove_dialog(): Node
	return ds.Dialog {
		open = conn_remove_open,
		size = "sm",
		tone = "danger",
		title = ui.t("settings.vault.connections.remove_title"),
		body = function(): string
			local item = conn_remove_item:get()
			return ui.t("settings.vault.connections.remove_body", { name = if item then connection_name(item) else "" }):get()
		end,
		hold = function(): boolean
			return conn_remove_busy:get()
		end,
		confirm = {
			label = ui.t("settings.vault.connections.remove_action"),
			keep_open = true,
			busy = function(): boolean
				return conn_remove_busy:get()
			end,
			on_click = do_conn_remove,
		},
	}
end

local function connect_dialog(): Node
	ui.effect(function()
		if not connect_open:get() then
			if connect_secret:get() ~= "" then
				connect_secret:set("")
			end
			if connect_totp:get() ~= "" then
				connect_totp:set("")
			end
			if connect_client_secret:get() ~= "" then
				connect_client_secret:set("")
			end
			if oauth_code:get() ~= "" then
				oauth_code:set("")
			end
		end
	end)
	return ds.Dialog {
		open = connect_open,
		size = "md",
		title = ui.t("settings.vault.connect.title"),
		body = ui.t("settings.vault.connect.body"),
		hold = function(): boolean
			return connect_busy:get()
		end,
		confirm = {
			label = function(): string
				if connect_mode:get() == "oauth" then
					return if oauth_phase:get() == "code"
						then ui.t("settings.vault.connect.finish"):get()
						else ui.t("settings.vault.connect.start"):get()
				end
				return ui.t("settings.vault.connect.save"):get()
			end,
			keep_open = true,
			busy = function(): boolean
				return connect_busy:get()
			end,
			disabled = function(): boolean
				if connect_mode:get() == "oauth" then
					if oauth_phase:get() == "code" then
						return trim(oauth_code:get()) == ""
					end
					return trim(connect_scopes:get()) == ""
						or trim(connect_client_id:get()) == ""
						or trim(connect_auth_endpoint:get()) == ""
						or trim(connect_token_endpoint:get()) == ""
						or trim(connect_redirect_uri:get()) == ""
						or #list_lines(connect_endpoints:get()) == 0
				end
				return trim(connect_secret:get()) == "" or #list_lines(connect_endpoints:get()) == 0
			end,
			on_click = submit_connect,
		},
		build = function(): Node
			return ui.column {
				w_full = true,
				gap = "$space.3",
				ui.show(function(): boolean
					return connect_error:get() ~= ""
				end, ds.Callout {
					tone = "danger",
					title = function(): string
						if connect_mode:get() == "oauth" then
							return if oauth_phase:get() == "code"
								then ui.t("settings.vault.connect.complete_failed"):get()
								else ui.t("settings.vault.connect.start_failed"):get()
						end
						return ui.t("settings.vault.connect.failed"):get()
					end,
					body = function(): string
						return connect_error:get()
					end,
				}),
				ui.show(function(): boolean
					return oauth_phase:get() == "code"
				end, ui.column {
					w_full = true,
					gap = "$space.3",
					label_text(ui.t("settings.vault.connect.authorization_url")),
					copy_line(function(): string
						return oauth_url:get()
					end),
					ds.Button {
						ui.t("settings.vault.connect.open_browser"),
						tone = "secondary",
						size = "sm",
						on_click = function()
							local url = oauth_url:get()
							if url ~= "" then
								host.invoke("open_url", url)
							end
						end,
					},
					ds.TextField {
						value = oauth_code,
						label = ui.t("settings.vault.connect.code"),
						inputmode = "text",
						w_full = true,
					},
					label_text(ui.t("settings.vault.connect.code_hint")),
				}),
				ui.show(function(): boolean
					return oauth_phase:get() ~= "code"
				end, ui.column {
					w_full = true,
					gap = "$space.3",
					ds.Segmented {
						value = connect_mode,
						fill = true,
						label = ui.t("settings.vault.connect.mode"),
						options = {
							{ value = "password", label = ui.t("settings.vault.connect.mode_password") },
							{ value = "oauth", label = ui.t("settings.vault.connect.mode_oauth") },
						},
					},
					ds.Select {
						value = connect_service,
						label = ui.t("settings.vault.connect.service"),
						w_full = true,
						options = function(): { any }
							return {
								{ value = "mail", label = ui.t("settings.vault.connect.service_mail"):get() },
								{ value = "google", label = ui.t("settings.vault.connect.service_google"):get() },
								{ value = "apple", label = ui.t("settings.vault.connect.service_apple"):get() },
							}
						end,
					},
					ds.TextField {
						value = connect_label,
						label = ui.t("settings.vault.connect.account_label"),
						placeholder = ui.t("settings.vault.connect.account_label_placeholder"),
						w_full = true,
					},
					ui.show(function(): boolean
						return connect_mode:get() == "password"
					end, ui.column {
						w_full = true,
						gap = "$space.3",
						ds.TextField {
							value = connect_username,
							label = ui.t("settings.vault.connect.username"),
							w_full = true,
						},
						ds.TextField {
							value = connect_email,
							label = ui.t("settings.vault.connect.email"),
							inputmode = "email",
							w_full = true,
						},
						ds.TextField {
							value = connect_secret,
							label = ui.t("settings.vault.connect.secret"),
							password = true,
							w_full = true,
						},
						ds.TextField {
							value = connect_totp,
							label = ui.t("settings.vault.connect.totp"),
							password = true,
							w_full = true,
						},
					}),
					ui.show(function(): boolean
						return connect_mode:get() == "oauth"
					end, ui.column {
						w_full = true,
						gap = "$space.3",
						ds.TextField {
							value = connect_scopes,
							label = ui.t("settings.vault.connect.scopes"),
							hint = ui.t("settings.vault.connect.scopes_hint"),
							w_full = true,
						},
						ds.TextField {
							value = connect_client_id,
							label = ui.t("settings.vault.connect.client_id"),
							w_full = true,
						},
						ds.TextField {
							value = connect_client_secret,
							label = ui.t("settings.vault.connect.client_secret"),
							password = true,
							w_full = true,
						},
						ds.TextField {
							value = connect_auth_endpoint,
							label = ui.t("settings.vault.connect.authorization_endpoint"),
							placeholder = "https://accounts.example.com/authorize",
							inputmode = "url",
							w_full = true,
						},
						ds.TextField {
							value = connect_token_endpoint,
							label = ui.t("settings.vault.connect.token_endpoint"),
							placeholder = "https://accounts.example.com/token",
							inputmode = "url",
							w_full = true,
						},
						ds.TextField {
							value = connect_redirect_uri,
							label = ui.t("settings.vault.connect.redirect_uri"),
							inputmode = "url",
							w_full = true,
						},
					}),
					ds.TextField {
						value = connect_endpoints,
						label = ui.t("settings.vault.connect.endpoints"),
						placeholder = "https://imap.example.com",
						w_full = true,
					},
					label_text(ui.t("settings.vault.connect.endpoints_hint")),
				}),
			}
		end,
	}
end

local function grant_dialog(): Node
	ui.effect(function()
		if not grant_open:get() and grant_busy:peek() then
			grant_busy:set(false)
		end
	end)
	return ds.Dialog {
		open = grant_open,
		size = "md",
		title = function(): string
			return ui.t("settings.vault.plugins.dialog_title", { name = plugin_name(grant_plugin:get()) }):get()
		end,
		body = function(): string
			return ui.t("settings.vault.plugins.dialog_body", { name = plugin_name(grant_plugin:get()) }):get()
		end,
		hold = function(): boolean
			return grant_busy:get()
		end,
		confirm = {
			label = ui.t("settings.vault.plugins.allow"),
			keep_open = true,
			busy = function(): boolean
				return grant_busy:get()
			end,
			disabled = function(): boolean
				local p = grant_plugin:get()
				if not p or grant_connection:get() == "" then
					return true
				end
				return #grant_selected_actions(p) == 0
			end,
			on_click = submit_grant,
		},
		build = function(): Node
			local actions = ui.computed(function(): { any }
				local p = grant_plugin:get()
				local c = connection_by_id(grant_connection:get())
				local service = if type(c) == "table" and type(c.service) == "string" then c.service else ""
				local out: { any } = {}
				if p then
					for _, action in actions_for_service(p, service) do
						table.insert(out, { id = action })
					end
				end
				return out
			end)
			return ui.column {
				w_full = true,
				gap = "$space.3",
				ui.show(function(): boolean
					return grant_error:get() ~= ""
				end, ds.Callout {
					tone = "danger",
					title = ui.t("settings.vault.plugins.allow_failed"),
					body = function(): string
						return grant_error:get()
					end,
				}),
				ui.show(function(): boolean
					return #plugin_connections_available(grant_plugin:get()) == 0
				end, ds.Callout {
					tone = "warning",
					title = ui.t("settings.vault.plugins.no_connection_title"),
					body = ui.t("settings.vault.plugins.no_connection"),
				}),
				ui.show(function(): boolean
					return #plugin_connections_available(grant_plugin:get()) > 0
				end, ui.column {
					w_full = true,
					gap = "$space.3",
					ds.Select {
						value = grant_connection,
						label = ui.t("settings.vault.plugins.connection"),
						w_full = true,
						options = function(): { any }
							local out: { any } = {}
							for _, c in plugin_connections_available(grant_plugin:get()) do
								table.insert(out, {
									value = tostring(c.id),
									label = connection_name(c),
									description = connection_description(c),
								})
							end
							return out
						end,
						on_change = function(value: any)
							local connection_id = tostring(value)
							grant_connection:set(connection_id)
							reset_grant_actions(grant_plugin:get(), connection_id)
						end,
					},
					label_text(ui.t("settings.vault.plugins.actions")),
					ui.each(actions, function(item: any, _i: number, row: State<any>): Node
						local action = tostring(row:get().id or item.id)
						return ds.Checkbox {
							value = function(): boolean
								return grant_actions:get()[action] == true
							end,
							on_change = function(on: boolean)
								grant_actions:set_key({ action }, if on then true else nil)
							end,
							label = action,
							name = action,
						}
					end, {
						key = function(item: any): string
							return tostring(item.id)
						end,
					}),
				}),
			}
		end,
	}
end

local function confirm_dialog(): Node
	return ds.Dialog {
		open = confirm_open,
		size = "md",
		title = ui.t("settings.vault.confirmations.dialog_title"),
		body = function(): string
			local phase = confirm_phase:get()
			if phase == "input" then
				return ui.t("settings.vault.confirmations.dialog_body"):get()
			elseif phase == "confirmed" then
				return ui.t("settings.vault.confirmations.confirmed_hint"):get()
			end
			return ui.t("settings.vault.confirmations.review_body"):get()
		end,
		hold = function(): boolean
			return confirm_busy:get()
		end,
		confirm = {
			label = function(): string
				local phase = confirm_phase:get()
				if phase == "input" then
					return ui.t("settings.vault.confirmations.lookup"):get()
				elseif phase == "confirmed" then
					return ui.t("settings.vault.confirmations.done"):get()
				end
				local info = confirm_info:get()
				if type(info) == "table" and info.confirmed == true then
					return ui.t("settings.vault.confirmations.confirmed_badge"):get()
				end
				return ui.t("settings.vault.confirmations.confirm_once"):get()
			end,
			keep_open = true,
			busy = function(): boolean
				return confirm_busy:get()
			end,
			disabled = function(): boolean
				local phase = confirm_phase:get()
				if phase == "input" then
					return trim(confirm_code:get()) == ""
				elseif phase == "review" then
					local info = confirm_info:get()
					return type(info) ~= "table" or info.confirmed == true
				end
				return false
			end,
			on_click = function()
				local phase = confirm_phase:get()
				if phase == "input" then
					confirm_lookup()
				elseif phase == "review" then
					confirm_allow()
				else
					close_confirm()
				end
			end,
		},
		build = function(): Node
			return ui.column {
				w_full = true,
				gap = "$space.3",
				ui.show(function(): boolean
					return confirm_error:get() ~= ""
				end, ds.Callout {
					tone = "danger",
					title = ui.t("settings.vault.confirmations.lookup_failed"),
					body = function(): string
						return confirm_error:get()
					end,
				}),
				ui.show(function(): boolean
					return confirm_phase:get() == "input"
				end, ds.TextField {
					value = confirm_code,
					label = ui.t("settings.vault.confirmations.code"),
					w_full = true,
					autofocus = true,
				}),
				ui.show(function(): boolean
					return confirm_phase:get() ~= "input"
				end, ui.column {
					w_full = true,
					gap = "$space.3",
					confirm_field(ui.t("settings.vault.confirmations.action"), function(): string
						local info = confirm_info:get()
						return if type(info) == "table" then tostring(info.action or "") else ""
					end),
					confirm_field(ui.t("settings.vault.confirmations.connection"), function(): string
						return confirm_connection_name(confirm_info:get())
					end),
					confirm_field(ui.t("settings.vault.confirmations.summary"), function(): string
						return confirm_summary(confirm_info:get())
					end),
					ui.column {
						w_full = true,
						gap = "$space.1",
						label_text(ui.t("settings.vault.confirmations.hash")),
						copy_line(function(): string
							local info = confirm_info:get()
							return if type(info) == "table" then tostring(info.actionHash or "") else ""
						end),
					},
					confirm_field(ui.t("settings.vault.confirmations.expires"), function(): string
						local info = confirm_info:get()
						return if type(info) == "table" then format_time(info.expiresAt) else ""
					end),
					ui.show(function(): boolean
						local info = confirm_info:get()
						return confirm_phase:get() == "review" and type(info) == "table" and info.confirmed == true
					end, ds.Callout {
						tone = "warning",
						title = ui.t("settings.vault.confirmations.confirmed_badge"),
						body = ui.t("settings.vault.confirmations.already_confirmed_body"),
					}),
				}),
				ui.show(function(): boolean
					return confirm_phase:get() == "confirmed"
				end, ds.Callout {
					tone = "success",
					title = ui.t("settings.vault.confirmations.confirmed_title"),
					body = ui.t("settings.vault.confirmations.confirmed_body"),
				}),
				ui.show(function(): boolean
					return confirm_phase:get() == "review"
				end, ui.row {
					w_full = true,
					gap = "$space.2",
					justify = "end",
					ds.Button {
						ui.t("settings.vault.confirmations.cancel_action"),
						tone = "secondary",
						size = "sm",
						busy = function(): boolean
							return confirm_busy:get()
						end,
						on_click = cancel_confirmation,
					},
				}),
			}
		end,
	}
end

local function remove_dialog(): Node
	return ds.Dialog {
		open = remove_open,
		size = "sm",
		tone = "danger",
		title = ui.t("settings.vault.remove.title"),
		body = function(): string
			local r = remove_record:get()
			return ui.t("settings.vault.remove.body", { name = if r then record_name(r) else "" }):get()
		end,
		hold = function(): boolean
			return remove_busy:get()
		end,
		confirm = {
			label = ui.t("settings.vault.remove.action"),
			keep_open = true,
			busy = function(): boolean
				return remove_busy:get()
			end,
			on_click = do_remove,
		},
	}
end

function M.view(): Node
	visits.once("vault", load)
	ui.effect(function()
		local key = plugin_key()
		if loaded:get() and key ~= grants_key then
			grants_key = key
			load_grants()
		end
	end)
	return ds.Settings.Page {
		title = ui.t("settings.vault.title"),
		description = ui.t("settings.vault.description"),
		ui.show(function(): boolean
			return load_failed:get()
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.vault.load_failed.title"),
			body = ui.t("settings.vault.load_failed.body"),
			action = {
				label = ui.t("common.retry") :: any,
				on_click = function()
					visits.again("vault", load)
				end,
			},
		}),
		search.anchor("storage", ds.Settings.Section {
			title = ui.t("settings.vault.storage.title"),
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.vault.storage.label"),
					description = function(): string
						return storage_text()
					end,
					badge = ui.show(function(): boolean
						return status:get().usingKeyFile == true
					end, ds.Badge { ui.t("settings.vault.storage.key_file_badge"), tone = "warning", size = "sm" }),
				},
				ds.Settings.Row {
					label = ui.t("settings.vault.storage.summary_label"),
					description = function(): string
						return storage_summary()
					end,
				},
			},
			ui.show(function(): boolean
				return status:get().usingKeyFile == true
			end, ds.Callout {
				tone = "warning",
				title = ui.t("settings.vault.storage.notice_title"),
				body = function(): string
					local notice = status:get().notice
					if type(notice) == "string" and notice ~= "" then
						return ui.t("settings.vault.storage.notice_body"):get() .. " " .. notice
					end
					return ui.t("settings.vault.storage.notice_body"):get()
				end,
			}),
		}),
		search.anchor("kill_switch", ds.Settings.Section {
			title = ui.t("settings.vault.kill_switch.title"),
			ui.show(function(): boolean
				return kill_on:get()
			end, ds.Callout {
				tone = "warning",
				title = ui.t("settings.vault.kill_switch.on_title"),
				body = ui.t("settings.vault.kill_switch.on_body"),
			}),
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.vault.kill_switch.label"),
					description = ui.t("settings.vault.kill_switch.description"),
					control = ds.Switch {
						value = kill_on,
						label = ui.t("settings.vault.kill_switch.label"),
						on_change = set_kill_switch,
					},
				},
			},
		}),
		search.anchor("records", ds.Settings.Section {
			title = ui.t("settings.vault.records.title"),
			description = ui.t("settings.vault.records.description"),
			ds.Settings.Group {
				ui.show(function(): boolean
					return #records:get() == 0
				end, ds.Settings.Row {
					label = ui.t("settings.vault.records.empty"),
					description = ui.t("settings.vault.records.empty_description"),
				}),
				ui.each(records, function(_r: any, _i: number, row: State<any>): Node
					return RecordRow { now = row }
				end, {
					key = function(r: any): string
						return tostring(r.id)
					end,
					w_full = true,
				}),
			},
		}),
		search.anchor("connections", ds.Settings.Section {
			title = ui.t("settings.vault.connections.title"),
			description = ui.t("settings.vault.connections.description"),
			trail = ds.Button {
				ui.t("settings.vault.connect.action"),
				tone = "secondary",
				size = "sm",
				on_click = open_connect,
			},
			ds.Settings.Group {
				ui.show(function(): boolean
					return #connections:get() == 0
				end, ds.Settings.Row {
					label = ui.t("settings.vault.connections.empty"),
				}),
				ui.each(connections, function(_c: any, _i: number, row: State<any>): Node
					return ConnectionRow { now = row }
				end, {
					key = function(c: any): string
						return tostring(c.id)
					end,
					w_full = true,
				}),
			},
		}),
		search.anchor("plugins", ds.Settings.Section {
			title = ui.t("settings.vault.plugins.title"),
			description = ui.t("settings.vault.plugins.description"),
			ds.Settings.Group {
				ui.show(function(): boolean
					return #plugin_list:get() == 0
				end, ds.Settings.Row {
					label = ui.t("settings.vault.plugins.empty"),
					description = ui.t("settings.vault.plugins.empty_description"),
				}),
				ui.each(plugin_list, function(_p: any, _i: number, row: State<any>): Node
					return PluginRow { now = row }
				end, {
					key = function(p: any): string
						return tostring(p.id)
					end,
					w_full = true,
				}),
				ui.each(grant_rows, function(_g: any, _i: number, row: State<any>): Node
					return GrantRow { now = row }
				end, {
					key = function(g: any): string
						return `{tostring(g.plugin_id)}:{tostring(g.connection.id)}`
					end,
					w_full = true,
				}),
			},
		}),
		search.anchor("confirmations", ds.Settings.Section {
			title = ui.t("settings.vault.confirmations.title"),
			description = ui.t("settings.vault.confirmations.description"),
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.vault.confirmations.review_label"),
					description = ui.t("settings.vault.confirmations.review_description"),
					control = ds.Button {
						ui.t("settings.vault.confirmations.review"),
						tone = "secondary",
						size = "sm",
						on_click = open_confirm,
					},
				},
			},
		}),
		search.anchor("audit", ds.Settings.Section {
			title = ui.t("settings.vault.audit.title"),
			description = ui.t("settings.vault.audit.description"),
			ui.show(function(): boolean
				return #entries:get() == 0
			end, ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.vault.audit.empty"),
				},
			}),
			ui.show(function(): boolean
				return #entries:get() > 0
			end, AuditList { list = entries }),
		}),
		reveal_dialog(),
		remove_dialog(),
		conn_remove_dialog(),
		connect_dialog(),
		grant_dialog(),
		confirm_dialog(),
	}
end

return M

-- Settings → Vault: this device's Local Vault. What it holds (never the
-- values, until a person asks to reveal one), how its key is kept (the OS
-- secure store, or the owner-only fallback file with its notice), the kill
-- switch, and the audit log. Reveal and delete are local-only engine calls;
-- a revealed value lives only in its dialog and is never written anywhere.

local ds = require("@ds")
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
		label = function(): string
			return audit_line(now:get())
		end,
		description = function(): string
			return format_time(now:get().at)
		end,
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
		search.anchor("audit", ds.Settings.Section {
			title = ui.t("settings.vault.audit.title"),
			description = ui.t("settings.vault.audit.description"),
			ds.Settings.Group {
				ui.show(function(): boolean
					return #entries:get() == 0
				end, ds.Settings.Row {
					label = ui.t("settings.vault.audit.empty"),
				}),
				ui.each(entries, function(_e: any, _i: number, row: State<any>): Node
					return AuditRow { now = row }
				end, {
					key = function(e: any): string
						return tostring((e.operation or "") .. ":" .. tostring(e.at or "") .. ":" .. tostring(e.record_id or ""))
					end,
					w_full = true,
				}),
			},
		}),
		reveal_dialog(),
		remove_dialog(),
		conn_remove_dialog(),
	}
end

return M

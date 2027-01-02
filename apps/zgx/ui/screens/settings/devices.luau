-- Settings → Devices: the computers your sessions sync across, the
-- shipping app's Devices (crates/ui settings/devices.rs): this one first,
-- each with its system, the Crosspond it runs, and whether it's there now or
-- when it last was. Each row's ⋯ renames it in place (every device then
-- shows the name) and removes another one from your account: gone from the
-- list everywhere and never dialed again, its sessions and projects kept
-- (the engine's `removeDevice`). Not this device (its own Crosspond writes it
-- back as it starts), and not one online now (its Crosspond is running, maybe
-- with sessions working, and they'd drop out from under it): Remove says
-- why instead. Cloud's machines aren't listed (they come and go with their
-- sessions).
--
-- Under the list, direct sync (ADR 0038, ADR 0039, ADR 0081, issue #436):
-- this host's side and this device's side of it.
--
-- The host's: the asks waiting for a decision (`ListDirectDevices`, approved
-- or refused with `ResolveDirectDevice`), the devices it already lets in, and
-- each one's Revoke behind a confirm. A device that stopped polling is still
-- listed (a person can see who asked and left) but cannot be approved: the
-- engine mints nothing for it.
--
-- The device's: the computers this device works with (`ListDirectHosts`), the
-- one in use, switching (`ActivateDirectHost`, or `DeactivateDirectHost` to
-- work on this machine without forgetting the paired hosts — issue #826 —
-- then a restart, since the engine dials its active host as it starts),
-- forgetting one, a tailnet Scan (`ScanDirectHosts`), and a pasted pairing
-- string checked through its own pin before it is kept (`ValidateDirectPairing`,
-- `AddDirectHost`).
--
-- And the string itself: whether the engine is serving its rooms, the ON/OFF
-- switch that persists the explicit choice (issue #626; env still wins, and a
-- viewer or busy port stays Off with its reason), the address it advertises,
-- and the `crosspond-sync://host:port?token=…&pin=…` a device pastes to pair.
-- The string is the engine's (`GetDirectSync`, src/settings.rs)
-- — the same one `<data dir>/direct/pairing.txt` holds, never re-read from that
-- file here, since the engine knows the host it advertises and the file does
-- not. It is a credential: masked until Revealed, copied through the
-- pasteboard, and never put in a toast or a log (as is a pasted one: nothing
-- here reads one back).
--
-- The list is the engine's (account/sessions `now.devices`), a keyed
-- `Settings.Each`, so a device coming online, renamed, or arriving changes
-- its row alone. Before the engine answers, skeleton rows hold its place;
-- with no engine, a callout says so.

local ds = require("@ds")
local Menu = require("@ds/menu")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local status = require("@ds/status")
local sessions = require("@account/sessions")
local search = require("@app/screens/settings/search")
local rename = require("@app/screens/settings/rename_row")
local host = require("@app/screens/settings/host")
local visits = require("@app/screens/settings/visits")

local M = {}

M.ID = "devices"
M.TITLE = "Devices"

search.index(M.ID, ui.t("settings.devices.title"), ui.t("settings.devices.terms"), {
	{ key = "devices", title = ui.t("settings.devices.yours.label"), terms = ui.t("settings.devices.yours.terms") },
	{ key = "devices", title = ui.t("settings.devices.rename_one.label"), terms = ui.t("settings.devices.rename_one.terms") },
	{ key = "devices", title = ui.t("settings.devices.remove_one.label"), terms = ui.t("settings.devices.remove_one.terms") },
	{ key = "direct_sync", title = ui.t("settings.devices.direct_sync.search_label"), terms = ui.t("settings.devices.direct_sync.terms") },
	{ key = "pairing", title = ui.t("settings.devices.pairing.search_label"), terms = ui.t("settings.devices.pairing.terms") },
	{ key = "connect", title = ui.t("settings.devices.connect.search_label"), terms = ui.t("settings.devices.connect.terms") },
	{ key = "identity", title = ui.t("settings.devices.identity.search_label"), terms = ui.t("settings.devices.identity.terms") },
})

local PLATFORMS: { [string]: string } = {
	macos = "macOS",
	linux = "Linux",
	windows = "Windows",
	ios = "iOS",
	android = "Android",
}

-- What the line under a device's name says: its system, its Crosspond, and
-- whether it's there (in the locale shown: read where it's drawn).
function M.describe(d: sessions.Device, now: number): string
	local parts = { PLATFORMS[d.platform] or d.platform }
	if d.version then
		table.insert(parts, `v{d.version}`)
	end
	-- (This device says so in its badge, as the gallery's device rows do.)
	if d.here then
		return table.concat(parts, " · ")
	elseif d.online then
		table.insert(parts, ui.t("settings.devices.online"):get())
	elseif d.seen then
		table.insert(parts, ui.t("settings.devices.last_seen", { ago = status.ago(math.max(0, now - d.seen)) }):get())
	else
		table.insert(parts, ui.t("settings.devices.offline"):get())
	end
	return table.concat(parts, " · ")
end


-- Renaming: which device (its id; "" none) and the name being typed.
-- Removing: which one is asked about, and whether that's on its way.
local renaming = ui.state("settings_device_renaming", "")
local new_name = ui.state("settings_device_name", "")
local removing = ui.state("settings_device_removing", "")
-- (Its name as it was asked about: the dialog keeps it while it leaves, the
-- device gone by then.)
local removing_name = ui.state("settings_device_removing_name", "")
local removing_open = ui.state("settings_device_removing_open", false)
local removing_busy = ui.state("settings_device_removing_busy", false)
-- Names saved and not yet back from the engine, by device: shown meanwhile,
-- so a rename never flickers back to the old name.
local pending = ui.state("settings_device_pending_names", {} :: { [string]: string })

local function device(id: string): sessions.Device?
	for _, d in sessions.devices:get() or {} do
		if d.id == id then
			return d
		end
	end
	return nil
end

local function trimmed(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function name_of(d: sessions.Device): string
	return pending:get()[d.id] or d.name
end

local function set_pending(id: string, name: string?)
	pending:set_key(id, name)
end

-- What the engine sends back settles a pending name.
ui.effect(function()
	local waiting = pending:get()
	for id, name in waiting do
		local d = device(id)
		if not d or d.name == name then
			set_pending(id, nil)
		end
	end
end)

-- Why a change didn't go, in words (an outcome word from the host).
local function why(err: any): string
	local word = if type(err) == "string" then err elseif type(err) == "table" or type(err) == "userdata" then err.message else nil
	if word == "offline" then
		return ui.t("settings.engine.offline"):get()
	elseif word == "online" then
		return ui.t("settings.devices.online_now"):get()
	elseif word == "outdated" then
		return ui.t("settings.engine.outdated"):get()
	end
	return ui.t("settings.devices.try_later"):get()
end

local function save_rename(id: string)
	local name = trimmed(new_name:peek())
	renaming:set("")
	local d = device(id)
	if not d or name == "" or name == name_of(d) then
		return
	end
	set_pending(id, name)
	sessions.rename_device(id, name):after(function() end, function(err: any)
		set_pending(id, nil)
		toast.show { title = ui.t("settings.devices.couldnt_rename"):get(), body = why(err), tone = "danger" }
	end)
end

local function remove()
	local id = removing:peek()
	if id == "" or removing_busy:peek() then
		return
	end
	removing_busy:set(true)
	sessions.remove_device(id):after(function()
		ui.batch(function()
			removing_busy:set(false)
			removing_open:set(false)
		end)
	end, function(err: any)
		ui.batch(function()
			removing_busy:set(false)
			removing_open:set(false)
		end)
		toast.show { title = ui.t("settings.devices.couldnt_remove"):get(), body = why(err), tone = "danger" }
	end)
end

-- A device's glyph, by its system (Settings' pages draw devices with it).
function M.icon(platform: string): any
	return if platform == "linux" then "remote-server" elseif platform == "ios" or platform == "android" then "smartphone" else "laptop"
end
local icon_of = M.icon

-- Which computer a per-device page shows (Providers, Plugins): a choice at
-- its title's end once there's more than this one, this one first, one
-- that's away saying so. `shown` is the device shown (nil: this one);
-- choosing one calls `choose` with its id. Built once: its options follow
-- the devices as they come, go and are renamed, and the choice follows
-- `shown`.
-- (`extra`: more choices after the computers, each `{ value, label, icon }`:
-- Providers' Cloud, whose accounts every Cloud machine uses.)
function M.picker(shown: () -> string?, choose: (id: string) -> (), extra: (() -> { any })?): Node
	local function computers(): { sessions.Device }
		return sessions.computers(sessions.devices:get(), true)
	end
	local function here(): string
		for _, d in sessions.devices:get() or {} do
			if d.here then
				return d.id
			end
		end
		return ""
	end
	local function extras(): { any }
		return if extra then extra() else {}
	end
	return ui.show(
		function(): boolean
			return #computers() > 1 or #extras() > 0
		end,
		ui.component(function(): Node
			local chosen = ui.use_state(shown() or here())
			ui.effect(function()
				local id = shown() or here()
				if id ~= chosen:peek() then
					chosen:set(id)
				end
			end)
			return ds.Select {
				value = chosen,
				name = ui.t("settings.providers.device"),
				size = "sm",
				w = 200,
				options = function(): { any }
					local options = {}
					for _, d in computers() do
						table.insert(options, {
							value = d.id,
							label = d.name,
							icon = icon_of(d.platform),
							description = if not d.here and d.online == false then ui.t("settings.devices.offline") else nil,
						})
					end
					for _, e in extras() do
						table.insert(options, e)
					end
					return options
				end,
				on_change = choose,
			}
		end)({})
	)
end

-- The page's clock, which ticks the "last seen" lines over once a minute
-- while the page shows (M.view makes it; its rows read it).
local clock: State<number> = ui.state("settings_devices_clock", 0)

-- A device's row: its name (a field in its place while renaming), its
-- system and whether it's there, and its ⋯.
local function device_row(_d: sessions.Device, _i: number, d: State<sessions.Device>): Node
	local id = d:peek().id
	local menu_open = ui.use_state(false)
	local trigger = ui.ref()
	local function editing(): boolean
		return renaming:get() == id
	end
	-- (Back on the ⋯ once a rename is done, so the keyboard carries on.)
	local function refocus()
		ui.after(0, function()
			local el = trigger:peek()
			if el then
				el:focus()
			end
		end)
	end
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = ui.t("settings.devices.more_for", { name = d:peek().name }),
		size = "md",
		tone = "quiet",
		on_click = function()
			menu_open:set(not menu_open:peek())
		end,
	}
	local function online(): boolean
		return d:get().online == true
	end
	local remove_row = Menu.Row {
		icon = "trash-bin-minimalistic",
		label = locale.s("settings.devices.remove"),
		danger = true,
		on_click = function()
			menu_open:set(false)
			removing:set(id)
			removing_name:set(name_of(d:peek()))
			removing_open:set(true)
		end,
	}
	-- (Online now: there, saying why it can't go yet.)
	local remove_later = Menu.Row {
		icon = "trash-bin-minimalistic",
		label = locale.s("settings.devices.remove"),
		description = locale.s("settings.devices.remove_online"),
		disabled = true,
	}
	local menu = ui.menu(Menu.panel {
		open = menu_open,
		anchor = more,
		placement = { side = "bottom", align = "end", offset = 4 },
		w = 232,
		Menu.Group {
			Menu.Row {
				icon = "pen",
				label = locale.s("settings.devices.rename"),
				on_click = function()
					menu_open:set(false)
					new_name:set(name_of(d:peek()))
					renaming:set(id)
				end,
			},
		},
		-- (Never this device: its own Crosspond writes it back as it starts.)
		if d:peek().here
			then nil
			else ui.column {
				w_full = true,
				Menu.Rule {},
				Menu.Group {
					ui.show(function(): boolean
						return not online()
					end, remove_row),
					ui.show(online, remove_later),
				},
			},
	})
	local icon = icon_of(d:peek().platform)
	return rename.Row {
		row = ds.Settings.Row {
			label = function(): string
				return name_of(d:get())
			end,
			description = function(): string
				return M.describe(d:get(), clock:get())
			end,
			lead = rename.lead(icon),
			badge = if d:peek().here then ds.Badge { ui.t("settings.devices.this_device"), size = "sm" } else nil,
			truncate = true,
			control = ui.div { ref = trigger, menu },
		},
		lead = function(): Node
			return rename.lead(icon)
		end,
		editing = editing,
		value = new_name,
		name = ui.t("settings.devices.name_of", { name = d:peek().name }),
		can_save = function(): boolean
			return trimmed(new_name:get()) ~= ""
		end,
		on_save = function()
			save_rename(id)
			refocus()
		end,
		on_cancel = function()
			renaming:set("")
			refocus()
		end,
	}
end

-- What the list shows: the devices, or (none yet) whether they're on their
-- way, there's no engine to ask, or there are none.
local function list_kind(list: State<{ sessions.Device }>): string
	if #list:get() > 0 then
		return "devices"
	end
	local s = sessions.state:get()
	return if s == "offline" then "offline" elseif s == "ready" then "none" else "loading"
end

-- This host: the devices it lets in, and the asks waiting for a person ──
--
-- Direct sync (ADR 0038, ADR 0077): when this engine serves its rooms itself,
-- another device pairs with it by one string and asks once to be let in. The
-- host's side is three things a person at this machine does (issue #436):
--
--   * approve or refuse an ask (a device that just pasted the string),
--   * see who is paired, and revoke one — one click, one device, and the
--     sockets it already holds go with it,
--   * copy this computer's pairing string for the next device.
--
-- The list is the engine's (`ListDirectDevices`, src/settings.rs): it never
-- carries a bearer, only names and when. A decision is `ResolveDirectDevice`.

type DirectDevice = {
	id: string,
	name: string,
	platform: string?,
	pairedAt: number?,
	isHost: boolean?,
	legacy: boolean?,
}
type DirectAsk = {
	id: string,
	name: string,
	platform: string?,
	requestedAt: number?,
	live: boolean?,
}
type DirectDevices = {
	listening: boolean?,
	name: string?,
	port: number?,
	fingerprint: string?,
	devices: { DirectDevice }?,
	requests: { DirectAsk }?,
}

local direct_devices = ui.state("settings_direct_devices", nil :: DirectDevices?)
local direct_devices_error = ui.state("settings_direct_devices_error", nil :: string?)
-- The ask or device a decision is in flight for (so its button says so), and
-- the device being revoked behind its confirm.
local deciding = ui.state("settings_direct_deciding", "")
local revoking = ui.state("settings_direct_revoking", "")
local revoke_open = ui.state("settings_direct_revoke_open", false)
local revoke_name = ui.state("settings_direct_revoke_name", "")

local function load_direct_devices()
	host.call("settings.direct_devices"):after(function(v: any)
		direct_devices:set(v :: DirectDevices?)
		direct_devices_error:set(nil)
	end, function(err: any)
		direct_devices_error:set(if type(err) == "string" then err else tostring(err))
	end)
end

-- Approve or refuse one ask; revoke one device. `kind` is "approve",
-- "refuse" or "revoke".
local function decide(id: string, kind: string)
	if deciding:peek() ~= "" then
		return
	end
	deciding:set(id)
	host.call("settings.resolve_direct_device", { id = id, kind = kind }):after(function()
		deciding:set("")
		load_direct_devices()
	end, function(err: any)
		deciding:set("")
		toast.show {
			title = ui.t("settings.devices.pairing.couldnt"):get(),
			body = why(err),
			tone = "danger",
		}
		load_direct_devices()
	end)
end

local function revoke()
	local id = revoking:peek()
	if id == "" then
		return
	end
	decide(id, "revoke")
	ui.batch(function()
		revoking:set("")
		revoke_open:set(false)
	end)
end

-- This host's pairing string, asked once a visit (ADR 0038, ADR 0039): the
-- engine answers it (`GetDirectSync`), the same string
-- `<data dir>/direct/pairing.txt` holds. `{enabled, host, port, fingerprint,
-- pairing, loopback}`.
type DirectSync = {
	enabled: boolean,
	host: string?,
	port: number?,
	fingerprint: string?,
	pairing: string?,
	loopback: boolean?,
	-- Off because the listener could not start, a viewer stays a viewer, or
	-- the environment decided (issue #626).
	reason: string?,
	-- The explicit choice kept by the toggle, if any.
	preference: boolean?,
	-- Set when ZERON_DIRECT_SYNC/ZERON_DIRECT_SYNC_PORT decides: the switch
	-- follows it and says so rather than pretending to change it.
	envOverride: boolean?,
	-- The connection kind this start uses, the persisted choice, and the kind
	-- the environment pins (issue #650): "local" or "tailscale".
	kind: string?,
	preferenceKind: string?,
	envKindOverride: string?,
}

local direct_sync = ui.state("settings_direct_sync", nil :: DirectSync?)
local direct_error = ui.state("settings_direct_sync_error", nil :: string?)
local direct_toggling = ui.state("settings_direct_sync_toggling", false)
-- Revealed for this visit only: off again on the next, and never kept.
local direct_revealed = ui.state("settings_direct_sync_revealed", false)
local direct_copied = ui.state("settings_direct_sync_copied", false)
-- The string as a QR code (issue #531), asked for only while the page shows
-- it: `{ width, rows }`, each row "1" (dark) and "0". The code is the same
-- bearer secret as the string, so it is dropped when the visit ends rather
-- than kept for the next one.
local direct_qr_open = ui.state("settings_direct_sync_qr_open", false)
local direct_qr = ui.state("settings_direct_sync_qr", nil :: any)
local direct_qr_error = ui.state("settings_direct_sync_qr_error", nil :: string?)
local direct_qr_busy = ui.state("settings_direct_sync_qr_busy", false)

local function load_direct()
	host.call("settings.direct_sync"):after(function(v: any)
		direct_sync:set(v :: DirectSync?)
		direct_error:set(nil)
	end, function(err: any)
		local word = if type(err) == "table" or type(err) == "userdata" then err.message else tostring(err)
		direct_error:set(word)
	end)
end

-- The switch shows the explicit choice when one is kept; when the environment
-- decides, it shows that and cannot move. The row's state line still says
-- whether the listener is actually on (a port collision can keep it Off even
-- while the switch is On).
local function direct_switch_on(d: DirectSync): boolean
	if d.envOverride ~= nil then
		return d.envOverride
	end
	if d.preference ~= nil then
		return d.preference
	end
	return d.enabled
end

local function direct_switch_disabled(d: DirectSync): boolean
	return d.envOverride ~= nil or direct_toggling:get()
end

-- The connection kind shown by the picker: the environment's choice when it
-- pins one, else the saved choice, else what this start resolved to.
local function direct_kind(d: DirectSync): string
	if d.envKindOverride ~= nil then
		return d.envKindOverride
	end
	if d.preferenceKind ~= nil then
		return d.preferenceKind
	end
	return d.kind or "local"
end

local function direct_kind_disabled(d: DirectSync): boolean
	return d.envKindOverride ~= nil or direct_toggling:get()
end

-- Toggle direct sync: save the choice in the engine, then restart it so the
-- listener starts or stops as chosen. The engine's answer carries the new
-- preference at once; the pairing material is untouched either way.
local function set_direct_enabled(on: boolean)
	if direct_toggling:peek() or direct_sync:peek() == nil then
		return
	end
	direct_toggling:set(true)
	host.call("settings.set_direct_sync", { enabled = on }):after(function(v: any)
		local updated = type(v) == "table" and v.enabled ~= nil
		ui.batch(function()
			direct_toggling:set(false)
			if updated then
				direct_sync:set(v :: DirectSync)
				direct_error:set(nil)
			end
		end)
		if not updated then
			load_direct()
		end
		-- (The listener reads the saved choice at startup.)
		host.call("engine.restart")
	end, function(err: any)
		ui.batch(function()
			direct_toggling:set(false)
		end)
		load_direct()
		toast.show {
			title = ui.t("settings.devices.direct_sync.couldnt_toggle"):get(),
			body = why(err),
			tone = "danger",
		}
	end)
end

-- Change the connection kind: save it in the engine, then restart so the
-- listener advertises/binds as chosen. The pairing material is untouched.
local function set_direct_kind(kind: string)
	if direct_toggling:peek() or direct_sync:peek() == nil then
		return
	end
	local cur = direct_sync:peek()
	if cur == nil or direct_kind(cur) == kind then
		return
	end
	direct_toggling:set(true)
	host.call("settings.set_direct_sync", { kind = kind }):after(function(v: any)
		local updated = type(v) == "table" and v.preferenceKind ~= nil
		ui.batch(function()
			direct_toggling:set(false)
			if updated then
				direct_sync:set(v :: DirectSync)
				direct_error:set(nil)
			end
		end)
		if not updated then
			load_direct()
		end
		host.call("engine.restart")
	end, function(err: any)
		ui.batch(function()
			direct_toggling:set(false)
		end)
		load_direct()
		toast.show {
			title = ui.t("settings.devices.direct_sync.couldnt_kind"):get(),
			body = why(err),
			tone = "danger",
		}
	end)
end

-- The same string as QR modules: the host builds them from the engine's own
-- answer (`settings.direct_sync_qr`), never from the string this page holds,
-- and only when it is asked for.
local function load_qr()
	if direct_qr_busy:peek() or direct_qr:peek() ~= nil then
		return
	end
	direct_qr_busy:set(true)
	direct_qr_error:set(nil)
	host.call("settings.direct_sync_qr"):after(function(v: any)
		ui.batch(function()
			direct_qr_busy:set(false)
			direct_qr:set(v)
		end)
	end, function(err: any)
		local word = if type(err) == "table" or type(err) == "userdata" then err.message else tostring(err)
		ui.batch(function()
			direct_qr_busy:set(false)
			direct_qr_error:set(word)
		end)
	end)
end

-- The string as the row shows it: masked, the address kept so it still reads
-- as what it is. Copy always takes the real one; nothing here is pasted.
local function masked(pairing: string): string
	local at = string.find(pairing, "token=", 1, true)
	if not at then
		return "••••••••"
	end
	local pin_at = string.find(pairing, "&pin=", at, true)
	local before = string.sub(pairing, 1, at + 5)
	local after = if pin_at then string.sub(pairing, pin_at) else ""
	return before .. "••••••••" .. after
end

-- Where it listens, or that it's off.
local function direct_line(d: DirectSync): string
	if not d.enabled then
		return ui.t("settings.devices.direct_sync.off"):get()
	end
	return ui.t("settings.devices.direct_sync.on", { host = d.host or "", port = d.port or 0 }):get()
end

local function small_text(text: Message | string): Node
	return ui.text {
		text,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		color = "$text.tertiary",
		wrap = true,
	}
end

-- The pairing string as a QR code (issue #531): the modules the host built,
-- merged into runs a row at a time so a 33- or 45-module code is a few
-- hundred rectangles, not thousands. Always black on white: a code drawn in
-- the theme's own ink would be inverted on a dark surface and not scan.
local QR_SIDE = 220
local QR_QUIET = 4

local function pairing_qr(rows_of: () -> { string }): Node
	return ui.canvas {
		id = "settings-direct-sync-qr",
		w = QR_SIDE,
		h = QR_SIDE,
		label = locale.s("settings.devices.direct_sync.qr_label"),
		draw = function(c: any, w: number, h: number)
			local rows = rows_of()
			local n = #rows
			if n == 0 then
				return
			end
			local side = math.min(w, h)
			local cell = side / (n + QR_QUIET * 2)
			local left = (w - side) / 2
			local top = (h - side) / 2
			-- (The quiet zone belongs to the code: the white card is it.)
			c:rect(left, top, side, side, "#ffffff", 8)
			for y = 1, n do
				local row = rows[y]
				local x = 1
				while x <= n do
					if string.sub(row, x, x) == "1" then
						local from = x
						repeat
							x = x + 1
						until x > n or string.sub(row, x, x) == "0"
						c:rect(
							left + (QR_QUIET + from - 1) * cell,
							top + (QR_QUIET + y - 1) * cell,
							(x - from) * cell,
							cell,
							"#000000"
						)
					else
						x = x + 1
					end
				end
			end
		end,
	}
end

-- Off: why when there is a reason (port in use, viewer, a failed listener),
-- the environment's override when it decides, or what to set otherwise —
-- rather than an empty row or a string that would not work.
local function direct_off(d: DirectSync): Node
	local lines: { Node } = {}
	if d.reason == "port_in_use" then
		table.insert(lines, small_text(ui.t("settings.devices.direct_sync.reason_port_in_use", { port = d.port or 0 })))
	elseif d.reason == "viewer" then
		table.insert(lines, small_text(ui.t("settings.devices.direct_sync.reason_viewer")))
	elseif d.reason == "edge" then
		table.insert(lines, small_text(ui.t("settings.devices.direct_sync.reason_edge")))
	elseif d.reason == "listener_failed" then
		table.insert(lines, small_text(ui.t("settings.devices.direct_sync.reason_listener_failed")))
	end
	local out: { any } = { w_full = true, gap = "$space.2" }
	for _, line in lines do
		table.insert(out, line)
	end
	return ui.column(out)
end

-- On: the string (masked until Revealed), Reveal, Copy, and the loopback
-- warning when the address a phone cannot reach is the one advertised. The
-- string is also shown as a QR code, and only when asked for: it is the same
-- bearer secret, so it is never on screen unasked and is dropped when the
-- visit ends.
local function direct_on(d: DirectSync, pairing: string): Node
	return ui.column {
		w_full = true,
		gap = "$space.2",
		-- (A loopback address is the one thing to fix before pairing: a phone
		-- cannot reach this machine by it.)
		if d.loopback then
			ds.Callout { tone = "warning", body = ui.t("settings.devices.direct_sync.loopback") }
			else nil,
		ui.row {
			w_full = true,
			gap = "$space.2",
			items = "center",
			pl = "$space.3",
			pr = "$space.1",
			py = "$space.1",
			rounded = "$radius.lg",
			bg = "$zeron.secondary.bg",
			ui.text {
				function(): string
					return if direct_revealed:get() then pairing else masked(pairing)
				end,
				id = "settings-direct-sync-string",
				grow = 1,
				min_w = 0,
				font = "$font.mono",
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.primary",
				wrap = true,
				selectable = function(): boolean
					return direct_revealed:get()
				end,
			},
			ds.IconButton {
				icon = function()
					return if direct_revealed:get() then "eye-closed" else "eye"
				end,
				-- (A function label is read as a plain name: the words now, as
				-- strings, in the locale shown.)
				label = function(): string
					return if direct_revealed:get()
						then locale.s("settings.devices.direct_sync.hide")
						else locale.s("settings.devices.direct_sync.reveal")
				end,
				size = "sm",
				tone = "quiet",
				on_click = function()
					direct_revealed:toggle()
				end,
			},
			ds.IconButton {
				icon = function()
					return if direct_copied:get() then "check" else "copy"
				end,
				label = ui.t("settings.devices.direct_sync.copy"),
				size = "sm",
				tone = "quiet",
				on_click = function()
					-- (The real string, never the masked one, and never a toast
					-- that repeats it.)
					ui.clipboard.write(pairing)
					direct_copied:set(true)
					ui.after(1400, function()
						direct_copied:set(false)
					end)
				end,
			},
		},
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ds.Button {
				function(): string
					return if direct_qr_open:get()
						then locale.s("settings.devices.direct_sync.qr_hide")
						else locale.s("settings.devices.direct_sync.qr_show")
				end,
				tone = "secondary",
				size = "sm",
				busy = direct_qr_busy,
				on_click = function()
					local open = not direct_qr_open:peek()
					direct_qr_open:set(open)
					if open then
						load_qr()
					else
						-- (Hidden is dropped, not just covered: the code is the
						-- same bearer secret as the string.)
						direct_qr:set(nil)
						direct_qr_error:set(nil)
					end
				end,
			},
		},
		ui.show(function(): boolean
			return direct_qr_open:get()
		end, ui.column {
			w_full = true,
			items = "center",
			gap = "$space.2",
			py = "$space.2",
			ui.show(function(): boolean
				return direct_qr:get() ~= nil
			end, ui.column {
				items = "center",
				gap = "$space.2",
				pairing_qr(function(): { string }
					local qr = direct_qr:get()
					return if qr then qr.rows else {}
				end),
				small_text(ui.t("settings.devices.direct_sync.qr_how")),
			}),
			ui.show(function(): boolean
				return direct_qr:get() == nil and direct_qr_error:get() ~= nil
			end, small_text(ui.t("settings.devices.direct_sync.qr_failed"))),
		}),
		small_text(ui.t("settings.devices.direct_sync.how")),
	}
end

local function direct_body(d: DirectSync): Node
	local pairing = d.pairing
	if not d.enabled or pairing == nil then
		return direct_off(d)
	end
	return direct_on(d, pairing)
end

-- What the body shows, as a key: a status change (on/off, reason, host or
-- string) rebuilds the body through `ui.presence` below, because the
-- interface is otherwise built once and only its bindings update.
local function direct_body_key(d: DirectSync?): string
	if d == nil then
		return "none"
	end
	if not d.enabled or d.pairing == nil then
		return table.concat({
			"off",
			tostring(d.reason),
			tostring(d.envOverride),
			tostring(d.port),
			tostring(d.preference),
			tostring(d.kind),
			tostring(d.preferenceKind),
			tostring(d.envKindOverride),
		}, "|")
	end
	return table.concat({
		"on",
		tostring(d.host),
		tostring(d.port),
		tostring(d.fingerprint),
		tostring(d.pairing),
		tostring(d.loopback),
		tostring(d.envOverride),
		tostring(d.preference),
		tostring(d.kind),
		tostring(d.preferenceKind),
		tostring(d.envKindOverride),
	}, "|")
end

-- The connection-kind picker (issue #650): local (no Tailscale) or Tailscale
-- (MagicDNS). Its state follows the engine's status, and a choice saves then
-- asks for the restart that applies it.
local DirectKindPicker = ui.component(function(_: {}): Node
	local first = direct_sync:peek()
	local chosen = ui.use_state(if first then direct_kind(first) else "local")
	ui.effect(function()
		local cur = direct_sync:get()
		if cur and not direct_toggling:get() then
			local want = direct_kind(cur)
			if chosen:peek() ~= want then
				chosen:set(want)
			end
		end
	end)
	local function locked(): boolean
		local cur = direct_sync:get()
		return cur == nil or direct_kind_disabled(cur)
	end
	return ui.column {
		w_full = true,
		gap = "$space.1",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ui.text {
				ui.t("settings.devices.direct_sync.kind_label"),
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
				grow = 1,
			},
			ui.show(function(): boolean
				local cur = direct_sync:get()
				return cur ~= nil and cur.envKindOverride ~= nil
			end, ds.Badge {
				ui.t("settings.devices.direct_sync.env_badge"),
				tone = "neutral",
				size = "sm",
				mono = true,
				class = "direct-sync-env-badge",
			}),
			ui.div {
				id = "settings-direct-sync-kind",
				w = 220,
				ds.Select {
					value = chosen,
					name = ui.t("settings.devices.direct_sync.kind_label"),
					size = "sm",
					disabled = locked,
					options = {
						{
							value = "local",
							label = ui.t("settings.devices.direct_sync.kind_local"),
							description = ui.t("settings.devices.direct_sync.kind_local_description"),
						},
						{
							value = "tailscale",
							label = ui.t("settings.devices.direct_sync.kind_tailscale"),
							description = ui.t("settings.devices.direct_sync.kind_tailscale_description"),
						},
					},
					on_change = function(v: string)
						if locked() then
							local cur = direct_sync:peek()
							chosen:set(if cur then direct_kind(cur) else "local")
							return
						end
						chosen:set(v)
						set_direct_kind(v)
					end,
				},
			},
		},
	}
end)

-- The ON/OFF switch: its `on` state follows the engine's status through an
-- effect, and a click saves the choice then asks for the restart.
local DirectToggle = ui.component(function(_: {}): Node
	local first = direct_sync:peek()
	local on = ui.use_state(if first then direct_switch_on(first) else false)
	ui.effect(function()
		local cur = direct_sync:get()
		if cur and not direct_toggling:get() then
			local want = direct_switch_on(cur)
			if on:peek() ~= want then
				on:set(want)
			end
		end
	end)
	local function disabled(): boolean
		local cur = direct_sync:get()
		return cur == nil or direct_switch_disabled(cur)
	end
	return ui.row {
		gap = "$space.2",
		items = "center",
		ui.show(function(): boolean
			local cur = direct_sync:get()
			return cur ~= nil and cur.envOverride ~= nil
		end, ds.Badge {
			ui.t("settings.devices.direct_sync.env_badge"),
			tone = "neutral",
			size = "sm",
			mono = true,
			class = "direct-sync-env-badge",
		}),
		ui.div {
			opacity = function(): any
				return if disabled() then "$zeron.disabled" else 1
			end,
			disabled = disabled,
			ds.Switch {
				value = on,
				label = ui.t("settings.devices.direct_sync.toggle"),
				on_change = function(v: boolean)
					if disabled() then
						on:set(not v)
						return
					end
					set_direct_enabled(v)
				end,
			},
		},
	}
end)

-- User ID and device linking (Shared Bot v2 PR 1). This is the local
-- identity itself, distinct from direct-sync pairing and from Shared Bot
-- per-device revocation. Low-text: User ID creation/copy, three compact
-- link steps (new offer → holding-device approve → answer), and grants.
local identity_view = ui.state("settings_identity_view", { loading = true } :: any)
local identity_grants = ui.state("settings_identity_grants", {} :: { any })
local identity_busy = ui.state("settings_identity_busy", false)
local identity_error = ui.state("settings_identity_error", nil :: string?)
local identity_offer = ui.state("settings_identity_offer", nil :: any)
local identity_offer_text = ui.state("settings_identity_offer_text", "")
local identity_answer_text = ui.state("settings_identity_answer_text", "")
local link_offer_input = ui.state("settings_identity_offer_input", "")
local link_answer_input = ui.state("settings_identity_answer_input", "")
local identity_copied = ui.state("settings_identity_copied", "")

local function identity_word(err: any): string
	if type(err) == "table" and err.message ~= nil then
		return err.message
	end
	return tostring(err)
end

local function identity_short(value: string?): string
	if value == nil or value == "" then
		return ""
	end
	if string.sub(value, 1, 4) == "uid:" then
		local hex = string.sub(value, 5)
		if #hex > 8 then
			return "uid:" .. string.sub(hex, 1, 8) .. "\u{2026}"
		end
	end
	return value
end

local function identity_call(method: string, params: any?, ok: (any) -> (), bad: (any) -> ())
	local p = params or {}
	host.call("settings.engine", { method = method, params = p }):after(ok, bad)
end

local function load_identity()
	identity_call("GetUserId", {}, function(v: any)
		local view = if type(v) == "table" then v else {}
		view.loading = false
		ui.batch(function()
			identity_view:set(view)
			identity_error:set(nil)
		end)
		identity_call("ListDeviceGrants", {}, function(g: any)
			local grants = if type(g) == "table" and type(g.grants) == "table" then g.grants
				elseif type(g) == "table" and #g > 0 then g
				else {}
			identity_grants:set(grants)
		end, function()
			identity_grants:set({})
		end)
	end, function(err: any)
		ui.batch(function()
			identity_view:set({ loading = false })
			identity_error:set(identity_word(err))
		end)
	end)
end

local function identity_copy(what: string, text: string)
	if text == "" then
		return
	end
	ui.clipboard.write(text)
	identity_copied:set(what)
	ui.after(1400, function()
		if identity_copied:peek() == what then
			identity_copied:set("")
		end
	end)
end

local function create_user_id()
	if identity_busy:peek() then
		return
	end
	identity_busy:set(true)
	identity_error:set(nil)
	identity_call("CreateUserId", {}, function(v: any)
		local view = if type(v) == "table" then v else {}
		view.loading = false
		ui.batch(function()
			identity_busy:set(false)
			identity_view:set(view)
			identity_error:set(nil)
		end)
		load_identity()
	end, function(err: any)
		ui.batch(function()
			identity_busy:set(false)
			identity_error:set(identity_word(err))
		end)
	end)
end

local function create_link_offer()
	if identity_busy:peek() then
		return
	end
	local here: sessions.Device? = nil
	for _, d in sessions.devices:get() or {} do
		if d.here then
			here = d
		end
	end
	identity_busy:set(true)
	identity_error:set(nil)
	identity_call("CreateDeviceLinkOffer", {
		deviceName = if here then here.name else "Crosspond",
		platform = if here then here.platform else "",
	}, function(v: any)
		ui.batch(function()
			identity_busy:set(false)
			identity_offer:set(v)
			identity_offer_text:set(if type(v) == "string" then v else ui.json.encode(v))
			identity_answer_text:set("")
		end)
	end, function(err: any)
		ui.batch(function()
			identity_busy:set(false)
			identity_error:set(identity_word(err))
		end)
	end)
end

local function approve_link_offer()
	if identity_busy:peek() then
		return
	end
	local offer = string.match(link_offer_input:peek(), "^%s*(.-)%s*$") or ""
	if offer == "" then
		return
	end
	identity_busy:set(true)
	identity_error:set(nil)
	identity_call("ApproveDeviceLinkOffer", { offer = offer }, function(v: any)
		ui.batch(function()
			identity_busy:set(false)
			identity_answer_text:set(if type(v) == "string" then v else ui.json.encode(v))
		end)
		load_identity()
	end, function(err: any)
		ui.batch(function()
			identity_busy:set(false)
			identity_error:set(identity_word(err))
		end)
	end)
end

local function accept_link_answer()
	if identity_busy:peek() then
		return
	end
	local answer = string.match(link_answer_input:peek(), "^%s*(.-)%s*$") or ""
	if answer == "" then
		return
	end
	identity_busy:set(true)
	identity_error:set(nil)
	identity_call("AcceptDeviceLinkAnswer", { answer = answer }, function()
		ui.batch(function()
			identity_busy:set(false)
			identity_error:set(nil)
		end)
		load_identity()
	end, function(err: any)
		ui.batch(function()
			identity_busy:set(false)
			identity_error:set(identity_word(err))
		end)
	end)
end

local function identity_section(): Node
	local function view(): any
		return identity_view:get()
	end
	local function copied(what: string): boolean
		return identity_copied:get() == what
	end
	local function copy_button(id: string, what: string, text: () -> string, label: string): Node
		return ds.IconButton {
			id = id,
			icon = function()
				return if copied(what) then "check" else "copy"
			end,
			label = function(): string
				return if copied(what) then locale.s("settings.devices.identity.copied") else label
			end,
			size = "sm",
			tone = "quiet",
			on_click = function()
				identity_copy(what, text())
			end,
		}
	end
	local function mono_text(id: string, text: () -> string): Node
		return ui.text {
			text,
			id = id,
			grow = 1,
			min_w = 0,
			w_full = true,
			font = "$font.mono",
			text_size = "$font.size.xs",
			line_height = "$font.line.sm",
			color = "$text.secondary",
			wrap = true,
			selectable = true,
		}
	end
	return ds.Settings.Section {
		title = ui.t("settings.devices.identity.title"),
		ui.show(function(): boolean
			return identity_error:get() ~= nil
		end, ds.Callout {
			tone = "danger",
			title = function(): string
				return identity_error:get() or ""
			end,
		}),
		ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.identity.user_id"),
				icon = "user-rounded",
				description = function(): string
					local v = view()
					if v.userId == nil then
						return locale.s("settings.devices.identity.not_created")
					end
					return identity_short(v.userId)
				end,
				control = ui.row {
					gap = "$space.1",
					items = "center",
					ui.show(function(): boolean
						return view().userId ~= nil
					end, copy_button(
						"settings-identity-copy-user",
						"user",
						function(): string
							return view().userId or ""
						end,
						locale.s("settings.devices.identity.copy")
					)),
					ui.show(function(): boolean
						return view().userId == nil
					end, ds.Button {
						ui.t("settings.devices.identity.create"),
						id = "settings-identity-create",
						tone = "secondary",
						size = "sm",
						busy = identity_busy,
						on_click = create_user_id,
					}),
				},
			},
		},
		ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.identity.link_device"),
				icon = "plug-circle",
				stacked = true,
				control = ui.column {
					w_full = true,
					gap = "$space.2",
					-- Step 1: the new device makes an offer.
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						ui.text {
							ui.t("settings.devices.identity.new_offer"),
							grow = 1,
							text_size = "$font.size.sm",
							color = "$text.primary",
						},
						ds.Button {
							ui.t("settings.devices.identity.new_offer"),
							id = "settings-identity-offer-new",
							tone = "secondary",
							size = "sm",
							busy = identity_busy,
							on_click = create_link_offer,
						},
					},
					ui.show(function(): boolean
						return identity_offer_text:get() ~= ""
					end, ui.row {
						id = "settings-identity-offer-row",
						w_full = true,
						items = "center",
						gap = "$space.1",
						pl = "$space.2",
						pr = "$space.1",
						py = "$space.1",
						rounded = "$radius.lg",
						bg = "$zeron.secondary.bg",
						mono_text("settings-identity-offer-text", function(): string
							return identity_offer_text:get()
						end),
						copy_button("settings-identity-copy-offer", "offer", function(): string
							return identity_offer_text:get()
						end, locale.s("settings.devices.identity.copy")),
					}),
					-- Step 2: the holding device approves a pasted offer.
					ui.row {
						w_full = true,
						items = "end",
						gap = "$space.2",
						ds.TextField {
							id = "settings-identity-offer-input",
							value = link_offer_input,
							name = ui.t("settings.devices.identity.offer_input"),
							placeholder = ui.t("settings.devices.identity.offer_input"),
							mono = true,
							size = "sm",
							grow = 1,
						},
						ds.Button {
							ui.t("settings.devices.identity.approve"),
							id = "settings-identity-approve",
							tone = "secondary",
							size = "sm",
							disabled = function(): boolean
								return link_offer_input:get() == "" or identity_busy:get()
							end,
							on_click = approve_link_offer,
						},
					},
					ui.show(function(): boolean
						return identity_answer_text:get() ~= ""
					end, ui.row {
						id = "settings-identity-answer-row",
						w_full = true,
						items = "center",
						gap = "$space.1",
						pl = "$space.2",
						pr = "$space.1",
						py = "$space.1",
						rounded = "$radius.lg",
						bg = "$zeron.secondary.bg",
						mono_text("settings-identity-answer-text", function(): string
							return identity_answer_text:get()
						end),
						copy_button("settings-identity-copy-answer", "answer", function(): string
							return identity_answer_text:get()
						end, locale.s("settings.devices.identity.copy")),
					}),
					-- Step 3: the new device accepts the holding device's answer.
					ui.row {
						w_full = true,
						items = "end",
						gap = "$space.2",
						ds.TextField {
							id = "settings-identity-answer-input",
							value = link_answer_input,
							name = ui.t("settings.devices.identity.answer_input"),
							placeholder = ui.t("settings.devices.identity.answer_input"),
							mono = true,
							size = "sm",
							grow = 1,
						},
						ds.Button {
							ui.t("settings.devices.identity.link"),
							id = "settings-identity-link",
							tone = "secondary",
							size = "sm",
							disabled = function(): boolean
								return link_answer_input:get() == "" or identity_busy:get()
							end,
							on_click = accept_link_answer,
						},
					},
				},
			},
		},
		ds.Settings.Group {
			ui.show(function(): boolean
				return #identity_grants:get() == 0
			end, ds.Settings.Row {
				label = ui.t("settings.devices.identity.linked_devices"),
				description = ui.t("settings.devices.identity.no_grants"),
				icon = "smartphone",
			}),
			ds.Settings.Each(identity_grants, function(_g: any, _i: number, g: State<any>): Node
							return ds.Settings.Row {
					label = function(): string
						local r = g:get()
						return r.deviceName or r.deviceId or ""
					end,
					description = function(): string
						local r = g:get()
						return identity_short(r.userId)
					end,
					icon = "smartphone",
					control = ds.Badge {
						ui.t("settings.devices.identity.linked"),
						size = "sm",
						tone = "success",
					},
				}
			end, {
				key = function(g: any): string
					return tostring(g.grantId or g.deviceId)
				end,
			}),
		},
		ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.identity.shared_bot_note"),
				icon = "info-circle",
			},
		},
	}
end

-- The section, with a skeleton while the engine hasn't answered and the
-- reason when it can't answer at all.
local function direct_section(): Node
	local function why(): string
		local word = direct_error:get()
		if word == "outdated" then
			return locale.s("settings.devices.direct_sync.unavailable")
		elseif word == "offline" then
			return locale.s("settings.engine.offline")
		end
		return locale.s("settings.devices.direct_sync.failed")
	end
	return ds.Settings.Section {
		title = ui.t("settings.devices.direct_sync.title"),
		ui.show(function(): boolean
			return direct_error:get() ~= nil
		end, ds.Callout {
			tone = "danger",
			title = why,
		}),
		ui.show(function(): boolean
			return direct_sync:get() == nil and direct_error:get() == nil
		end, ds.Settings.Group {
			ds.SkeletonRow { title = 100, line = 180 },
		}),
		ui.show(function(): boolean
			return direct_sync:get() ~= nil
		end, ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.direct_sync.title"),
				icon = "remote-server",
				description = function(): string
					local d = direct_sync:get()
					return if d then direct_line(d) else ""
				end,
				stacked = true,
				control = ui.column {
					w_full = true,
					gap = "$space.3",
					ui.row {
						w_full = true,
						items = "center",
						justify = "end",
						DirectToggle({}),
					},
					DirectKindPicker({}),
					ui.presence(function(): string
						return direct_body_key(direct_sync:get())
					end, function(_key: string): Node
						local d = direct_sync:get()
						if d == nil then
							return ui.div {}
						end
						return direct_body(d)
					end, { w_full = true }),
				},
			},
		}),
	}
end

-- What this host lets in ──────────────────────────────────────────────────
--
-- The asks waiting for a person, then the devices already paired. An ask is
-- approvable while the device is still polling (`live`); one that gave up is
-- listed (a person can see who asked) but its Approve says why it can't. A
-- revoke is one device, behind a confirm, and its live sockets go with it.
local function platform_name(platform: string?): string
	return PLATFORMS[platform or ""] or platform or ""
end

local function ask_row(_a: DirectAsk, _i: number, a: State<DirectAsk>): Node
	local id = a:peek().id
	return ds.Settings.Row {
		label = function(): string
			return a:get().name
		end,
		description = function(): string
			local parts = { ui.t("settings.devices.pairing.wants_to_pair"):get() }
			local platform = platform_name(a:get().platform)
			if platform ~= "" then
				table.insert(parts, platform)
			end
			if a:get().live == false then
				table.insert(parts, ui.t("settings.devices.pairing.stopped_waiting"):get())
			end
			return table.concat(parts, " · ")
		end,
		lead = ds.Icon { name = if a:peek().platform == "ios" or a:peek().platform == "android" then "smartphone" else "laptop", size = 18 },
		control = ui.row {
			gap = "$space.2",
			items = "center",
			ds.Button {
				ui.t("settings.devices.pairing.refuse"),
				tone = "ghost",
				size = "sm",
				disabled = function(): boolean
					return deciding:get() ~= ""
				end,
				on_click = function()
					decide(id, "refuse")
				end,
			},
			ds.Button {
				ui.t("settings.devices.pairing.approve"),
				tone = "primary",
				size = "sm",
				disabled = function(): boolean
					return a:get().live == false or deciding:get() ~= ""
				end,
				on_click = function()
					decide(id, "approve")
				end,
			},
		},
	}
end

local function paired_row(_d: DirectDevice, _i: number, d: State<DirectDevice>): Node
	local id = d:peek().id
	local host_row = d:peek().isHost == true
	return ds.Settings.Row {
		label = function(): string
			return d:get().name
		end,
		description = function(): string
			local parts = {}
			local platform = platform_name(d:get().platform)
			if platform ~= "" then
				table.insert(parts, platform)
			end
			if d:get().legacy then
				table.insert(parts, ui.t("settings.devices.pairing.legacy"):get())
			elseif d:get().pairedAt then
				table.insert(parts, ui.t("settings.devices.pairing.paired_at", {
					ago = status.ago(math.max(0, os.time() - (d:get().pairedAt or 0))),
				}):get())
			end
			return table.concat(parts, " · ")
		end,
		lead = ds.Icon { name = if d:peek().isHost then "remote-server" else (if d:peek().platform == "ios" or d:peek().platform == "android" then "smartphone" else "laptop"), size = 18 },
		badge = if host_row then ds.Badge { ui.t("settings.devices.this_device"), size = "sm" } else nil,
		control = if host_row
			then ds.Badge { ui.t("settings.devices.pairing.host"), size = "sm" }
			else ds.Button {
				ui.t("settings.devices.pairing.revoke"),
				tone = "ghost",
				size = "sm",
				disabled = function(): boolean
					return deciding:get() ~= ""
				end,
				on_click = function()
					revoking:set(id)
					revoke_name:set(d:peek().name)
					revoke_open:set(true)
				end,
			},
	}
end

-- The host's section: the asks waiting for a decision, and the devices it
-- already lets in. A host whose listener is off has neither, and the Direct
-- sync section below says how to turn one on.
local function host_section(): Node
	local function asks(): { DirectAsk }
		return (direct_devices:get() or {}).requests or {}
	end
	local function paired(): { DirectDevice }
		return (direct_devices:get() or {}).devices or {}
	end
	local function says_off(): boolean
		local d = direct_devices:get()
		return d ~= nil and d.listening ~= true
	end
	return ds.Settings.Section {
		title = ui.t("settings.devices.pairing.title"),
		ui.show(function(): boolean
			return direct_devices_error:get() ~= nil
		end, ds.Callout {
			tone = "danger",
			title = function(): string
				local word = direct_devices_error:get()
				if word == "outdated" then
					return locale.s("settings.devices.direct_sync.unavailable")
				end
				return locale.s("settings.devices.direct_sync.failed")
			end,
		}),
		-- (A host whose listener is off has nothing to approve: the string
		-- section below says how to turn one on.)
		ui.show(function(): boolean
			return direct_devices:get() == nil and direct_devices_error:get() == nil
		end, ds.Settings.Group {
			ds.SkeletonRow { title = 120, line = 190 },
			ds.SkeletonRow { title = 90, line = 160, trail = 60 },
		}),
		ui.show(function(): boolean
			return #asks() > 0
		end, ds.Settings.Group {
			ds.Settings.Each(ui.computed(asks), ask_row, {
				key = function(a: DirectAsk): string
					return a.id
				end,
			}),
		}),
		ui.show(function(): boolean
			return direct_devices:get() ~= nil and not says_off() and #paired() > 0
		end, ds.Settings.Group {
			ds.Settings.Each(ui.computed(paired), paired_row, {
				key = function(d: DirectDevice): string
					return d.id
				end,
			}),
		}),
		ui.show(function(): boolean
			return direct_devices:get() ~= nil and not says_off() and #paired() == 0
		end, ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.pairing.none"),
				description = ui.t("settings.devices.pairing.none_description"),
				icon = "users-group-rounded",
			},
		}),
		ui.show(function(): boolean
			return direct_devices:get() ~= nil and not says_off() and #asks() == 0
		end, ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.pairing.no_asks"),
				description = ui.t("settings.devices.pairing.no_asks_description"),
				icon = "lock-keyhole-unlocked",
			},
		}),
	}
end

-- The hosts this device works with ────────────────────────────────────────
--
-- Direct sync's other half (issue #436 §2, §3): the machines this device has
-- paired with (one is in use now), the ones on the tailnet that answered as
-- Crosspond hosts and are not paired yet, and a pasted
-- `crosspond-sync://host:port?token=…&pin=…` string. A host's row is its
-- machine name and the address it dials; switching is one click and starts
-- this engine again on the other host (`ActivateDirectHost`). A pairing
-- string is a credential: the field takes it, the engine probes its pin and
-- keeps it, and nothing here reads one back.

local direct = require("@account/direct_hosts")

local paste = ui.state("settings_direct_paste", "")
local paste_open = ui.state("settings_direct_paste_open", false)
local paste_busy = ui.state("settings_direct_paste_busy", false)
local paste_error = ui.state("settings_direct_paste_error", nil :: string?)
-- What the string names, once the engine has been asked: shown before it is
-- kept, so a mistyped address or a host that is away is said here.
local checked = ui.state("settings_direct_checked", nil :: any)
local checking = ui.state("settings_direct_checking", false)
-- The host a removal is being confirmed for.
local forgetting = ui.state("settings_direct_forgetting", "")
local forget_open = ui.state("settings_direct_forget_open", false)
local forgetting_name = ui.state("settings_direct_forgetting_name", "")

local function checked_name(): string
	local c = checked:get()
	if not c then
		return ""
	end
	return (c.name or c.host or "") .. ":" .. tostring(c.port or "")
end

-- `parsed`: the answer `ValidateDirectPairing` gives, or a word for why not.
local function validate(text: string)
	local trimmed = string.match(text, "^%s*(.-)%s*$") or ""
	if trimmed == "" then
		checked:set(nil)
		paste_error:set(nil)
		return
	end
	checking:set(true)
	paste_error:set(nil)
	direct.validate(trimmed):after(function(answer: any)
		ui.batch(function()
			checking:set(false)
			checked:set(answer)
			if answer.reachable == false then
				paste_error:set(locale.s("settings.devices.connect.unreachable"))
			else
				paste_error:set(nil)
			end
		end)
	end, function(err: any)
		ui.batch(function()
			checking:set(false)
			checked:set(nil)
			paste_error:set(locale.s("settings.devices.connect.invalid"))
		end)
	end)
end

local function connect()
	local text = paste:peek()
	if paste_busy:peek() or text == "" then
		return
	end
	local c = checked:peek()
	if c == nil or c.reachable == false then
		validate(text)
		return
	end
	paste_busy:set(true)
	paste_error:set(nil)
	direct.add(text, c.name, c.platform):after(function()
		ui.batch(function()
			paste_busy:set(false)
			paste:set("")
			checked:set(nil)
			paste_open:set(false)
		end)
		toast.show { title = ui.t("settings.devices.connect.added"):get(), body = checked_name(), tone = "success" }
	end, function(err: any)
		ui.batch(function()
			paste_busy:set(false)
			paste_error:set(why(err))
		end)
	end)
end

local function forget()
	local id = forgetting:peek()
	if id == "" then
		return
	end
	direct.remove(id):after(function()
		ui.batch(function()
			forgetting:set("")
			forget_open:set(false)
		end)
	end, function(err: any)
		ui.batch(function()
			forget_open:set(false)
		end)
		toast.show { title = ui.t("settings.devices.connect.couldnt_forget"):get(), body = why(err), tone = "danger" }
	end)
end

-- This machine itself, above the paired hosts: in use when local mode is
-- active (no remote host dialed), and the way back from a paired host without
-- forgetting any of them (issue #826).
local function local_row(): Node
	return ds.Settings.Row {
		label = ui.t("settings.devices.connect.local"),
		description = function(): string
			local parts = { ui.t("settings.devices.connect.local_description"):get() }
			if direct.local_mode:get() then
				table.insert(parts, ui.t("settings.devices.connect.in_use"):get())
			end
			return table.concat(parts, " · ")
		end,
		lead = ds.Icon { name = "laptop", size = 18 },
		badge = ui.show(function(): boolean
			return direct.local_mode:get()
		end, ds.Badge { ui.t("settings.devices.connect.current"), size = "sm" }),
		control = ui.show(function(): boolean
			return not direct.local_mode:get()
		end, ds.Button {
			ui.t("settings.devices.connect.local_switch"),
			tone = "secondary",
			size = "sm",
			on_click = function()
				direct.use_local()
			end,
		}),
	}
end

local function host_row(_h: direct.PairedHost, _i: number, h: State<direct.PairedHost>): Node
	local id = h:peek().id
	local enrolling = ui.use_state(false)
	return ds.Settings.Row {
		label = function(): string
			return h:get().name
		end,
		description = function(): string
			local parts = { h:get().address }
			local platform = PLATFORMS[h:get().platform or ""]
			if platform then
				table.insert(parts, platform)
			end
			-- What the link is (S7): a machine that runs an engine, and whether
			-- it can read this one back. A one-way link is a supported
			-- configuration, not a broken one — a spawn needs A → B only.
			if h:get().runsEngine then
				table.insert(parts, ui.t("settings.devices.connect.runs_engine"):get())
				-- (An old engine, or one asked without its listener, says nothing
				-- about the arrow back rather than guessing it is missing.)
				if h:get().pairedBack ~= nil then
					table.insert(parts, if h:get().pairedBack
						then ui.t("settings.devices.connect.both_ways"):get()
						else ui.t("settings.devices.connect.one_way"):get())
				end
			elseif h:get().hostDeviceId ~= nil then
				table.insert(parts, ui.t("settings.devices.connect.peer_needed"):get())
			end
			if h:get().active then
				table.insert(parts, ui.t("settings.devices.connect.in_use"):get())
			elseif h:get().seenAt then
				table.insert(parts, ui.t("settings.devices.connect.last_reached", {
					ago = status.ago(math.max(0, os.time() - (h:get().seenAt or 0))),
				}):get())
			end
			return table.concat(parts, " · ")
		end,
		lead = ds.Icon { name = if h:peek().platform == "linux" then "remote-server" else "laptop", size = 18 },
		badge = ui.show(function(): boolean
			return h:get().active == true
		end, ds.Badge { ui.t("settings.devices.connect.current"), size = "sm" }),
		control = ui.row {
			gap = "$space.2",
			items = "center",
			-- (The host in use has no switch: it is the one already worked
			-- through. Reactive, so switching to this machine or another host
			-- updates every row in place.)
			-- (A viewer-only row needs a peer pairing before a thread can run
			-- there: this asks the host's person to approve one — issue #1200.)
			ui.show(function(): boolean
				return h:get().runsEngine ~= true and h:get().hostDeviceId ~= nil
			end, ds.Button {
				ui.t("settings.devices.connect.enroll_peer"),
				tone = "secondary",
				size = "sm",
				busy = enrolling,
				on_click = function()
					if enrolling:peek() then
						return
					end
					enrolling:set(true)
					direct.enroll_peer(id):after(function()
						enrolling:set(false)
					end, function()
						enrolling:set(false)
					end)
				end,
			}),
			ui.show(function(): boolean
				return h:get().active ~= true
			end, ds.Button {
				ui.t("settings.devices.connect.switch"),
				tone = "secondary",
				size = "sm",
				on_click = function()
					direct.activate(id)
				end,
			}),
			ds.IconButton {
				icon = "trash-bin-minimalistic",
				label = ui.t("settings.devices.connect.forget_one", { name = h:peek().name }),
				size = "sm",
				tone = "quiet",
				on_click = function()
					forgetting:set(id)
					forgetting_name:set(h:peek().name)
					forget_open:set(true)
				end,
			},
		},
	}
end

local function found_row(_d: direct.Discovered, _i: number, d: State<direct.Discovered>): Node
	local host = d:peek()
	local busy = ui.use_state(false)
	return ds.Settings.Row {
		label = function(): string
			return d:get().name
		end,
		description = function(): string
			local parts = { `{d:get().host}:{d:get().port}` }
			local platform = PLATFORMS[d:get().platform or ""]
			if platform then
				table.insert(parts, platform)
			end
			table.insert(parts, ui.t("settings.devices.connect.not_paired"):get())
			return table.concat(parts, " · ")
		end,
		lead = ds.Icon { name = if d:peek().platform == "linux" then "remote-server" else "laptop", size = 18 },
		control = ds.Button {
			ui.t("settings.devices.connect.pair"),
			tone = "secondary",
			size = "sm",
			busy = busy,
			on_click = function()
				if busy:peek() then
					return
				end
				busy:set(true)
				-- (Discovery proves the address, not the bearer: pairing is
				-- still one pasted string, which this asks for.)
				ui.batch(function()
					paste:set("")
					checked:set(nil)
					paste_open:set(true)
					paste_error:set(ui.t("settings.devices.connect.paste_to_pair", { name = host.name }):get())
				end)
				busy:set(false)
			end,
		},
	}
end

-- The paste sheet: the string, what it names once asked, and Connect.
local function paste_form(): Node
	return ui.column {
		w_full = true,
		gap = "$space.2",
		ds.TextField {
			value = paste,
			name = ui.t("settings.devices.connect.paste"),
			placeholder = "crosspond-sync://…",
			mono = true,
			w_full = true,
			id = "settings-direct-paste",
			on_change = function(text: string)
				paste:set(text)
				checked:set(nil)
				paste_error:set(nil)
			end,
		},
		ui.show(function(): boolean
			return paste_error:get() ~= nil
		end, small_text(function(): string
			return paste_error:get() or ""
		end)),
		ui.show(function(): boolean
			return checked:get() ~= nil and checked:get().reachable ~= false
		end, small_text(function(): string
			local c = checked:get()
			if c == nil then
				return ""
			end
			return ui.t("settings.devices.connect.checked", {
				name = c.name or c.host or "",
				address = `{c.host}:{c.port}`,
			}):get()
		end)),
		ui.row {
			w_full = true,
			justify = "end",
			gap = "$space.2",
			ds.Button {
				ui.t("settings.devices.connect.check"),
				tone = "ghost",
				size = "sm",
				busy = checking,
				disabled = function(): boolean
					return (string.match(paste:get(), "%S") == nil) or paste_busy:get()
				end,
				on_click = function()
					validate(paste:peek())
				end,
			},
			ds.Button {
				ui.t("settings.devices.connect.connect"),
				tone = "primary",
				size = "sm",
				busy = paste_busy,
				disabled = function(): boolean
					local c = checked:get()
					return c == nil or c.reachable == false
				end,
				on_click = connect,
			},
		},
	}
end

local function connect_section(): Node
	local function hosts(): { direct.PairedHost }
		return direct.hosts:get()
	end
	local function found(): { direct.Discovered }
		return direct.scan:get() or {}
	end
	return ds.Settings.Section {
		title = ui.t("settings.devices.connect.title"),
		ui.show(function(): boolean
			return direct.error:get() ~= nil and #hosts() == 0
		end, ds.Callout {
			tone = "danger",
			title = function(): string
				local word = direct.error:get()
				if word == "outdated" then
					return locale.s("settings.devices.connect.unavailable")
				elseif word == "offline" then
					return locale.s("settings.engine.offline")
				end
				return locale.s("settings.devices.connect.failed")
			end,
		}),
		ui.show(function(): boolean
			return direct.status:get() == "loading" and #hosts() == 0
		end, ds.Settings.Group {
			ds.SkeletonRow { title = 120, line = 170 },
		}),
		ui.show(function(): boolean
			return #hosts() > 0 or direct.status:get() == "ready"
		end, ds.Settings.Group {
			local_row(),
			ds.Settings.Each(direct.hosts, host_row, {
				key = function(h: direct.PairedHost): string
					return h.id
				end,
			}),
		}),
		-- (The engine dials the edge (an account's, or a listener's own), so a
		-- switch is written but not in force: said, rather than a button that
		-- looked like it changed something.)
		ui.show(function(): boolean
			return not direct.applies:get() and #hosts() > 0
		end, ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.connect.waiting"),
				description = ui.t("settings.devices.connect.waiting_description"),
				icon = "info-circle",
			},
		}),
		-- (No host yet: what this page is for, and the way in below.)
		ui.show(function(): boolean
			return direct.status:get() ~= "loading" and #hosts() == 0 and not paste_open:get()
		end, ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.connect.none"),
				description = ui.t("settings.devices.connect.none_description"),
				icon = "remote-server",
			},
		}),
		-- The tailnet: found hosts come here, unpaired, and a sweep is the
		-- only thing that costs a second.
		ds.Settings.Group {
			ui.show(function(): boolean
				return direct.scanning:get()
			end, ds.Settings.Row {
				label = ui.t("settings.devices.connect.scanning"),
				description = ui.t("settings.devices.connect.scanning_description"),
				icon = "refresh",
			}),
			ui.show(function(): boolean
				return not direct.scanning:get() and #found() > 0
			end, ds.Settings.Each(ui.computed(found), found_row, {
				key = function(d: direct.Discovered): string
					return `{d.host}:{d.port}`
				end,
			})),
			ui.show(function(): boolean
				return not direct.scanning:get()
					and direct.scan:get() ~= nil
					and #found() == 0
					and direct.scan_error:get() == nil
			end, ds.Settings.Row {
				label = function(): string
					return if direct.provider:get() == "none"
						then ui.t("settings.devices.connect.no_tailnet"):get()
						else ui.t("settings.devices.connect.nothing_found"):get()
				end,
				description = function(): string
					return if direct.provider:get() == "none"
						then ui.t("settings.devices.connect.no_tailnet_description"):get()
						else ui.t("settings.devices.connect.nothing_found_description"):get()
				end,
				icon = "wifi-off",
				control = ds.Button {
					ui.t("settings.devices.connect.scan"),
					tone = "secondary",
					size = "sm",
					on_click = direct.discover,
				},
			}),
			ui.show(function(): boolean
				return direct.scan:get() == nil and not direct.scanning:get()
			end, ds.Settings.Row {
				label = ui.t("settings.devices.connect.tailnet"),
				description = ui.t("settings.devices.connect.tailnet_description"),
				icon = "wifi-off",
				control = ds.Button {
					ui.t("settings.devices.connect.scan"),
					tone = "secondary",
					size = "sm",
					on_click = direct.discover,
				},
			}),
			ui.show(function(): boolean
				return direct.scan_error:get() ~= nil
			end, ds.Settings.Row {
				label = ui.t("settings.devices.connect.scan_failed"),
				description = function(): string
					return direct.scan_error:get() or ""
				end,
				icon = "wifi-off",
				control = ds.Button {
					ui.t("settings.devices.connect.scan"),
					tone = "secondary",
					size = "sm",
					on_click = direct.discover,
				},
			}),
		},
		-- The string: the way in that needs no tailnet at all.
		ds.Settings.Group {
			ds.Settings.Row {
				label = ui.t("settings.devices.connect.paste_title"),
				description = ui.t("settings.devices.connect.paste_description"),
				icon = "remote-server",
				stacked = true,
				control = ui.column {
					w_full = true,
					gap = "$space.2",
					ui.show(function(): boolean
						return not paste_open:get()
					end, ui.row {
						justify = "end",
						w_full = true,
						ds.Button {
							ui.t("settings.devices.connect.add"),
							tone = "secondary",
							size = "sm",
							on_click = function()
								paste_open:set(true)
							end,
						},
					}),
					ui.show(paste_open, paste_form()),
				},
			},
		},
	}
end

function M.view(): Node
	local list = ui.computed(function(): { sessions.Device }
		return sessions.computers(sessions.devices:get())
	end)
	clock = ui.use_state(os.time())
	ui.every(60000, function()
		clock:set(os.time())
		return true
	end)
	visits.once("devices", function()
		-- (A string revealed — or a QR code shown — on the last visit is
		-- masked, and the code dropped, before this one asks again.)
		direct_revealed:set(false)
		direct_qr_open:set(false)
		direct_qr:set(nil)
		direct_qr_error:set(nil)
		load_direct()
		-- The host's devices and asks, and the hosts this device works with
		-- (issue #436): both asked once a visit, and again after a decision.
		load_direct_devices()
		direct.load(true)
		identity_copied:set("")
		load_identity()
	end)
	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = ui.t("settings.devices.title"),
			description = ui.t("settings.devices.description"),
			search.anchor(
				"devices",
				ds.Settings.Section {
					ui.presence(function(): string
						return list_kind(list)
					end, function(kind: string): Node
						if kind == "loading" then
							-- (Said, not only drawn: the bars are hidden from assistive
							-- technology.)
							return ui.column {
								w_full = true,
								label = ui.t("common.loading"),
								live = "polite",
								ds.Settings.Group {
									ds.SkeletonRow { trail = 28 },
									ds.SkeletonRow { title = 110, line = 180, trail = 28 },
								},
							}
						elseif kind == "offline" then
							return ds.Callout {
								tone = "danger",
								title = ui.t("settings.devices.offline_title") :: any,
								body = ui.t("settings.engine.offline") :: any,
							}
						elseif kind == "none" then
							return ds.EmptyState {
								icon = "laptop",
								title = ui.t("settings.devices.empty_title"),
								body = ui.t("settings.devices.empty_body"),
								size = "sm",
							}
						end
						return ds.Settings.Each(list, device_row, {
							key = function(d: sessions.Device): string
								return d.id
							end,
						})
					end, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 }, exit = { opacity = 0, duration = 60 }, mode = "wait" }),
				}
			),
			search.anchor("identity", identity_section()),
			search.anchor("pairing", host_section()),
			search.anchor("direct_sync", direct_section()),
			search.anchor("connect", connect_section()),
		},
		ds.Dialog {
			open = removing_open,
			title = (function(): string
				return ui.t("settings.devices.remove_title", { name = removing_name:get() }):get()
			end) :: any,
			body = ui.t("settings.devices.remove_body"),
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("settings.devices.remove_confirm"),
				keep_open = true,
				busy = function(): boolean
					return removing_busy:get()
				end,
				on_click = remove,
			},
		},
		-- Revoking a device this host let in: one device, and its live
		-- sockets go with it (ADR 0077).
		ds.Dialog {
			open = revoke_open,
			title = (function(): string
				return ui.t("settings.devices.pairing.revoke_title", { name = revoke_name:get() }):get()
			end) :: any,
			body = ui.t("settings.devices.pairing.revoke_body"),
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("settings.devices.pairing.revoke_confirm"),
				keep_open = true,
				busy = function(): boolean
					return deciding:get() ~= ""
				end,
				on_click = revoke,
			},
		},
		-- Forgetting a host this device paired with: its string goes, the
		-- host itself is unchanged.
		ds.Dialog {
			open = forget_open,
			title = (function(): string
				return ui.t("settings.devices.connect.forget_title", { name = forgetting_name:get() }):get()
			end) :: any,
			body = ui.t("settings.devices.connect.forget_body"),
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("settings.devices.connect.forget_confirm"),
				on_click = forget,
			},
		},
	}
end

return M

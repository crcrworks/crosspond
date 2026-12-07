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
-- Under the list, this host's direct sync (ADR 0038, ADR 0039): whether the
-- engine is serving its rooms itself, the address it advertises, and the
-- `crosspond-sync://host:port?token=…&pin=…` a device pastes to pair. The
-- string is the engine's (`GetDirectSync`, src/settings.rs) — the same one
-- `<data dir>/direct/pairing.txt` holds, never re-read from that file here,
-- since the engine knows the host it advertises and the file does not. It is
-- a credential: masked until Revealed, copied through the pasteboard, and
-- never put in a toast or a log.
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

-- Direct sync ─────────────────────────────────────────────────────────────
--
-- This host's pairing string (ADR 0038, ADR 0039): the engine answers it
-- (`GetDirectSync`), the same string `<data dir>/direct/pairing.txt` holds.
-- The answer is `{enabled, host, port, fingerprint, pairing, loopback}`.
type DirectSync = {
	enabled: boolean,
	host: string?,
	port: number?,
	fingerprint: string?,
	pairing: string?,
	loopback: boolean?,
}

-- Asked once a visit (not on every rebuild): the string is a credential and
-- nothing here can change it.
local direct_sync = ui.state("settings_direct_sync", nil :: DirectSync?)
local direct_error = ui.state("settings_direct_sync_error", nil :: string?)
-- Revealed for this visit only: off again on the next, and never kept.
local direct_revealed = ui.state("settings_direct_sync_revealed", false)
local direct_copied = ui.state("settings_direct_sync_copied", false)

local function load_direct()
	host.call("settings.direct_sync"):after(function(v: any)
		direct_sync:set(v :: DirectSync?)
		direct_error:set(nil)
	end, function(err: any)
		local word = if type(err) == "table" or type(err) == "userdata" then err.message else tostring(err)
		direct_error:set(word)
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

-- Off: what to set, rather than an empty row or a string that would not work.
local function direct_off(): Node
	return ui.column {
		w_full = true,
		gap = "$space.2",
		small_text(ui.t("settings.devices.direct_sync.off_description")),
		small_text(ui.t("settings.devices.direct_sync.off_host")),
	}
end

-- On: the string (masked until Revealed), Reveal, Copy, and the loopback
-- warning when the address a phone cannot reach is the one advertised.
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
		small_text(ui.t("settings.devices.direct_sync.how")),
	}
end

local function direct_body(d: DirectSync): Node
	local pairing = d.pairing
	if not d.enabled or pairing == nil then
		return direct_off()
	end
	return direct_on(d, pairing)
end

-- The row's control, a component of its own: a late answer or a Reveal
-- redraws the body alone, and the page around it keeps its nodes.
local DirectBody = ui.component(function(_: {}): Node
	local d = direct_sync:get()
	if d == nil then
		return ui.div {}
	end
	return direct_body(d)
end)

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
				control = DirectBody({}),
			},
		}),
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
		-- (A string revealed on the last visit is masked again here.)
		direct_revealed:set(false)
		load_direct()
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
			direct_section(),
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
	}
end

return M

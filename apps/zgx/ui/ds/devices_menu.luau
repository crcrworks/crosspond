-- The device switcher at the sidebar's foot (issue #812): a menu of the
-- computers this device paired with over direct sync (ADR 0038, ADR 0081),
-- marking the one in use and switching to another through the same
-- activation the Devices page uses (`direct.activate`), then the way into
-- Settings → Devices. The app hands the list and the actions in (`Props`),
-- so the design system stays clear of the account module.
--
--   DevicesMenu.menu(devices, open, anchor)
--
-- `open`: the menu's state (the foot row toggles it). `anchor`: the row it
-- opens over (above it, at the sidebar's bottom left).

local Menu = require("@self/menu")
local Icon = require("@self/icon")
local locale = require("@self/locale")
local control = require("@self/control")

export type Host = {
	id: string,
	name: string,
	address: string?,
	platform: string?,
	active: boolean?,
	seenAt: number?,
	deviceId: string?,
	hostDeviceId: string?,
	runsEngine: boolean?,
	peer: boolean?,
	pairedBack: boolean?,
}

export type Props = {
	-- The paired hosts, the active one first (as direct.hosts keeps them).
	hosts: control.Live<{ Host }>,
	-- The id of the host in use (else the row's own `active`).
	active: control.Live<string?>?,
	-- Whether this machine itself is in use (issue #826: no remote host is
	-- dialed, and the paired hosts stay listed for switching back).
	local_mode: control.Live<boolean>?,
	-- Whether a switch applies now: false says it waits (this engine is a
	-- host or an account's, not a viewer).
	applies: control.Live<boolean>?,
	-- "loading" | "ready" | "failed" | "outdated" | "offline"
	status: control.Live<string>?,
	error: control.Live<string?>?,
	-- Ask for the list again (as the menu opens).
	on_open: (() -> ())?,
	-- Switch to a host (`direct.activate`).
	on_activate: ((id: string) -> ())?,
	-- Switch to this machine (`direct.use_local`), keeping paired hosts.
	on_local: (() -> ())?,
	-- Open Settings → Devices.
	on_settings: (() -> ())?,
}

local M = {}

local function icon_of(platform: string?): Icon.Name
	if platform == "linux" then
		return "remote-server"
	elseif platform == "ios" or platform == "android" then
		return "smartphone"
	end
	return "laptop"
end

-- The menu, anchored on `anchor`: its rows follow the hosts and the active
-- one as they change (the list may be loading as it opens).
function M.menu(devices: Props, open: State<boolean>, anchor: Node): Node
	local function read<T>(v: control.Live<T>?, fallback: T): T
		if v == nil then
			return fallback
		end
		local now = control.value(v)
		return if now == nil then fallback else now :: T
	end
	local function hosts(): { Host }
		return read(devices.hosts, {})
	end
	local function active(): string?
		return read(devices.active, nil)
	end
	local function local_active(): boolean
		if devices.local_mode == nil then
			return active() == nil
		end
		local now = control.value(devices.local_mode)
		if now == nil then
			return active() == nil
		end
		return now == true
	end
	local function applies(): boolean
		return read(devices.applies, true) ~= false
	end
	local function status(): string
		return read(devices.status, "ready")
	end
	local function error(): string?
		return read(devices.error, nil)
	end
	local function is_active(h: Host): boolean
		-- (One source when the caller hands the active id in: the sidebar's
		-- `direct.active` is the same state its footer names, so a row's own
		-- `active` field can never make two rows look checked at once.)
		if devices.active ~= nil then
			return active() == h.id
		end
		return h.active == true
	end
	local host_list = ui.computed(function(): { Host }
		return hosts()
	end)
	local function loading(): boolean
		return #host_list:get() == 0 and status() == "loading"
	end
	local function failed(): boolean
		return #host_list:get() == 0 and status() ~= "loading" and error() ~= nil
	end
	local function empty(): boolean
		return #host_list:get() == 0 and status() ~= "loading" and error() == nil
	end
	local function has_hosts(): boolean
		return #host_list:get() > 0
	end
	local function host_row(_h: Host, _i: number, h: State<Host>): Node
		local now = h:get()
		local id = now.id
		local function checked(): boolean
			return is_active(h:get())
		end
		local function description(): string
			local text = now.address or ""
			-- (A host paired only with a viewer string is not a peer: a
			-- thread cannot be placed there until it is enrolled as one.)
			if now.hostDeviceId ~= nil and now.runsEngine ~= true then
				text = text .. " · " .. locale.s("ds.sidebar.switcher.peer_needed")
			elseif now.peer == true then
				text = text .. " · " .. locale.s("ds.sidebar.switcher.peer_ready")
			end
			return text
		end
		return Menu.Row {
			class = "sidebar-device-row",
			role = "menuitem",
			icon = icon_of(now.platform),
			label = now.name,
			description = description(),
			checked = checked,
			on_click = function()
				open:set(false)
				if not is_active(h:get()) and devices.on_activate then
					devices.on_activate(id)
				end
			end,
		}
	end
	return ui.menu(Menu.panel {
		id = "sidebar-devices-menu",
		open = open,
		anchor = anchor,
		label = locale.s("ds.sidebar.switcher.title"),
		placement = { side = "top", align = "start", offset = 4 },
		w = "$zeron.menu.width",
		build = function(): Node
			local host_rows: { any } = {}
			table.insert(
				host_rows,
				Menu.Group {
					heading = locale.s("ds.sidebar.switcher.heading"),
					-- This machine itself is always a choice (issue #826):
					-- switching to it keeps every paired host below.
					Menu.Row {
						class = "sidebar-device-local-row",
						role = "menuitem",
						icon = "laptop",
						label = locale.s("ds.sidebar.switcher.local"),
						description = locale.s("ds.sidebar.switcher.local_description"),
						checked = local_active,
						on_click = function()
							open:set(false)
							if not local_active() and devices.on_local then
								devices.on_local()
							end
						end,
					},
					ui.show(loading, Menu.Row {
						icon = "refresh",
						label = locale.s("ds.sidebar.switcher.loading"),
						disabled = true,
					}),
					ui.show(failed, Menu.Row {
						icon = "danger-triangle",
						label = locale.s("ds.sidebar.switcher.failed"),
						description = locale.s("ds.sidebar.switcher.failed_description"),
						disabled = true,
					}),
					ui.show(empty, Menu.Row {
						icon = "laptop",
						label = locale.s("ds.sidebar.switcher.empty"),
						description = locale.s("ds.sidebar.switcher.empty_description"),
						disabled = true,
					}),
					ui.show(has_hosts, ui.each(host_list, host_row, {
						key = function(h: Host): string
							return h.id
						end,
						w_full = true,
					})),
				}
			)
			table.insert(
				host_rows,
				ui.show(function(): boolean
					return not applies() and has_hosts()
				end, Menu.Group {
					Menu.Row {
						icon = "info-circle",
						label = locale.s("ds.sidebar.switcher.waiting"),
						description = locale.s("ds.sidebar.switcher.waiting_description"),
						disabled = true,
					},
				})
			)
			table.insert(host_rows, Menu.Rule {})
			table.insert(
				host_rows,
				Menu.Group {
					Menu.Row {
						icon = "settings",
						label = locale.s("ds.sidebar.switcher.manage"),
						role = "menuitem",
						on_click = function()
							open:set(false)
							if devices.on_settings then
								devices.on_settings()
							end
						end,
					},
				}
			)
			return ui.column {
				w_full = true,
				gap = 0,
				table.unpack(host_rows),
			}
		end,
	})
end

return M

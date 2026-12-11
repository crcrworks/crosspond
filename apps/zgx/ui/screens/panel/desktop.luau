-- A desktop tab: a task's (or a thread's) Linux GUI machine, live, with an
-- explicit takeover for the person (issue #442).
--
-- It has two pages. With an owner chat it follows that owner's machine: the
-- session's task (never one it names), or, when its tab was opened from a
-- thread's lane (issue #515), that thread's. Without one it is the **list of
-- running environments** (issue #518): the panel's ordinary Desktop entry asks
-- which of them to open, and a row opens that machine's own viewer with the
-- owning task's or thread's chat as the context. Neither page starts a
-- machine: an agent starts one on its first `desktop` call, and a person's
-- only verb over its lifetime is Stop.
--
-- # The states
--
--   none        the task or thread has no machine yet ("it has not started")
--   connecting  a display ticket is minted and the stream is opening
--   connected   frames are arriving
--   expired     the ticket aged out (2 minutes): "get the screen again"
--   error       something else, with the engine's own words
--   stopped     the person stopped it from here
--   idle        the engine connection went; it reconnects on its own
--   provisioning  the machine is being made, and the runtime it runs on
--                 (issue #474) is still being fetched: the pane says how far
--                 the download is, with the numbers the host published
--
-- # Hiding and stopping are different
--
-- Closing the tab (or hiding it) lets go of the stream and the machine keeps
-- running: the agent's work is not the viewer's to end. Stop is the button
-- that ends it.
--
-- # Operate, and giving the keyboard back
--
-- "Operate" sends the person's pointer and keys to the guest. While it is on
-- the engine refuses the agent's own input with a reason (which the agent
-- reads and this pane shows). Turning it off gives the machine back and puts
-- the keyboard back where it was before the takeover: the person is done
-- operating and wants to type to the agent again, which is what they were
-- doing when they started.
--
--   Desktop.Desktop { key, tab, project, session }
--   Desktop.title()                       what the tab is called
--   Desktop.close(tab)                    let go of the stream (VM stays)
--   Desktop.stage(tab)                    the current stage word

local ds = require("@ds")
local Icon = require("@ds/icon")
local PanelHome = require("@ds/panel_home")
local state = require("@app/screens/panel/state")
local api = require("@app/screens/panel/desktop_api")

type Tab = state.Tab

local M = {}

function M.title(): string
	return ui.t("panel.tab.desktop"):get()
end

function M.close(tab: string)
	pcall(api.close, tab)
end

-- The viewer's shared state for a tab, read as a plain table (nil while the
-- host has published nothing yet).
local function model(tab: string): any
	local s = api.state(tab)
	local value = s:get()
	return if type(value) == "table" then value else nil
end

function M.stage(tab: string): string
	local m = model(tab)
	return if m and type(m.stage) == "string" then m.stage else ""
end

export type Props = {
	key: string,
	tab: string,
	project: any?,
	session: any?,
	-- A chat to open as this tab's owner (issue #518): the list of running
	-- environments names one, and the panel opens its viewer.
	open_machine: ((chat: string) -> ())?,
	[any]: any,
}

M.Desktop = ui.component(function(props: Props): Node
	local key, id = props.key, props.tab
	local function tab(): Tab?
		state.of(key)
		return state.find(key, id)
	end

	-- The chat this tab's machine belongs to: its own when a thread's lane
	-- opened it (the engine resolves that thread's task, or the thread
	-- itself). A tab with none is the **list** of running environments — the
	-- panel's ordinary Desktop entry (issue #518) — which is not a
	-- context-less viewer but a question: which of them?
	local chat = ui.computed(function(): string?
		local t = tab()
		if t and type(t.chat) == "string" and t.chat ~= "" then
			return t.chat
		end
		return nil
	end)

	-- The running environments, for the list (issue #518): asked of the
	-- engine, which never starts one, and asked again while the list is
	-- shown so a machine that ends leaves it.
	local machines = ui.state(`panel-desktop-machines-{id}`, nil :: { any }?)
	local asked = ui.state(`panel-desktop-asked-{id}`, false)
	-- Whether the last ask failed: a read that did not answer is not the same
	-- as "nothing is running", and the empty state may not say so.
	local failed = ui.state(`panel-desktop-machines-failed-{id}`, false)
	local function ask_machines()
		api.machines():after(function(got: any)
			local rows: { any } = {}
			if type(got) == "table" then
				for _, m in got do
					-- (A machine being made has no display yet, but it is this
					-- person's and the viewer follows it as it starts; anything
					-- else — stopped, failed — is not running.)
					if type(m) == "table" and (m.state == "ready" or m.state == "provisioning") then
						table.insert(rows, m)
					end
				end
			end
			machines:set(rows)
			asked:set(true)
			failed:set(false)
		end, function()
			asked:set(true)
			failed:set(true)
		end)
	end
	-- (The list is asked for once as it shows, then again while it is shown:
	-- an effect, so a redraw does not leave another timer behind.)
	ui.effect(function()
		if chat:get() then
			return
		end
		ask_machines()
		ui.every(3000, ask_machines)
	end)
	-- The viewer's state, subscribed (a real read: each publish redraws).
	local s = api.state(id)
	local function current(): any
		local value = s:get()
		return if type(value) == "table" then value else nil
	end

	ui.on_cleanup(function()
		-- (The tab is gone, or its page is: let go of the stream. The machine
		-- stays: hiding is not stopping.)
		pcall(api.close, id)
	end)
	-- (The picture's node, for the keyboard it takes and the box it maps a
	-- click from; declared before the page that focuses it.)
	local frame_ref = ui.ref()

	-- Opening the viewer for an owner, as its page is built: once per owner
	-- the tab names (a presence below keys on it), which is what makes a tab
	-- that started as the list become one machine's viewer when a row is
	-- chosen (issue #518). The host keeps the picture so a reload finds it,
	-- and replaces a stream already following the same tab.
	local function opened(owner: string)
		api.open(id, owner):after(function() end, function() end)
		-- The guest's keyboard is the picture's: a viewer turned to takes it,
		-- as the panel's terminal tab does, so Operate does not have to be
		-- clicked twice (once to take the machine, once to move focus).
		ui.after(0, function()
			local el = frame_ref:peek()
			if el and el.focus then
				el:focus()
			end
		end)
	end

	-- "Operate": the person's input, and the keyboard back when it ends.
	-- (`operated` is what the switch shows; `operating` is what the handlers
	-- read, so a pointer leaving the picture mid-toggle sends nothing.)
	local operated = ui.state(`panel-desktop-operated-{id}`, false)
	local operating = ui.use_state(false)

	-- Giving the keyboard back, when the takeover ends: the chat's own focus
	-- token, which is how the composer takes the keyboard again after
	-- Settings, a dialog or a lane (`screens/chat/shared`'s `focus`). A
	-- takeover is over, and what the person wants next is to type to the
	-- agent — so the field they left comes back, never a viewer holding on.
	--
	-- (`operating` is the switch's own; the token is only bumped once the
	-- machine has actually been given back.)
	local function give_keyboard_back()
		local chat_shared = require("@app/screens/chat/shared")
		if chat_shared and chat_shared.focus then
			-- (A beat: this handler is still drawing.)
			ui.after(0, function()
				chat_shared.focus:add(1)
			end)
		end
	end

	-- The picture's box, for mapping a click into the machine's pixels. The
	-- ratio comes from the picture **as drawn**, not from the box: the image is
	-- `fit = "contain"`, so a box of another shape than the machine's
	-- letterboxes it and the black bands are not the guest. The rule lives in
	-- the host (`desktop.map`, tested there): scale = min(box/guest) both ways,
	-- minus the centring offset, and `nil` for a point on a band.
	local box = ui.use_state(nil :: any)
	-- The last point of the picture a press or move landed on, in the guest's
	-- pixels: where a release that leaves the picture lets the button go.
	local last_inside = ui.use_state(nil :: any)
	local function to_guest(local_x: number, local_y: number): (number?, number?)
		local m = current()
		local b = box:peek()
		if not m or not b or not m.width or not b.width or not b.height then
			return nil, nil
		end
		if b.width <= 0 or b.height <= 0 then
			return nil, nil
		end
		local mapped: any = api.map(local_x, local_y, b.width, b.height, m.width, m.height or m.width)
		if type(mapped) ~= "table" then
			return nil, nil
		end
		return mapped.x, mapped.y
	end

	local stage = ui.computed(function(): string
		local m = current()
		return if m and type(m.stage) == "string" then m.stage else "none"
	end)

	-- The state the bar reads, as a function (a `ui.presence` of its own would
	-- need its own signal; the bar is built inside the stage's presence).
	local function live(): any
		return current()
	end

	-- A frame's picture: `host:desktop:<tab>` follows each replacement. The
	-- box is read on mount, which is where a click's ratio comes from (never
	-- the window's): a click's event has no local point, only a press's does.
	local function measure()
		local el = frame_ref:peek()
		if el then
			box:set({ width = el.width, height = el.height, x = el.x, y = el.y })
		end
	end
	local function picture(): Node?
		local m = current()
		if not m or not m.width then
			return nil
		end
		return ui.column {
			id = `panel-desktop-frame-{id}`,
			ref = frame_ref,
			on_mount = function()
				local el = frame_ref:peek()
				if el then
					box:set({ width = el.width, height = el.height, x = el.x, y = el.y })
				end
			end,
			w_full = true,
			grow = 1,
			min_h = 0,
			items = "center",
			justify = "center",
			overflow = "hidden",
			-- The guest's keyboard is this box's: while Operate is on the box
			-- takes focus (on the switch, and on any press inside the picture),
			-- so zgx routes every key to its `on_key` rather than to the
			-- composer behind it. A press, not a click: zgx tells a click the
			-- modifiers held but not where it landed, and a press is where the
			-- person put the pointer — which is the whole point of operating
			-- the guest.
			focusable = true,
			on_press = function(e: any)
				if not operating:get() then
					return
				end
				local el = frame_ref:peek()
				if el and el.focus then
					el:focus()
				end
				measure()
				local x, y = to_guest(e.local_x or 0, e.local_y or 0)
				local c = chat:peek()
				if x and y and c then
					last_inside:set({ x = x, y = y })
					api.input(id, c, { kind = "pointer", x = x, y = y, buttons = 1 }):after(function() end, function() end)
				end
			end,
			on_release = function(e: any)
				if not operating:get() then
					return
				end
				local c = chat:peek()
				if not c then
					return
				end
				local x, y = to_guest(e.local_x or 0, e.local_y or 0)
				if x and y then
					api.input(id, c, { kind = "pointer", x = x, y = y, buttons = 0 }):after(function() end, function() end)
					return
				end
				-- A release that lands on a letterbox band still has to let the
				-- button go: the guest would otherwise keep it held. The last
				-- point inside the picture is where the press was, so the
				-- button comes up there.
				local last = last_inside:peek()
				if last then
					api.input(id, c, { kind = "pointer", x = last.x, y = last.y, buttons = 0 }):after(function() end, function() end)
				end
			end,
			on_pointer_move = function(e: any): boolean?
				if not operating:get() then
					return nil
				end
				local x, y = to_guest(e.local_x or 0, e.local_y or 0)
				local c = chat:peek()
				if x and y and c then
					last_inside:set({ x = x, y = y })
					api.input(id, c, { kind = "pointer", x = x, y = y, buttons = 0 }):after(function() end, function() end)
				end
				return true
			end,
			on_wheel = function(e: any): boolean?
				if not operating:get() then
					return nil
				end
				local c = chat:peek()
				local dy = if e.dy and math.abs(e.dy) >= 1 then (if e.dy > 0 then 1 else -1) else 0
				if dy == 0 or not c then
					return true
				end
				-- At the pointer, not at the guest's origin: a wheel is where
				-- the person's pointer is, and `e.local_x`/`local_y` are that
				-- point in this box (the same ratio a press uses).
				-- (The box is read now: a viewer built at one size and shown at
				-- another has a stale one, and every coordinate is a ratio of
				-- it. A press measures too; the wheel may arrive first.)
				measure()
				local x, y = to_guest(e.local_x or 0, e.local_y or 0)
				-- A wheel over a letterbox band is not the guest either: with
				-- no point there is nothing to scroll, so the event is dropped
				-- rather than sent to (0,0) — the same rule as press and move.
				if not x or not y then
					return true
				end
				api.input(id, c, { kind = "wheel", wheel = dy, x = x, y = y }):after(function() end, function() end)
				return true
			end,
			on_key = function(e: any): boolean?
				if not operating:get() then
					return nil
				end
				local c = chat:peek()
				local chord = api.chord(e.key, e.ctrl, e.alt, e.shift, e.meta)
				if chord and c then
					api.input(id, c, { kind = "key", key = chord }):after(function() end, function() end)
					return true
				end
				return nil
			end,
			ui.image {
				src = `host:desktop:{id}`,
				fit = "contain",
				w_full = true,
				grow = 1,
				min_h = 0,
			},
		}
	end

	local function stage_note(m: any): string
		return if m and type(m.reason) == "string" and m.reason ~= "" then m.reason else ""
	end

	-- How far the runtime's download has come, in the pane's words (issue
	-- #474): "12 of 46 MB" while the server said a size, "12 MB" when it did
	-- not, and the plain sentence when it has not started counting. The
	-- numbers are the host's own (bytes), so this only formats them.
	local function runtime_note(m: any): string
		local runtime = if type(m) == "table" then m.runtime else nil
		if type(runtime) ~= "table" then
			return ui.t("panel.desktop.runtime.fetching"):get()
		end
		local function mb(bytes: number): string
			return string.format("%.0f", bytes / (1024 * 1024))
		end
		local received = if type(runtime.received) == "number" then runtime.received else 0
		local total = if type(runtime.total) == "number" then runtime.total else nil
		if total and total > 0 then
			return ui.t("panel.desktop.runtime.progress", {
				received = mb(received),
				total = mb(total),
			}):get()
		end
		if received > 0 then
			return ui.t("panel.desktop.runtime.received", { received = mb(received) }):get()
		end
		return ui.t("panel.desktop.runtime.fetching"):get()
	end

	-- The bar: the state, the takeover switch, and the two verbs a person has
	-- (get the screen again; stop the machine).
	local function bar(m: any): Node
		local st = stage:get()
		local taken = m ~= nil and m.taken == true
		return ui.row {
			id = `panel-desktop-bar-{id}`,
			w_full = true,
			h = 34,
			px = "$space.2",
			items = "center",
			gap = "$space.2",
			shrink = 0,
			ui.row {
				grow = 1,
				min_w = 0,
				items = "center",
				gap = "$space.1",
				Icon { name = "monitor", size = 13 },
				-- (A message in the pane's words: the stage word follows the
				-- state, and the presence it is built in is that state's.)
				ui.text {
					function(): string
						return ui.t(`panel.desktop.stage.{st}`):get()
					end,
					id = `panel-desktop-state-{id}`,
					text_size = "$font.size.sm",
					color = "$text.secondary",
					truncate = true,
				},
			},
			-- The takeover: a switch, so it is a mode the person chose and not
			-- a place the pointer drifted into.
			ui.presence(function(): string
				return tostring(st == "connected" or st == "connecting")
			end, function(on: boolean): Node?
				if not on then
					return nil
				end
				return ui.row {
					id = `panel-desktop-operate-{id}`,
					gap = "$space.1",
					items = "center",
					ui.text {
						function(): string
							return ui.t("panel.desktop.operate"):get()
						end,
						text_size = "$font.size.sm",
						color = "$text.secondary",
					},
					ds.Switch {
						label = function(): string
							return ui.t("panel.desktop.operate"):get()
						end,
						value = operated,
						on_change = function()
							-- (`ds.Switch` flips `operated` itself; the host is
							-- asked for the same, and the keyboard is given back
							-- when it goes off.)
							local on = operated:peek()
							operating:set(on)
							-- The guest's keyboard is the picture's: taking the
							-- machine over means the keys go there, not to the
							-- composer the switch was clicked from. Giving it
							-- back puts them back in that composer.
							local el = frame_ref:peek()
							if el and el.focus then
								el:focus()
							end
							local c = chat:peek()
							if c then
								api.takeover(id, c, on):after(function()
									if not on then
										give_keyboard_back()
									end
								end, function() end)
							end
						end,
					},
				}
			end),
			ui.presence(function(): string
				return tostring(st == "expired" or st == "error")
			end, function(on: boolean): Node?
				if not on then
					return nil
				end
				return ds.Button {
					id = `panel-desktop-reconnect-{id}`,
					size = "sm",
					on_click = function()
						local c = chat:peek()
						if c then
							api.open(id, c):after(function() end, function() end)
						end
					end,
					function(): string
						return ui.t("panel.desktop.reconnect"):get()
					end,
				}
			end),
			ds.Button {
				id = `panel-desktop-stop-{id}`,
				size = "sm",
				tone = "danger",
				on_click = function()
					local c = chat:peek()
					if c then
						api.stop(id, c):after(function() end, function() end)
					end
				end,
				function(): string
					return ui.t("panel.desktop.stop"):get()
				end,
			},
		}
	end

	-- The list of running environments (issue #518): the panel's ordinary
	-- Desktop entry has no owner of its own, so it asks which of them to open
	-- rather than opening a viewer that knows nothing. Nothing here starts a
	-- machine: a row exists because an agent started one, and the list only
	-- follows that.
	local function chooser(asked_now: boolean, rows_now: { any }, failed_now: boolean): Node
		local box: { [any]: any } = {
			id = `panel-desktop-{id}`,
			w_full = true,
			grow = 1,
			min_h = 0,
			gap = "$space.1",
			py = "$space.2",
		}
		if failed_now then
			-- (A read that did not answer: "nothing is running" would be a
			-- statement the person cannot check.)
			table.insert(box, ds.EmptyState {
				icon = "monitor",
				size = "sm",
				fill = true,
				title = ui.t("panel.desktop.machines_error_title"):get(),
				body = ui.t("panel.desktop.machines_error_body"):get(),
			})
			return ui.column(box)
		end
		if asked_now and (rows_now == nil or #rows_now == 0) then
			table.insert(box, ds.EmptyState {
				icon = "monitor",
				size = "sm",
				fill = true,
				title = ui.t("panel.desktop.machines_empty_title"):get(),
				body = ui.t("panel.desktop.machines_empty_body"):get(),
			})
			return ui.column(box)
		end
		table.insert(box, PanelHome.Heading { label = ui.t("panel.desktop.machines_title") })
		for _, m in rows_now or {} do
			local owner = tostring(m.owner or "")
			local title = if type(m.title) == "string" and m.title ~= "" then m.title else owner
			local kind = if m.isTask
				then ui.t("panel.desktop.machines_task"):get()
				else ui.t("panel.desktop.machines_thread"):get()
			local word = if m.state == "provisioning"
				then ui.t("panel.desktop.machines_starting"):get()
				else ui.t("panel.desktop.machines_running"):get()
			local open = tostring(m.chat or owner)
			table.insert(box, PanelHome.Row {
				id = `panel-desktop-machine-{owner}`,
				icon = "monitor",
				label = title,
				trail = ui.text {
					`{kind} · {word}`,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
					shrink = 0,
				},
				tooltip = owner,
				on_click = function()
					if props.open_machine then
						props.open_machine(open)
					end
				end,
			})
		end
		return ui.column(box)
	end

	-- Which page this tab is: the list (no owner: the panel's ordinary
	-- Desktop entry), or its owner's viewer. (A presence, because a script's
	-- tree is built once: the key is what re-builds the page, and it names
	-- the owner — or, for the list, what the list holds.)
	return ui.presence(function(): string
		local c = chat:get()
		if c then
			return `owner:{c}`
		end
		local rows = machines:get() or {}
		local owners: { string } = {}
		for _, m in rows do
			table.insert(owners, `{tostring(m.owner)}={tostring(m.state)}`)
		end
		return `list:{if asked:get() then 1 else 0}:{if failed:get() then 1 else 0}:{table.concat(owners, ",")}`
	end, function(which: string): Node
		local c = string.match(which, "^owner:(.+)$")
		if not c then
			return chooser(asked:get(), machines:get() or {}, failed:get())
		end
		ui.after(0, function()
			opened(c :: string)
		end)
		return ui.column {
			id = `panel-desktop-{id}`,
			w_full = true,
			grow = 1,
			min_h = 0,
			ui.presence(stage, function(st: string): Node
				if st == "provisioning" then
					-- A machine is being made and there is no display yet. Two
					-- different things look like this (issue #474), and the words
					-- must not mix them: its **runtime is being fetched** (the
					-- first use, once — how far the download has come), or an
					-- ordinary VM start (a boot, a restart) whose runtime is
					-- already there. The runtime's own state says which, and it is
					-- read **when the words are drawn** rather than when this node
					-- is built: the fetch finishing mid-stage flips the copy from
					-- "getting its runtime" to "starting the machine" without the
					-- stage word having to change.
					local function fetching(): boolean
						local m = current()
						return type(m) == "table"
							and type(m.runtime) == "table"
							and m.runtime.state == "downloading"
					end
					return ds.EmptyState {
						icon = "monitor",
						size = "sm",
						fill = true,
						title = function(): string
							return ui.t(if fetching() then "panel.desktop.provisioning_title" else "panel.desktop.starting_title"):get()
						end,
						body = function(): string
							return if fetching()
								then runtime_note(current())
								else ui.t("panel.desktop.starting_body"):get()
						end,
					}
				end
				if st == "none" or st == "stopped" then
					return ds.EmptyState {
						icon = "monitor",
						size = "sm",
						fill = true,
						title = ui.t(if st == "stopped" then "panel.desktop.stopped_title" else "panel.desktop.none_title"):get(),
						body = ui.t(if st == "stopped" then "panel.desktop.stopped_body" else "panel.desktop.none_body"):get(),
					}
				end
				local m = current()
				local note = stage_note(m)
				return ui.column {
					w_full = true,
					grow = 1,
					min_h = 0,
					bar(m),
					if note ~= "" and (st == "error" or st == "expired")
						then ui.text {
							note,
							id = `panel-desktop-reason-{id}`,
							text_size = "$font.size.sm",
							color = "$text.tertiary",
							px = "$space.2",
							pb = "$space.1",
						}
						else nil,
					picture(),
				}
			end, { w_full = true, grow = 1, min_h = 0 }),
		}
	end, { w_full = true, grow = 1, min_h = 0 })
end)

return M

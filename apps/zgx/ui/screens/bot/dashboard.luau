--!strict
-- The Bot Dashboard (issue #425): the bot whose row in the sidebar was
-- clicked, at `/bot/:id`. It is the bot's operational home — the places its
-- work is read and started from — rather than one chat: its conversations
-- (each with a way into it, and a `+` that makes one more), the threads it
-- started, its tasks (as a list, or a Kanban board grouped by status), its
-- automations, and, behind the gear, the settings the sidepane's own pane
-- draws.
--
-- The surface is the sidepane's (`screens/panel/bot_info`), promoted to a
-- route: the settings groups are read from there, so the two can never say
-- different things, and the cards the Dashboard adds are the pane's own
-- cards (screens/panel/bot_sections) at the page's width.
--
-- Phase 3 of issue #425 retires the "main conversation", and issue #699
-- retires the hidden background chat: what the list shows is the chats the
-- person talks to the bot in, each opened from its own row, and `+` is the
-- only way a new one is made here.

local ds = require("@ds")
local Icon = require("@ds/icon")
local IconButton = require("@ds/icon_button").IconButton
local material = require("@ds/material")
local control = require("@ds/control")
local locale = require("@ds/locale")
local route = require("@app/screens/shell/route")
local sessions = require("@account/sessions")
local sections = require("@app/screens/panel/bot_sections")
local dashboard = require("@app/screens/panel/bot_dashboard_state")
local Widgets = require("@app/screens/bot/widgets")
local BotInfo = require("@app/screens/panel/bot_info")
local SharedBotsStore = require("@account/shared_bots")


local PAD = "$space.2"
local GAP = "$space.3"
local SUB = "$font.size.xs"

-- A Dashboard row's back row: the chevron and the name are one control, as
-- the pane's own nested views have (issue #164).
local function back_row(id: string, icon_id: string, label_id: string, title: string, spoken: string, to: string, bot: string): Node
	return ui.row {
		id = id,
		class = "bot-dashboard-back-row",
		role = "button",
		focusable = true,
		w_full = true,
		items = "center",
		gap = "$space.1",
		px = PAD,
		py = "$space.1",
		cursor = "pointer",
		focus = control.ring,
		color = "$text.tertiary",
		hover = { color = "$text.primary" },
		label = spoken,
		on_click = function()
			dashboard.show(bot, to)
		end,
		on_key = function(e: any): boolean?
			if (e.key == "Enter" or e.key == " ") and not (e.cmd or e.ctrl or e.alt) then
				dashboard.show(bot, to)
				return true
			end
			return nil
		end,
		ui.div {
			id = icon_id,
			w = 22,
			h = 22,
			shrink = 0,
			items = "center",
			justify = "center",
			Icon { name = "alt-arrow-left", size = 14 },
		},
		ui.text { id = label_id, title, text_size = SUB, weight = "$font.weight.medium" },
	}
end

-- A Dashboard as the shell mounts it: the bot it is of, by id. What it shows
-- (its home, its settings, or one task's detail) and which bot row is its
-- own are the stores' (`panel/bot_dashboard_state`, `sessions.bots`), followed
-- where it draws, so a row that arrives late or changes reaches it.
export type Props = {
	bot: string,
}

-- A chat opened from the Dashboard: it is the chat's own route, and the
-- panel stands beside it as it was left for that chat.
local function open_chat(id: string)
	route.open_session(id)
end

-- Sharing is a first-class part of the Bot's head, not only a removable
-- widget: a compact status line and a persistent Invite button (Shared Bot
-- v2 §1, §3). Create, invite and incoming invitation are all low-text:
-- switches, device rows with a status dot, and an optional local-bot picker.
local share_create_open = ui.state("bot_dashboard_share_create_open", false)
local share_invite_open = ui.state("bot_dashboard_share_invite_open", false)
local share_messages_on = ui.state("bot_dashboard_share_messages", true)
local share_memory_on = ui.state("bot_dashboard_share_memory", true)
local share_busy = ui.state("bot_dashboard_share_busy", false)
local share_error = ui.state("bot_dashboard_share_error", "" :: string)
local share_inviting = ui.state("bot_dashboard_share_inviting", "" :: string)
local share_declined = ui.state("bot_dashboard_share_declined", {} :: { [string]: boolean })
local share_accept_bot = ui.state("bot_dashboard_share_accept_bot", "" :: string)
local share_accept_busy = ui.state("bot_dashboard_share_accept_busy", false)

local function share_track(result: any, ok: (any) -> (), bad: (any) -> ())
	if result == nil then
		bad({ message = "shared bots: the engine did not answer" })
		return
	end
	result:after(ok, bad)
end

local function share_error_text(err: any): string
	if type(err) == "string" then
		return err
	elseif type(err) == "table" then
		return err.message or err.error or tostring(err)
	end
	return tostring(err)
end

local function share_owned(doc: any): boolean
	return doc ~= nil and SharedBotsStore.is_owner(doc) == true
end

local function share_toggle_row(label_id: string, title: any, value: State<boolean>): Node
	return ui.row {
		id = label_id,
		w_full = true,
		items = "center",
		justify = "between",
		gap = "$space.2",
		ui.text { title, text_size = "$font.size.sm", color = "$text.primary" },
		ds.Switch { value = value, label = title },
	}
end

-- The sharing summary, pending invitation card, and compact dialogs. Built
-- once into the header column so the Invite control stays on the Bot screen
-- even when the Shared members widget is removed or hidden.
local function sharing_area(id: string): Node
	local doc = ui.computed(function(): any
		return SharedBotsStore.for_bot(id)
	end)
	local pending = ui.computed(function(): any
		local declined = share_declined:get()
		for _, item in SharedBotsStore.now:get().sharedBots or {} do
			if item.localMembership ~= nil
				and item.localMembership.state == "invited"
				and not declined[item.id]
			then
				return item
			end
		end
		return nil
	end)
	ui.effect(function()
		if pending:get() ~= nil and share_accept_bot:get() == "" then
			share_accept_bot:set(id)
		end
	end)

	local function create_shared()
		if share_busy:peek() then
			return
		end
		local b = sections.live_bot(id)
		local title = if b then b.name else id
		share_busy:set(true)
		share_error:set("")
		local result = SharedBotsStore.create(id, title, share_messages_on:peek(), share_memory_on:peek())
		share_track(result, function(created: any)
			local shared_id = if type(created) == "table" and created.id then created.id else id
			local linked = SharedBotsStore.link(shared_id, id)
			share_track(linked, function()
				ui.batch(function()
					share_busy:set(false)
					share_create_open:set(false)
				end)
			end, function(err: any)
				share_busy:set(false)
				share_error:set(share_error_text(err))
			end)
		end, function(err: any)
			share_busy:set(false)
			share_error:set(share_error_text(err))
		end)
	end

	local function invite_device(device_id: string)
		local current = doc:get()
		if current == nil or share_inviting:peek() ~= "" then
			return
		end
		share_inviting:set(device_id)
		share_error:set("")
		share_track(SharedBotsStore.invite(current.id, device_id, device_id), function()
			share_inviting:set("")
		end, function(err: any)
			share_inviting:set("")
			share_error:set(share_error_text(err))
		end)
	end

	local function accept_pending()
		local item = pending:get()
		if item == nil or share_accept_busy:peek() then
			return
		end
		local membership = item.localMembership or {}
		share_accept_busy:set(true)
		share_track(SharedBotsStore.accept(item.id, membership.ownerDeviceId, membership.memberId), function()
			local bot = share_accept_bot:peek()
			if bot ~= "" then
				share_track(SharedBotsStore.link(item.id, bot), function()
					share_accept_busy:set(false)
				end, function()
					share_accept_busy:set(false)
				end)
			else
				share_accept_busy:set(false)
			end
		end, function(err: any)
			share_accept_busy:set(false)
			share_error:set(share_error_text(err))
		end)
	end

	local function decline_pending()
		local item = pending:get()
		if item ~= nil then
			share_declined:set_key(item.id, true)
		end
	end

	local function summary(): Node?
		local current = doc:get()
		if current == nil then
			return nil
		end
		return ui.row {
			id = "bot-dashboard-sharing-summary",
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = PAD,
			pb = "$space.1",
			ds.Dot { tone = if current.replica then "info" else "success" },
			ui.text {
				locale.t("bot_dashboard.sharing.shared"),
				text_size = SUB,
				color = "$text.secondary",
			},
			ds.Badge {
				function(): string
					local d = doc:get()
					return tostring(SharedBotsStore.active_count(d))
				end,
				size = "sm",
				tone = "neutral",
				tabular = true,
			},
			ui.show(function(): boolean
				local d = doc:get()
				return d ~= nil and d.shareMessages == true
			end, ds.Badge {
				locale.t("bot_dashboard.sharing.messages"),
				size = "sm",
				tone = "neutral",
			}),
			ui.show(function(): boolean
				local d = doc:get()
				return d ~= nil and d.shareMemory == true
			end, ds.Badge {
				locale.t("bot_dashboard.sharing.memory"),
				size = "sm",
				tone = "neutral",
			}),
		}
	end

	local function pending_card(): Node?
		local item = pending:get()
		if item == nil then
			return nil
		end
		local membership = item.localMembership or {}
		local owner = SharedBotsStore.short_user_id(membership.ownerUserId)
			or tostring(membership.ownerDeviceId or "")
		return ui.row {
			id = "bot-dashboard-sharing-pending",
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = PAD,
			pb = "$space.1",
			ds.Dot { tone = "accent" },
			ui.text {
				owner,
				id = "bot-dashboard-sharing-owner",
				text_size = SUB,
				font = "$font.mono",
				color = "$text.secondary",
			},
			ds.Select {
				value = share_accept_bot,
				size = "sm",
				w = 150,
				name = locale.s("bot_dashboard.sharing.local_bot"),
				options = function()
					local options = {
						{ value = "", label = locale.s("bot_dashboard.sharing.no_bot") },
					}
					for _, b in sessions.bots:get() do
						table.insert(options, { value = b.id, label = b.name })
					end
					return options
				end,
			},
			ds.Button {
				locale.t("bot_dashboard.sharing.accept"),
				id = "shared-bot-accept",
				tone = "primary",
				size = "xs",
				busy = share_accept_busy,
				on_click = accept_pending,
			},
			ds.Button {
				locale.t("bot_dashboard.sharing.decline"),
				id = "shared-bot-decline",
				tone = "ghost",
				size = "xs",
				on_click = decline_pending,
			},
		}
	end

	local create_dialog = ds.Dialog {
		open = share_create_open,
		size = "sm",
		title = locale.t("bot_dashboard.sharing.create_title"),
		body = locale.t("bot_dashboard.sharing.create_body"),
		cancel = locale.t("bot_dashboard.sharing.cancel"),
		confirm = {
			label = locale.t("bot_dashboard.sharing.create"),
			keep_open = true,
			busy = function(): boolean
				return share_busy:get()
			end,
			on_click = create_shared,
		},
		ui.column {
			id = "shared-bot-create-body",
			w_full = true,
			gap = "$space.2",
			share_toggle_row("shared-bot-create-messages", locale.t("bot_dashboard.sharing.messages"), share_messages_on),
			share_toggle_row("shared-bot-create-memory", locale.t("bot_dashboard.sharing.memory"), share_memory_on),
			ui.show(function(): boolean
				return share_error:get() ~= ""
			end, ui.text {
				id = "shared-bot-share-error",
				share_error,
				text_size = SUB,
				color = "$danger",
			}),
		},
	}

	local paired_devices = ui.computed(function(): { sessions.Device }
		local out: { sessions.Device } = {}
		for _, d in sessions.devices:get() or {} do
			if not d.here and not d.cloud then
				table.insert(out, d)
			end
		end
		return out
	end)

	local invite_dialog = ds.Dialog {
		open = share_invite_open,
		size = "sm",
		title = locale.t("bot_dashboard.sharing.invite_title"),
		cancel = locale.t("bot_dashboard.sharing.close"),
		ui.column {
			id = "shared-bot-invite-body",
			w_full = true,
			gap = "$space.1",
			ui.show(function(): boolean
				return share_error:get() ~= ""
			end, ui.text {
				id = "shared-bot-invite-error",
				share_error,
				text_size = SUB,
				color = "$danger",
			}),
			ui.show(function(): boolean
				return #paired_devices:get() == 0
			end, ui.text {
				locale.t("bot_dashboard.sharing.no_devices"),
				text_size = SUB,
				color = "$text.tertiary",
			}),
			ui.each(paired_devices, function(d: sessions.Device): Node
				local function state(): string?
					local current = doc:get()
					for _, member in SharedBotsStore.members(current) do
						if member.memberId == d.id or member.peerDeviceId == d.id then
							return member.state
						end
					end
					return nil
				end
				return ui.row {
					id = `shared-bot-invite-row-{d.id}`,
					w_full = true,
					items = "center",
					gap = "$space.2",
					ds.Dot { tone = if d.online then "success" else "neutral" },
					ui.text {
						d.name,
						grow = 1,
						min_w = 0,
						truncate = true,
						text_size = "$font.size.sm",
						color = "$text.primary",
					},
					ds.Button {
						function()
							local s = state()
							if s == "active" or s == "invited" then
								return locale.s(if s == "active" then "bot_dashboard.sharing.shared" else "bot_dashboard.sharing.invited")
							end
							return locale.s("bot_dashboard.sharing.invite")
						end,
						id = `shared-bot-invite-{d.id}`,
						tone = "secondary",
						size = "xs",
						disabled = function(): boolean
							return state() == "active" or state() == "invited" or share_inviting:get() ~= ""
						end,
						busy = function(): boolean
							return share_inviting:get() == d.id
						end,
						on_click = function()
							invite_device(d.id)
						end,
					},
				}
			end),
		},
	}

	return ui.column {
		w_full = true,
		ui.presence(function(): string
			return if doc:get() == nil then "none" else "shared"
		end, function(kind: string): Node
			if kind == "shared" then
				return summary() or ui.div {}
			end
			return ui.div {}
		end, { w_full = true }),
		ui.presence(function(): string
			return if pending:get() == nil then "none" else "pending"
		end, function(kind: string): Node
			if kind == "pending" then
				return pending_card() or ui.div {}
			end
			return ui.div {}
		end, { w_full = true }),
		create_dialog,
		invite_dialog,
	}
end

local function header(id: string): Node
	local function in_settings(): boolean
		return dashboard.of(id) == dashboard.SETTINGS
	end
	local function row(): sessions.Bot?
		return sections.live_bot(id)
	end
	return ui.column {
		id = "bot-dashboard-header",
		w_full = true,
		ui.row {
			id = "bot-dashboard-head",
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = PAD,
			pt = "$space.2",
			pb = "$space.1",
			ds.Avatar {
				seed = id,
				size = 32,
				label = function(): string
					local b = row()
					return if b then b.name else ""
				end,
			},
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.text {
					function(): string
						local b = row()
						return if b then b.name else ""
					end,
					w_full = true,
					truncate = true,
					text_size = "$font.size.lg",
					weight = "$font.weight.semibold",
					color = "$text.primary",
				},
				ui.text {
					function(): string
						local b = row()
						if b == nil then
							return ""
						end
						local parts = { `@{b.handle}` }
						for _, d in sessions.devices:get() do
							if d.id == b.device then
								table.insert(parts, d.name)
							end
						end
						return table.concat(parts, " · ")
					end,
					w_full = true,
					truncate = true,
					text_size = SUB,
					color = "$text.tertiary",
				},
			},
			-- (The default Dashboard's layout is editable in place; a bot's own
			-- dashboard.luau is not this surface, so the button hides itself there.)
			Widgets.EditButton { bot = id },
			-- Persistent top-right Invite control: creating sharing or inviting a
			-- paired device starts here, never only from a removable widget.
			ds.Button {
				locale.t("bot_dashboard.sharing.invite"),
				id = "bot-dashboard-invite",
				tone = "secondary",
				size = "sm",
				on_click = function()
					share_error:set("")
					local current = SharedBotsStore.for_bot(id)
					if current ~= nil and share_owned(current) then
						share_invite_open:set(true)
					elseif current ~= nil and not current.replica and current.localMembership ~= nil
						and current.localMembership.memberId == current.ownerMemberId
					then
						share_invite_open:set(true)
					else
						share_messages_on:set(true)
						share_memory_on:set(true)
						share_create_open:set(true)
					end
				end,
			},
			-- (`+` above is the only way a chat is opened from here: since issue
			-- #425's Phase 3 there is no main conversation to link to, and the
			-- bot's own chats are the list below — every one the person talks to it
			-- in, with no "main" among them.)
			IconButton {
				id = "bot-dashboard-gear",
				icon = "settings",
				label = locale.s("panel.bot_info.gear"),
				size = "sm",
				tone = "quiet",
				lit = in_settings,
				on_click = function()
					dashboard.show(id, if in_settings() then dashboard.HOME else dashboard.SETTINGS)
				end,
			},
		},
		sharing_area(id),
	}
end

-- One more conversation of the bot, then open it: the sidebar's own `+`
-- (issue #180), through the one rule both of them keep — a chat with nothing
-- said in it yet is opened rather than making a second (issue #212), so
-- pressing either `+` twice in a row makes one chat, not two.
local new_chat_making: { [string]: boolean } = {}
local function new_chat(bot: string)
	if new_chat_making[bot] then
		return
	end
	local b = sections.live_bot(bot)
	local empty = sections.empty_chat(b)
	if empty then
		open_chat(empty.id)
		return
	end
	new_chat_making[bot] = true
	local function done()
		new_chat_making[bot] = nil
	end
	sessions.new_bot_chat(bot):after(function(chat: any)
		done()
		if type(chat) == "string" and chat ~= "" then
			open_chat(chat)
		end
	end, done)
end

-- The home: the bot's dashboard as a responsive widget grid (issue #678):
-- overview KPIs, the task Kanban and the automation summary. The layout is
-- the person's, editable in place and saved per bot on this device.
local function default_home(id: string): Node
	return ui.column {
		id = "bot-dashboard-home",
		w_full = true,
		gap = GAP,
		Widgets.Grid {
			bot = id,
			opening_chat = function(chat: string, _title: string)
				open_chat(chat)
			end,
			opening_task = function(task: string)
				dashboard.show(id, dashboard.task(task))
			end,
			new_chat = function()
				new_chat(id)
			end,
		},
	}
end

-- The bot's own data, as a page reads it (issue #425, Phase 2): plain tables
-- of what the Dashboard already lists — its profile, its chats, the threads it
-- started, its tasks and its automations. Read from the stores on every render
-- (a function the page's component calls as they move), and handed over as
-- data: a page cannot write any of it back.
local function page_data(id: string): any
	local b = sections.live_bot(id)
	if b == nil then
		return { bot = { id = id }, chats = {}, threads = {}, tasks = {}, automations = {} }
	end
	local chats: { any } = {}
	for _, c in sections.visible_chats_of(b) do
		table.insert(chats, {
			id = c.id,
			title = c.title or "",
			unread = c.unread or 0,
			updated = c.updated or 0,
		})
	end
	local threads: { any } = {}
	for _, t in sections.threads_of_bot(b) do
		table.insert(threads, {
			id = t.chat or t.id,
			title = t.title or "",
			status = t.status or "",
			bot = b.id,
			updated = t.updated or 0,
		})
	end
	local tasks: { any } = {}
	for _, t in sections.tasks_of_bot(b) do
		local row: any = {
			id = t.id,
			title = t.title or "",
			status = t.status or "",
			open = t.open == true,
			updated = t.updated or 0,
		}
		if t.stage and t.stage ~= "" then
			row.stage = t.stage
		end
		local criteria: { string } = {}
		for _, line in t.criteria or {} do
			table.insert(criteria, line)
		end
		row.criteria = criteria
		table.insert(tasks, row)
	end
	local automations: { any } = {}
	for _, a in require("@account/automations").of(b.id) do
		table.insert(automations, {
			id = a.id,
			name = a.name or "",
			trigger = a.trigger or "",
			status = a.status or "",
			paused = a.paused == true,
			next = a.next or 0,
			lastStatus = a.lastStatus,
			lastAt = a.lastAt or 0,
		})
	end
	local projects: { any } = {}
	for _, p in b.projects or {} do
		table.insert(projects, { id = p.spaceId, role = p.role or "" })
	end
	return {
		bot = {
			id = b.id,
			name = b.name,
			handle = b.handle,
			device = b.device,
			here = b.here,
			conversation = b.conversation,
			projects = projects,
		},
		chats = chats,
		threads = threads,
		tasks = tasks,
		automations = automations,
	}
end

-- The home: the bot's own Dashboard script when it has one (`dashboard.luau`,
-- issue #425 Phase 2), and the default one above otherwise. A missing or
-- broken script falls back to the default, and a broken one is explained by
-- the page's own notice.
local function home(id: string): Node
	local device = function(): string?
		local b = sections.live_bot(id)
		return if b then b.device else nil
	end
	return require("@app/screens/bot/page") {
		bot = id,
		data = function(): any
			return page_data(id)
		end,
		device = device,
		acting = function(what: string, target: string?)
			if what == "chat" and target then
				open_chat(target)
			elseif what == "new-chat" then
				new_chat(id)
			elseif what == "task" and target then
				dashboard.show(id, dashboard.task(target))
			elseif what == "settings" then
				dashboard.show(id, dashboard.SETTINGS)
			elseif what == "home" then
				dashboard.show(id, dashboard.HOME)
			end
		end,
		fallback = function(): Node
			return default_home(id)
		end,
	}
end

-- One task's detail, on the Dashboard's page: the pane's own card, read
-- from the bot's tasks, with the way back to them above it.
local function task_view(id: string, task_id: string): Node
	local found = ui.computed(function(): any
		for _, t in sections.tasks_of_bot(sections.live_bot(id)) do
			if t.id == task_id then
				return t
			end
		end
		return nil
	end)
	local now = found:get()
	local rows: { Node } = {
		back_row(
			"bot-dashboard-task-back",
			"bot-dashboard-task-back-icon",
			"bot-dashboard-task-back-label",
			locale.s("panel.bot_info.tasks"),
			locale.s("panel.bot_info.task.back"),
			dashboard.HOME,
			id
		),
	}
	if now == nil then
		table.insert(rows, sections.card("bot-dashboard-task-card", {
			sections.padded(sections.nothing("bot-dashboard-task-gone", locale.s("panel.bot_info.task.gone"))),
		}))
		return ui.column { id = "bot-dashboard-task", w_full = true, gap = GAP, table.unpack(rows) }
	end
	local meta: { Node } = {}
	local function field(label: string, value: string): Node
		return ui.column {
			w_full = true,
			gap = "$zeron.space.hair",
			py = ui.raw(6, "a field stands a little taller than the rows around it"),
			ui.text { label, w_full = true, text_size = SUB, color = "$text.tertiary" },
			ui.text { value, w_full = true, wrap = true, text_size = "$font.size.sm", color = "$text.primary" },
		}
	end
	if now.workflow ~= nil and now.workflow ~= "" then
		table.insert(meta, field(locale.s("panel.bot_info.task.workflow"), now.workflow))
	end
	if now.stage ~= nil and now.stage ~= "" then
		table.insert(meta, field(locale.s("panel.bot_info.task.stage"), now.stage))
	end
	table.insert(meta, field(locale.s("panel.bot_info.task.started"), sections.at_word(now.created) or ""))
	table.insert(meta, field(locale.s("panel.bot_info.task.moved"), sections.at_word(now.updated) or ""))
	local criteria: { Node } = {}
	for i, line in now.criteria or {} do
		table.insert(criteria, ui.row {
			w_full = true,
			gap = "$zeron.space.tight",
			items = "start",
			py = ui.raw(2, "a line of the list"),
			ui.text { `{i}.`, shrink = 0, text_size = SUB, color = "$text.tertiary", tabular = true },
			ui.text { line, grow = 1, min_w = 0, wrap = true, text_size = SUB, color = "$text.primary" },
		})
	end
	local threads: { Node } = {}
	for _, t in sections.threads_of(now) do
		table.insert(threads, sections.thread_row("bot-dashboard-task", t, function(child: string)
			open_chat(child)
		end))
	end
	table.insert(rows, sections.card("bot-dashboard-task-card", {
		ui.column {
			w_full = true,
			px = PAD,
			py = "$space.2",
			gap = "$space.1",
			ui.text {
				now.title,
				w_full = true,
				wrap = true,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
		},
		sections.rule(),
		ui.column { w_full = true, px = PAD, table.unpack(meta) },
		sections.rule(),
		sections.heading("bot-dashboard-task-criteria", locale.s("panel.bot_info.task.criteria"), function(): string
			return tostring(#criteria)
		end),
		ui.show(function(): boolean
			return #criteria == 0
		end, sections.padded(sections.nothing("bot-dashboard-task-criteria-none", locale.s("panel.bot_info.task.criteria_none")))),
		ui.column { w_full = true, px = PAD, pb = "$space.2", table.unpack(criteria) },
		sections.rule(),
		sections.heading("bot-dashboard-task-threads", locale.s("panel.bot_info.task.threads"), function(): string
			return tostring(#threads)
		end),
		ui.show(function(): boolean
			return #threads == 0
		end, sections.padded(sections.nothing("bot-dashboard-task-threads-none", locale.s("panel.bot_info.task.threads_none")))),
		ui.column { w_full = true, table.unpack(threads) },
	}))
	return ui.column { id = "bot-dashboard-task", w_full = true, gap = GAP, table.unpack(rows) }
end

return function(props: Props): Node
	local id = props.bot
	-- (The row comes a moment after the page on a relaunch onto a saved
	-- `/bot/:id`: `WatchBots` streams the bots after the route is read. The
	-- page is made once the row is there — `ui.presence` on whether it is —
	-- and everything in it reads the row itself from then on, so a rename
	-- lands in the head without the page being made again — issue #425.)
	local found = ui.computed(function(): boolean
		return sections.live_bot(id) ~= nil
	end)
	local function missing(): Node
		return ui.column {
			id = "bot-dashboard",
			w_full = true,
			h_full = true,
			pt = ui.raw(44, "under the title bar's strip"),
			px = "$space.5",
			py = "$space.4",
			ds.EmptyState {
				icon = "users-group-rounded",
				size = "sm",
				fill = true,
				title = locale.t("bot_dashboard.missing"),
				body = locale.t("bot_dashboard.missing_body"),
			},
		}
	end
	-- (Which view the Dashboard shows is the store's, followed: a click on its
	-- gear or one of its tasks turns it where it stands — issue #425.)
	local function which(): string
		return dashboard.of(id)
	end
	local function content(now: string): Node
		local task_id = dashboard.task_id(now)
		if task_id then
			return task_view(id, task_id)
		end
		if now == dashboard.SETTINGS then
			local b = sections.live_bot(id)
			return ui.column {
				id = "bot-dashboard-settings-view",
				w_full = true,
				gap = GAP,
				back_row(
					"bot-dashboard-back",
					"bot-dashboard-back-icon",
					"bot-dashboard-back-label",
					locale.s("panel.bot_info.settings"),
					locale.s("panel.bot_info.back"),
					dashboard.HOME,
					id
				),
				if b then BotInfo.Settings { bot = b } else nil,
			}
		end
		return home(id)
	end
	local function page(): Node
		return ui.column {
			id = "bot-dashboard",
			class = "bot-dashboard",
			w_full = true,
			h_full = true,
			-- (Under the title bar's strip, as every page is: the Dashboard is
			-- a page of its own, not a chat's.)
			pt = ui.raw(44, "under the title bar's strip"),
			ui.column {
				id = "bot-dashboard-page",
				w_full = true,
				h_full = true,
				gap = "$space.2",
				bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
				overflow = "hidden",
				header(id),
				ui.scroll {
					id = "bot-dashboard-body",
					w_full = true,
					grow = 1,
					min_h = 0,
					fade = { 8, 8 },
					fade_overflow = true,
					ui.column {
						w_full = true,
						gap = GAP,
						px = "$space.3",
						pb = "$space.4",
						ui.presence(which, content, { w_full = true }),
					},
				},
			},
		}
	end
	return ui.presence(function(): string
		return if found:get() then "bot" else "waiting"
	end, function(shown: string): Node
		if shown == "bot" then
			return page()
		end
		return missing()
	end, { w_full = true, h_full = true })
end

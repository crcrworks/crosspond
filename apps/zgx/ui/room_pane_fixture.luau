-- The right panel on a room (issue #917): a room with explicit participants,
-- its participants card (invite, leave, kick, open a bot), and its work card
-- (a task and a running thread).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local threads = require("@account/bot_threads")
local tasks = require("@account/tasks")
local Panel = require("@app/screens/panel")

local at = os.time()
local calls = ui.state("test_room_pane_calls", "")
local function note(text: string)
	local said = calls:peek()
	calls:set(if said == "" then text else `{said},{text}`)
end

local function suggested(name: string, changed: { [string]: any }): any
	return {
		after = function(_, ok: (any) -> (), fail: ((any) -> ())?)
			ui.after(0, function()
				if changed.refused then
					if fail then
						fail(changed.refused)
					end
				elseif ok then
					ok(nil)
				end
			end)
		end,
	}
end

local function update_room(chat: string, edit: (any) -> ()): boolean
	local now = sessions.now:peek()
	local chats = {}
	local found = false
	for _, c in now.chats do
		local row = table.clone(c)
		if row.id == chat then
			found = true
			edit(row)
		end
		table.insert(chats, row)
	end
	if found then
		sessions.now:set_key({ "chats" }, chats)
	end
	return found
end

local function bot_name(id: string): string
	for _, b in sessions.now:peek().bots do
		if b.id == id then
			return b.name
		end
	end
	return id
end

ui.actions {
	["sessions.invite_participant"] = function(arg: any): any
		local chat = if type(arg) == "table" and type(arg.chat) == "string" then arg.chat else ""
		local bot = if type(arg) == "table" and type(arg.bot) == "string" then arg.bot else ""
		note(`invite:{chat}:{bot}`)
		update_room(chat, function(c)
			local list = {}
			for _, p in type(c.participants) == "table" and c.participants or {} do
				table.insert(list, table.clone(p))
			end
			local seen = false
			for _, p in list do
				if p.bot == bot then
					p.status = "invited"
					p.name = bot_name(bot)
					seen = true
				end
			end
			if not seen then
				table.insert(list, { bot = bot, name = bot_name(bot), status = "invited" })
			end
			c.participants = list
		end)
		return suggested("invite", {})
	end,
	["sessions.leave_room"] = function(arg: any): any
		local chat = if type(arg) == "table" and type(arg.chat) == "string" then arg.chat else ""
		local bot = if type(arg) == "table" and type(arg.bot) == "string" then arg.bot else ""
		note(`leave:{chat}:{bot}`)
		update_room(chat, function(c)
			local list = {}
			for _, p in c.participants or {} do
				local row = table.clone(p)
				if row.bot == bot then
					row.status = "left"
				end
				table.insert(list, row)
			end
			c.participants = list
		end)
		return suggested("leave", {})
	end,
	["sessions.kick_participant"] = function(arg: any): any
		local chat = if type(arg) == "table" and type(arg.chat) == "string" then arg.chat else ""
		local bot = if type(arg) == "table" and type(arg.bot) == "string" then arg.bot else ""
		note(`kick:{chat}:{bot}`)
		update_room(chat, function(c)
			local list = {}
			for _, p in c.participants or {} do
				local row = table.clone(p)
				if row.bot == bot then
					row.status = "kicked"
				end
				table.insert(list, row)
			end
			c.participants = list
		end)
		return suggested("kick", {})
	end,
}

threads.seed("r1", {
	{ id = "rt1", bot = "sora", chat = "r1-thread", parent = "r1", turn = "t1", title = "Draft the room panel", brief = "Build it", device = "mac", status = "running", created = at - 600, updated = at - 30, settled = 0 },
})
tasks.seed("r1", {
	{ id = "rk1", bot = "sora", chat = "r1", title = "Review the invite flow", status = "inProgress", open = true, criteria = {}, threads = {}, created = at - 400, updated = at - 100, closed = 0 },
})

local room_id = ui.state("test_room_id", "r1")
-- (A room made by New chat, with no bot participants: issue #917 follow-up.)
ui.command {
	id = "fixture.empty_room",
	title = "Fixture: a bot-less room made by New chat",
	run = function()
		local now = sessions.now:peek()
		local chats = {}
		for _, c in now.chats or {} do
			if c.id ~= "r0" then
				table.insert(chats, table.clone(c))
			end
		end
		table.insert(chats, 1, {
			id = "r0",
			title = "New chat",
			project = "atlas",
			device = "mac",
			updated = at,
			created = at,
			agent = "claude",
			participants = {},
		})
		sessions.now:set_key({ "chats" }, chats)
		room_id:set("r0")
	end,
}

sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "sora", name = "Sora", handle = "sora", description = "Plans releases and keeps the docs honest.", device = "mac", here = true, conversation = "room-sora", backend = { harness = "claude-code", model = "opus-4.5" } },
		{ id = "umi", name = "Umi", handle = "umi", description = "Reads the wiki and turns notes into tasks.", device = "mac", here = true, backend = { harness = "claude-code", model = "sonnet-5" } },
		{ id = "wiki", name = "Wiki", handle = "wiki", description = "Keeps the reference pages in order.", device = "mac", here = true },
	},
	devices = { { id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true } },
	projects = { { id = "atlas", name = "Atlas", device = "mac", path = "/work/atlas", git = true } },
	chats = {
		{
			id = "r1",
			title = "Design review",
			project = "atlas",
			device = "mac",
			updated = at,
			created = at - 3600,
			status = "input",
			unread = 2,
			participants = {
				{ bot = "sora", name = "Sora", status = "member" },
				{ bot = "umi", name = "Umi", status = "invited" },
			},
		},
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}) :: any)

return ui.column {
	w_full = true,
	h_full = true,
	pt = ui.raw(38, "the title bar's strip, which this fixture has no shell for"),
	ui.presence(function(): string
		return room_id:get()
	end, function(id: string): Node
		return Panel.Panel {
			visible = function(): boolean
				return true
			end,
			session = { id = id, device = "mac", title = if id == "r0" then "New chat" else "Design review", project = "atlas" },
			project = { id = "atlas", path = "/work/atlas", name = "Atlas" },
			w = function(): number?
				return nil
			end,
			on_last_closed = function() end,
			h_full = true,
		}
	end, { w_full = true, grow = 1, min_h = 0 }),
	ds.toast.Host {},
}

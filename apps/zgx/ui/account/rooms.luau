--!strict
-- Rooms (issue #917): every top-level chat is a room with one shared
-- transcript, the person implicitly in it and the bots taking part through
-- `Chat.participants`. This module is the one place the desktop reads those
-- rows, including a legacy bot-owned chat (no explicit participants yet) as
-- its one member, and the writes that invite, leave and kick.

local sessions = require("@account/sessions")

local M = {}

export type Participant = {
	bot: string,
	name: string,
	status: string,
	invited_by: string?,
	left_reason: string?,
}

export type Room = {
	chat: sessions.Chat,
	archived: boolean,
	participants: { Participant },
	active: { Participant },
}

local function non_empty(value: any): string?
	if type(value) == "string" and value ~= "" then
		return value
	end
	return nil
end

-- A bot's display name, as the profession knows it now; the participant row's
-- invitation-time name is used when the bot has since left the profile.
function M.bot_name(id: string, fallback: string?): string
	for _, b in sessions.now:get().bots or {} do
		if b.id == id and type(b.name) == "string" and b.name ~= "" then
			return b.name
		end
	end
	for _, b in sessions.now:get().archived_bots or {} do
		if b.id == id and type(b.name) == "string" and b.name ~= "" then
			return b.name
		end
	end
	return if fallback and fallback ~= "" then fallback else id
end

function M.bot(id: string?): sessions.Bot?
	if id == nil or id == "" then
		return nil
	end
	local now = sessions.now:get()
	for _, b in now.bots or {} do
		if b.id == id then
			return b
		end
	end
	for _, b in now.archived_bots or {} do
		if b.id == id then
			return b
		end
	end
	return nil
end

-- A room's participants: explicit rows when it has them; otherwise a legacy
-- bot-owned chat reads as its bot being a member from the start.
function M.participants(c: sessions.Chat?): { Participant }
	if c == nil then
		return {}
	end
	local raw: any = (c :: any).participants
	local out: { Participant } = {}
	if type(raw) == "table" and #raw > 0 then
		for _, p in raw do
			if type(p) == "table" then
				local bot = non_empty(p.bot) or non_empty(p.botId) or non_empty(p.bot_id)
				if bot then
					local status = non_empty(p.status) or "member"
					table.insert(out, {
						bot = bot,
						name = non_empty(p.name) or M.bot_name(bot),
						status = status,
						invited_by = non_empty(p.invited_by) or non_empty(p.invitedBy),
						left_reason = non_empty(p.left_reason) or non_empty(p.leftReason),
					})
				end
			end
		end
	end
	if #out > 0 then
		return out
	end
	local legacy = non_empty((c :: any).bot)
	if legacy then
		table.insert(out, {
			bot = legacy,
			name = M.bot_name(legacy, (c :: any).bot_name),
			status = "member",
		})
	end
	return out
end

function M.active(c: sessions.Chat?): { Participant }
	local out: { Participant } = {}
	for _, p in M.participants(c) do
		if p.status == "invited" or p.status == "member" then
			table.insert(out, p)
		end
	end
	return out
end

function M.is_explicit(c: sessions.Chat?): boolean
	local raw: any = if c then (c :: any).participants else nil
	return type(raw) == "table" and #raw > 0
end

-- Whether `c` is a top-level room (not a side chat or a thread).
function M.is_room(c: sessions.Chat): boolean
	local anyc: any = c
	return anyc.parent == nil and anyc.bot_kind ~= "thread" and anyc.child_kind == nil
end

-- Every room `bot_id` is an active participant of, archived ones included,
-- most recently moved first.
function M.of_bot(bot_id: string): { Room }
	local now = sessions.now:get()
	local out: { Room } = {}
	local seen: { [string]: boolean } = {}
	-- A bot row with a device only takes part in rooms on that device (the
	-- Settings bot's shape: one id on every device, each its own rooms). A
	-- legacy row with no device keeps the unscoped read (issue #618).
	local bot_device: string? = nil
	for _, b in now.bots or {} do
		if b.id == bot_id then
			bot_device = if b.device ~= "" then b.device else nil
		end
	end
	if bot_device == nil then
		for _, b in now.archived_bots or {} do
			if b.id == bot_id then
				bot_device = if b.device ~= "" then b.device else nil
			end
		end
	end
	local function add(c: sessions.Chat, archived: boolean)
		if seen[c.id] or not M.is_room(c) then
			return
		end
		if bot_device ~= nil and c.device ~= nil and c.device ~= "" and c.device ~= bot_device then
			return
		end
		local active = M.active(c)
		local found = false
		for _, p in active do
			if p.bot == bot_id then
				found = true
				break
			end
		end
		if not found then
			return
		end
		seen[c.id] = true
		table.insert(out, {
			chat = c,
			archived = archived,
			participants = M.participants(c),
			active = active,
		})
	end
	for _, c in now.chats or {} do
		add(c, false)
	end
	for _, c in now.archived or {} do
		add(c, true)
	end
	table.sort(out, function(a: Room, b: Room): boolean
		local au = a.chat.updated or a.chat.created or 0
		local bu = b.chat.updated or b.chat.created or 0
		if au ~= bu then
			return au > bu
		end
		return a.chat.id < b.chat.id
	end)
	return out
end

-- Invite a bot into a room (the person, or a bot acting in the room). The
-- engine lands the participant row on the chat, which WatchChats publishes.
function M.invite(chat: string, bot: string): any
	return ui.call("sessions.invite_participant", { chat = chat, bot = bot })
end

function M.leave(chat: string, bot: string): any
	return ui.call("sessions.leave_room", { chat = chat, bot = bot })
end

function M.kick(chat: string, bot: string): any
	return ui.call("sessions.kick_participant", { chat = chat, bot = bot })
end

return M

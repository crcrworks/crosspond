-- Shared Bot v1 (PR 4): the local Shared Bot documents the Dashboard's
-- `shared_members` widget shows, as the engine's `WatchSharedBots` stream
-- publishes them (src/shared_bots.rs, crates/engine/src/rpc/shared_bots.rs).
--
--   shared_bots.now                  the host's snapshot: `{ state, sharedBots }`
--   shared_bots.for_bot(bot)         the Shared Bot document linked to this
--                                    device's local bot (via SharedBotLink),
--                                    or nil when the bot has none
--   shared_bots.get(id)              one document by shared bot id
--   shared_bots.members(doc, state?) the member rows, optionally filtered to
--                                    one state (`active`, `invited`, `revoked`)
--   shared_bots.active_count(doc)    how many members are `active` (revoked
--                                    and invited rows are never counted)
--   shared_bots.owner(doc)           the owner member row
--   shared_bots.profile(doc, id)     a member's shared profile, or nil
--   shared_bots.devices(doc, id?)    the member device rows, one legacy row
--                                    per v1 member when the document has none
--   shared_bots.can_revoke_device(doc, device)  owner device only, never the
--                                    authoritative owner device
--   shared_bots.revoke_device(id, member, device)  stop shared RPC for one
--                                    device (not a direct-pairing revoke)
--   shared_bots.rows(doc, state?)    member rows joined with their profile, in
--                                    the widget's order (`active` by default):
--                                    owner first, then by display name
--   shared_bots.stale(doc, row)      whether a row is old information: its
--                                    peer device is offline or its profile has
--                                    not been updated for a week
--   shared_bots.seed(list)           what a fixture is given, until the host's
--                                    first snapshot arrives
--   shared_bots.time(value)          an RFC3339 timestamp (or epoch seconds /
--                                    milliseconds) as epoch seconds, nil when
--                                    it is not a time
--
-- A member row is `{ sharedBotId, memberId, peerDeviceId, role, state,
-- joinedAt?, revokedAt? }`; a profile is `{ memberId, displayName?, model?,
-- harness?, reasoning?, updatedAt }`. A joined row carries only fields that
-- belong to the shared boundary: never API keys, account names, provider
-- config, or local paths.

local sessions = require("@account/sessions")
local host = require("@app/screens/settings/host")

local M = {}

export type Member = {
	sharedBotId: string,
	memberId: string,
	peerDeviceId: string,
	userId: string?,
	role: string,
	state: string,
	joinedAt: string?,
	revokedAt: string?,
}

export type MemberDevice = {
	sharedBotId: string,
	memberId: string,
	userId: string?,
	deviceId: string,
	devicePublicKey: string?,
	state: string,
	grantId: string?,
	linkedAt: string?,
	revokedAt: string?,
	approvedByDeviceId: string?,
	legacy: boolean?,
}

export type Profile = {
	memberId: string,
	displayName: string?,
	model: string?,
	harness: string?,
	reasoning: string?,
	updatedAt: string?,
}

export type Link = {
	sharedBotId: string,
	localBotId: string,
	followedAt: string?,
}

export type Membership = {
	sharedBotId: string,
	ownerDeviceId: string,
	memberId: string,
	state: string,
	deviceId: string?,
	userId: string?,
	ownerUserId: string?,
	ownerDevicePublicKey: string?,
	ownerDeviceGrant: any,
	syncSource: string?,
	syncPeerDeviceId: string?,
	lastVerifiedEpoch: number?,
	lastVerifiedGeneration: number?,
	lastVerifiedAt: string?,
}

export type Message = {
	id: string,
	seq: number,
	roomId: string,
	authorMemberId: string,
	authorDeviceId: string,
	kind: string,
	text: string,
	replyTo: string?,
	createdAt: string,
}

export type OutboxItem = {
	idempotencyKey: string,
	sharedBotId: string,
	roomId: string?,
	kind: string,
	payload: { roomId: string, kind: string, text: string, replyTo: string? },
	state: string,
}

export type SharedMemoryEntry = {
	key: string,
	body: string,
	revision: number,
	updatedAt: string?,
}

export type SharedMemoryRevision = {
	key: string,
	body: string,
	revision: number,
	updatedAt: string?,
}

export type SharedMemoryProposal = {
	id: string,
	key: string,
	body: string,
	baseRevision: number?,
	note: string?,
	authorMemberId: string,
	authorDeviceId: string,
	state: string,
	createdAt: string?,
	resolvedAt: string?,
	resolvedByDeviceId: string?,
	acceptedRevision: number?,
	editedByOwner: boolean?,
}

export type SharedRoom = {
	id: string,
	sharedBotId: string?,
	title: string?,
	createdAt: string?,
	updatedAt: string?,
	archivedAt: string?,
}

export type SharedBot = {
	id: string,
	title: string,
	ownerMemberId: string,
	ownerDeviceId: string?,
	status: string?,
	shareMessages: boolean?,
	shareMemory: boolean?,
	members: { Member }?,
	devices: { MemberDevice }?,
	rooms: { SharedRoom }?,
	profiles: { Profile }?,
	links: { Link }?,
	messages: { Message }?,
	outbox: { OutboxItem }?,
	memoryEntries: { SharedMemoryEntry }?,
	memoryRevisions: { SharedMemoryRevision }?,
	memoryProposals: { SharedMemoryProposal }?,
	localMembership: Membership?,
	replica: boolean?,
}

export type Now = { state: string, sharedBots: { SharedBot } }

export type SyncState = {
	shown: boolean,
	replica: boolean,
	-- "owner" or "peer" when the last verified copy came from that source.
	source: string?,
	peerDeviceId: string?,
	peerDeviceName: string?,
	epoch: number?,
	generation: number?,
	verifiedAt: number?,
	stale: boolean,
}

export type Row = {
	member: Member,
	memberId: string,
	role: string,
	state: string,
	owner: boolean,
	displayName: string,
	model: string?,
	harness: string?,
	reasoning: string?,
	updatedAt: number?,
	-- True when the profile has not been reported by that member yet.
	reported: boolean,
	-- True when the row is known to be old: offline peer or stale profile.
	stale: boolean,
	offline: boolean,
}

M.now = ui.shared("shared_bots", { state = "loading", sharedBots = {} } :: Now)

M.state = ui.computed(function(): string
	return M.now:get().state
end)

M.bots = ui.computed(function(): { SharedBot }
	return M.now:get().sharedBots or {}
end)

-- Days from the civil calendar date to 1970-01-01, independent of the host's
-- local timezone (`os.time` on a table is local time, so an RFC3339 `Z` time
-- cannot go through it).
local function days_from_civil(year: number, month: number, day: number): number
	local y = if month <= 2 then year - 1 else year
	local era = math.floor((if y >= 0 then y else y - 399) / 400)
	local yoe = y - era * 400
	local mp = month + (if month > 2 then -3 else 9)
	local doy = math.floor((153 * mp + 2) / 5) + day - 1
	local doe = yoe * 365 + math.floor(yoe / 4) - math.floor(yoe / 100) + doy
	return era * 146097 + doe - 719468
end

-- An RFC3339 timestamp (or epoch seconds / milliseconds) as epoch seconds.
function M.time(value: any): number?
	if type(value) == "number" then
		if value <= 0 or value ~= value then
			return nil
		end
		return if value > 1_000_000_000_000 then value / 1000 else value
	end
	if type(value) ~= "string" then
		return nil
	end
	local s = string.match(value, "^%s*(.-)%s*$") or ""
	local year, month, day, hour, min, sec, rest = string.match(
		s,
		"^(%d%d%d%d)%-(%d%d)%-(%d%d)[T ](%d%d):(%d%d):(%d%d)(.*)$"
	)
	if not year then
		return nil
	end
	local y, mo, d = tonumber(year) :: number, tonumber(month) :: number, tonumber(day) :: number
	local h, mi, se = tonumber(hour) :: number, tonumber(min) :: number, tonumber(sec) :: number
	if mo < 1 or mo > 12 or d < 1 or d > 31 or h > 23 or mi > 59 or se > 60 then
		return nil
	end
	local offset = 0
	local suffix = rest or ""
	if string.sub(suffix, 1, 1) == "." then
		local after = string.match(suffix, "^%.%d+(.*)$")
		if not after then
			return nil
		end
		suffix = after
	end
	if suffix == "" or suffix == "Z" or suffix == "z" then
		offset = 0
	else
		local sign, oh, om = string.match(suffix, "^([+-])(%d%d?):?(%d%d)?$")
		if not sign then
			return nil
		end
		local hours = tonumber(oh) :: number
		local mins = if om and om ~= "" then tonumber(om) :: number else 0
		offset = (if sign == "-" then -1 else 1) * (hours * 3600 + mins * 60)
	end
	local whole = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se
	return whole - offset
end

local function trimmed(value: any): string?
	if type(value) ~= "string" then
		return nil
	end
	local s = string.match(value, "^%s*(.-)%s*$") or ""
	return if s ~= "" then s else nil
end

function M.get(shared_bot_id: string?): SharedBot?
	if shared_bot_id == nil or shared_bot_id == "" then
		return nil
	end
	for _, doc in M.now:get().sharedBots or {} do
		if doc.id == shared_bot_id then
			return doc
		end
	end
	return nil
end

function M.for_bot(bot_id: string?): SharedBot?
	if bot_id == nil or bot_id == "" then
		return nil
	end
	local docs = M.now:get().sharedBots or {}
	for _, doc in docs do
		for _, link in doc.links or {} do
			if link.localBotId == bot_id then
				return doc
			end
		end
	end
	-- (A single document on a device whose link row has not arrived yet is
	-- still that bot's shared boundary; with more than one document there is
	-- no honest guess.)
	local only = docs[1]
	if only and #docs == 1 and #(only.links or {}) == 0 then
		if only.localMembership and only.localMembership.state == "active" then
			return only
		end
	end
	return nil
end

function M.members(doc: SharedBot?, state: string?): { Member }
	local out: { Member } = {}
	if doc == nil then
		return out
	end
	for _, member in doc.members or {} do
		if state == nil or member.state == state then
			table.insert(out, member)
		end
	end
	return out
end

function M.active_count(doc: SharedBot?): number
	return #M.members(doc, "active")
end

-- The device rows for one member (or every member). A v1 document carries
-- no `devices`: every member row is read as one legacy device row from its
-- `peerDeviceId` (Shared Bot v2 §3.7), never written back by the UI.
function M.devices(doc: SharedBot?, member_id: string?): { MemberDevice }
	local out: { MemberDevice } = {}
	if doc == nil then
		return out
	end
	local seen: { [string]: boolean } = {}
	for _, device in doc.devices or {} do
		if member_id == nil or device.memberId == member_id then
			table.insert(out, device)
			seen[device.memberId .. "\0" .. device.deviceId] = true
		end
	end
	for _, member in doc.members or {} do
		if member_id == nil or member.memberId == member_id then
			local key = member.memberId .. "\0" .. member.peerDeviceId
			if not seen[key] then
				seen[key] = true
				table.insert(out, {
					sharedBotId = member.sharedBotId,
					memberId = member.memberId,
					userId = member.userId,
					deviceId = member.peerDeviceId,
					devicePublicKey = nil,
					state = member.state,
					grantId = nil,
					linkedAt = member.joinedAt,
					revokedAt = member.revokedAt,
					approvedByDeviceId = nil,
					legacy = true,
				})
			end
		end
	end
	table.sort(out, function(a: MemberDevice, b: MemberDevice): boolean
		if a.memberId ~= b.memberId then
			return a.memberId < b.memberId
		end
		return a.deviceId < b.deviceId
	end)
	return out
end

-- The one owner device that holds write authority for this Shared Bot.
function M.authoritative_owner_device(doc: SharedBot?): string?
	if doc == nil then
		return nil
	end
	local id = trimmed(doc.ownerDeviceId) or (if doc.localMembership then trimmed(doc.localMembership.ownerDeviceId) else nil)
	if id then
		return id
	end
	local owner = M.owner(doc)
	return if owner then owner.peerDeviceId else nil
end

function M.is_authoritative_owner_device(doc: SharedBot?, device: MemberDevice): boolean
	local id = M.authoritative_owner_device(doc)
	return id ~= nil and device.deviceId == id
end

-- Only the owner device may revoke a device row, and the authoritative owner
-- device itself is never revocable (owner device loss is a new epoch).
function M.can_revoke_device(doc: SharedBot?, device: MemberDevice): boolean
	if doc == nil or not M.is_owner(doc) then
		return false
	end
	if device.state == "revoked" then
		return false
	end
	return not M.is_authoritative_owner_device(doc, device)
end

-- A short, non-secret label for a User ID (only the prefix names the account).
function M.short_user_id(value: string?): string?
	local s = trimmed(value)
	if s == nil then
		return nil
	end
	if string.sub(s, 1, 4) == "uid:" then
		local hex = string.sub(s, 5)
		if #hex > 8 then
			return "uid:" .. string.sub(hex, 1, 8) .. "\u{2026}"
		end
	end
	return s
end

-- The device's local display name when this device knows it, else its id.
function M.device_name(device_id: string): string
	for _, device in sessions.devices:get() or {} do
		if device.id == device_id then
			local name = trimmed(device.name)
			if name then
				return name
			end
		end
	end
	return device_id
end

function M.owner(doc: SharedBot?): Member?
	if doc == nil then
		return nil
	end
	for _, member in doc.members or {} do
		if member.role == "owner" or member.memberId == doc.ownerMemberId then
			return member
		end
	end
	return nil
end

function M.profile(doc: SharedBot?, member_id: string): Profile?
	if doc == nil then
		return nil
	end
	for _, profile in doc.profiles or {} do
		if profile.memberId == member_id then
			return profile
		end
	end
	return nil
end

local function display_name(member: Member, profile: Profile?): string
	local name = profile and trimmed(profile.displayName)
	return name or member.memberId
end

local STALE_AFTER = 7 * 86400
M.STALE_AFTER = STALE_AFTER

function M.stale(doc: SharedBot?, row: { member: Member, updatedAt: number? }, now: number?): boolean
	local at = now or os.time()
	local device: any = nil
	for _, d in sessions.devices:get() do
		if d.id == row.member.peerDeviceId then
			device = d
			break
		end
	end
	local offline = device ~= nil and device.here ~= true and device.online == false
	if offline then
		return true
	end
	if row.updatedAt == nil then
		return false
	end
	return at - row.updatedAt > STALE_AFTER
end

-- Device-local sync state for a member replica (Shared Bot v2 §6.3): where
-- the last verified copy came from (the owner or a paired active peer), the
-- verified epoch and generation, when it was verified, and whether that
-- verification is now old. Owner documents carry no replica sync state.
function M.sync(doc: SharedBot?, now: number?): SyncState
	local at = now or os.time()
	local state: SyncState = {
		shown = false,
		replica = false,
		source = nil,
		peerDeviceId = nil,
		peerDeviceName = nil,
		epoch = nil,
		generation = nil,
		verifiedAt = nil,
		stale = false,
	}
	if doc == nil or doc.localMembership == nil then
		return state
	end
	local membership = doc.localMembership
	state.replica = doc.replica == true
	local source = trimmed(membership.syncSource)
	if source ~= "owner" and source ~= "peer" then
		source = nil
	end
	state.source = source
	if source == "peer" then
		local peer_id = trimmed(membership.syncPeerDeviceId)
		if peer_id ~= nil then
			state.peerDeviceId = peer_id
			state.peerDeviceName = M.device_name(peer_id)
		end
	end
	state.epoch = membership.lastVerifiedEpoch
	state.generation = membership.lastVerifiedGeneration
	state.verifiedAt = M.time(membership.lastVerifiedAt)
	state.stale = state.verifiedAt ~= nil and at - state.verifiedAt > STALE_AFTER
	state.shown = doc.replica == true or source ~= nil
	return state
end

function M.rows(doc: SharedBot?, state: string?): { Row }
	local out: { Row } = {}
	if doc == nil then
		return out
	end
	local owner = M.owner(doc)
	local rows: { Row } = {}
	for _, member in M.members(doc, state or "active") do
		local profile = M.profile(doc, member.memberId)
		local updated = if profile then M.time(profile.updatedAt) else nil
		local row: Row = {
			member = member,
			memberId = member.memberId,
			role = member.role,
			state = member.state,
			owner = owner ~= nil and owner.memberId == member.memberId or member.role == "owner",
			displayName = display_name(member, profile),
			model = if profile then trimmed(profile.model) else nil,
			harness = if profile then trimmed(profile.harness) else nil,
			reasoning = if profile then trimmed(profile.reasoning) else nil,
			updatedAt = updated,
			reported = profile ~= nil,
			stale = false,
			offline = false,
		}
		row.stale = M.stale(doc, row)
		table.insert(rows, row)
	end
	table.sort(rows, function(a: Row, b: Row): boolean
		if a.owner ~= b.owner then
			return a.owner
		end
		local na, nb = string.lower(a.displayName), string.lower(b.displayName)
		if na ~= nb then
			return na < nb
		end
		return a.memberId < b.memberId
	end)
	for _, row in rows do
		table.insert(out, row)
	end
	return out
end

-- What a fixture seeds into the store: the same shape the host publishes.
function M.seed(list: { SharedBot }?)
	M.now:set({ state = "ready", sharedBots = list or {} })
end

-- Every room of a Shared Bot, in creation order. A v1 document with no
-- `rooms` is shown as its single default `shared` room (Shared Bot v2 §4).
function M.rooms(doc: SharedBot?): { SharedRoom }
	local out: { SharedRoom } = {}
	if doc == nil then
		return out
	end
	local list = doc.rooms
	if list == nil or #list == 0 then
		table.insert(out, { id = "shared", sharedBotId = doc.id, title = "Shared" })
		return out
	end
	for _, room in list do
		table.insert(out, room)
	end
	return out
end

function M.room(doc: SharedBot?, room_id: string?): SharedRoom?
	if doc == nil or room_id == nil or room_id == "" then
		return nil
	end
	for _, room in M.rooms(doc) do
		if room.id == room_id then
			return room
		end
	end
	return nil
end

function M.active_rooms(doc: SharedBot?): { SharedRoom }
	local out: { SharedRoom } = {}
	for _, room in M.rooms(doc) do
		if room.archivedAt == nil then
			table.insert(out, room)
		end
	end
	return out
end

function M.is_room_archived(doc: SharedBot?, room_id: string?): boolean
	local room = M.room(doc, room_id)
	return room ~= nil and room.archivedAt ~= nil
end

-- The append-only shared log, in sequence order.
function M.messages(doc: SharedBot?): { Message }
	local out: { Message } = {}
	if doc == nil then
		return out
	end
	for _, message in doc.messages or {} do
		table.insert(out, message)
	end
	table.sort(out, function(a: Message, b: Message): boolean
		return (a.seq or 0) < (b.seq or 0)
	end)
	return out
end

-- One room's messages in shared sequence order; seq stays global to the
-- Shared Bot even though each room displays only its own rows.
function M.room_messages(doc: SharedBot?, room_id: string?): { Message }
	local out: { Message } = {}
	if doc == nil then
		return out
	end
	for _, message in M.messages(doc) do
		if room_id == nil or message.roomId == room_id then
			table.insert(out, message)
		end
	end
	return out
end

-- The local outbox rows, optionally filtered to one state (`pending`,
-- `accepted`, or `blocked`). Accepted rows stay as receipts; pending rows are
-- what a flush still sends; blocked rows target an archived room and wait for
-- the person to discard them.
function M.outbox_items(doc: SharedBot?, state: string?): { OutboxItem }
	local out: { OutboxItem } = {}
	if doc == nil then
		return out
	end
	for _, item in doc.outbox or {} do
		if state == nil or item.state == state then
			table.insert(out, item)
		end
	end
	return out
end

function M.sender_name(doc: SharedBot?, member_id: string): string
	if doc == nil then
		return member_id
	end
	for _, member in doc.members or {} do
		if member.memberId == member_id then
			local profile = M.profile(doc, member_id)
			return display_name(member, profile)
		end
	end
	return member_id
end

local key_counter = 0

-- A fresh idempotency key for one explicit post.
function M.new_key(): string
	key_counter += 1
	return string.format("ui-%d-%d", os.time(), key_counter)
end

local function draft_of(text: string, kind: string?, reply_to: string?, room_id: string?): any
	local draft: any = { roomId = room_id or "shared", kind = kind or "user", text = text }
	if reply_to then
		draft.replyTo = reply_to
	end
	return draft
end

-- Shared memory: current entries and retained history, from the separate
-- shared memory document (never from personal MEMORY.md).
function M.memory_entries(doc: SharedBot?): { SharedMemoryEntry }
	local out: { SharedMemoryEntry } = {}
	if doc == nil then
		return out
	end
	for _, entry in doc.memoryEntries or {} do
		table.insert(out, entry)
	end
	table.sort(out, function(a: SharedMemoryEntry, b: SharedMemoryEntry): boolean
		return a.key < b.key
	end)
	return out
end

function M.memory_revisions(doc: SharedBot?, key: string?): { SharedMemoryRevision }
	local out: { SharedMemoryRevision } = {}
	if doc == nil then
		return out
	end
	for _, revision in doc.memoryRevisions or {} do
		if key == nil or revision.key == key then
			table.insert(out, revision)
		end
	end
	table.sort(out, function(a: SharedMemoryRevision, b: SharedMemoryRevision): boolean
		if a.key ~= b.key then
			return a.key < b.key
		end
		return (a.revision or 0) < (b.revision or 0)
	end)
	return out
end

-- Shared memory edit proposals, including resolved rows for history. In
-- insertion order (the owner assigns ids in the order they arrived).
function M.memory_proposals(doc: SharedBot?, state: string?): { SharedMemoryProposal }
	local out: { SharedMemoryProposal } = {}
	if doc == nil then
		return out
	end
	for _, proposal in doc.memoryProposals or {} do
		if state == nil or proposal.state == state then
			table.insert(out, proposal)
		end
	end
	return out
end

function M.memory_proposal(doc: SharedBot?, proposal_id: string?): SharedMemoryProposal?
	if doc == nil or proposal_id == nil or proposal_id == "" then
		return nil
	end
	for _, proposal in doc.memoryProposals or {} do
		if proposal.id == proposal_id then
			return proposal
		end
	end
	return nil
end

-- A proposal is stale when the memory it was based on has moved on: its
-- baseRevision no longer matches the current entry's revision (or a proposal
-- for a new key now targets an existing entry).
function M.memory_proposal_stale(doc: SharedBot?, proposal: SharedMemoryProposal?): boolean
	if doc == nil or proposal == nil then
		return false
	end
	local current = M.memory_entry(doc, proposal.key)
	if proposal.baseRevision == nil then
		return current ~= nil
	end
	return current == nil or current.revision ~= proposal.baseRevision
end

function M.memory_entry(doc: SharedBot?, key: string): SharedMemoryEntry?
	for _, entry in M.memory_entries(doc) do
		if entry.key == key then
			return entry
		end
	end
	return nil
end

-- Only the owner device may edit shared memory; every member copy is a
-- pull-only read-only replica.
function M.is_owner(doc: SharedBot?): boolean
	if doc == nil or doc.replica == true then
		return false
	end
	return doc.localMembership == nil or doc.localMembership.memberId == doc.ownerMemberId
end

function M.preview_memory(shared_bot_id: string, key: string, body: string): any
	return host.call("settings.engine", {
		method = "PreviewSharedMemoryEdit",
		params = { sharedBotId = shared_bot_id, key = key, body = body },
	})
end

function M.apply_memory(
	shared_bot_id: string,
	key: string,
	body: string,
	base_revision: number?,
	proposal_id: string?
): any
	local params: any = {
		sharedBotId = shared_bot_id,
		key = key,
		body = body,
		approved = true,
		baseRevision = base_revision or 0,
	}
	if proposal_id then
		params.proposalId = proposal_id
	end
	return host.call("settings.engine", {
		method = "ApplySharedMemoryEdit",
		params = params,
	})
end

-- Member-side proposal submit: the engine runs the sender redaction boundary
-- and forwards the proposal to the owner device, pinned to this member/device.
function M.submit_memory_proposal(
	shared_bot_id: string,
	idempotency_key: string,
	key: string,
	body: string,
	base_revision: number?,
	note: string?
): any
	local params: any = {
		sharedBotId = shared_bot_id,
		idempotencyKey = idempotency_key,
		key = key,
		body = body,
		note = note or "",
	}
	if base_revision ~= nil then
		params.baseRevision = base_revision
	end
	return host.call("settings.engine", {
		method = "SubmitSharedMemoryProposal",
		params = params,
	})
end

function M.decline_memory_proposal(shared_bot_id: string, proposal_id: string): any
	return host.call("settings.engine", {
		method = "DeclineSharedMemoryProposal",
		params = { sharedBotId = shared_bot_id, proposalId = proposal_id },
	})
end

function M.withdraw_memory_proposal(shared_bot_id: string, proposal_id: string): any
	return host.call("settings.engine", {
		method = "WithdrawSharedMemoryProposal",
		params = { sharedBotId = shared_bot_id, proposalId = proposal_id },
	})
end

function M.rollback_memory(shared_bot_id: string, key: string, revision: number): any
	return host.call("settings.engine", {
		method = "RollbackSharedMemoryEntry",
		params = {
			sharedBotId = shared_bot_id,
			key = key,
			revision = revision,
			approved = true,
		},
	})
end

function M.use_memory_in_bot(shared_bot_id: string, key: string, local_bot_id: string?): any
	local params: any = { sharedBotId = shared_bot_id, key = key }
	if local_bot_id then
		params.localBotId = local_bot_id
	end
	return host.call("settings.engine", {
		method = "SendSharedMemoryEntryToLocalBot",
		params = params,
	})
end

-- Explicit post/confirm flow: ask the engine to redact and preview the draft
-- before anything leaves this device.
function M.preview(shared_bot_id: string, text: string, kind: string?, reply_to: string?, room_id: string?): any
	return host.call("settings.engine", {
		method = "PreviewSharedMessage",
		params = { sharedBotId = shared_bot_id, draft = draft_of(text, kind, reply_to, room_id) },
	})
end

-- Queue a confirmed member post in the local outbox. The owner may be offline:
-- the row stays pending and is flushed later with the same idempotency key.
function M.enqueue(shared_bot_id: string, idempotency_key: string, text: string, kind: string?, reply_to: string?, room_id: string?): any
	return host.call("settings.engine", {
		method = "EnqueueSharedOutboxItem",
		params = {
			sharedBotId = shared_bot_id,
			idempotencyKey = idempotency_key,
			draft = draft_of(text, kind, reply_to, room_id),
		},
	})
end

-- An owner's own post: the local document is authoritative, no outbox needed.
function M.post_owner(shared_bot_id: string, idempotency_key: string, text: string, kind: string?, reply_to: string?, room_id: string?): any
	return host.call("settings.engine", {
		method = "SubmitSharedMessage",
		params = {
			sharedBotId = shared_bot_id,
			idempotencyKey = idempotency_key,
			draft = draft_of(text, kind, reply_to, room_id),
		},
	})
end

-- Owner-only room management. Members can read every room but hold no
-- SharedRoom Write.
function M.create_room(shared_bot_id: string, room_id: string, title: string): any
	return host.call("settings.engine", {
		method = "CreateSharedRoom",
		params = { sharedBotId = shared_bot_id, roomId = room_id, title = title },
	})
end

function M.rename_room(shared_bot_id: string, room_id: string, title: string): any
	return host.call("settings.engine", {
		method = "UpdateSharedRoom",
		params = { sharedBotId = shared_bot_id, roomId = room_id, title = title },
	})
end

function M.set_room_archived(shared_bot_id: string, room_id: string, archived: boolean): any
	return host.call("settings.engine", {
		method = "SetSharedRoomArchived",
		params = { sharedBotId = shared_bot_id, roomId = room_id, archived = archived },
	})
end

function M.flush(shared_bot_id: string): any
	return host.call("settings.engine", {
		method = "FlushSharedOutbox",
		params = { sharedBotId = shared_bot_id },
	})
end

function M.discard(shared_bot_id: string, idempotency_key: string): any
	return host.call("settings.engine", {
		method = "DiscardSharedOutboxItem",
		params = { sharedBotId = shared_bot_id, idempotencyKey = idempotency_key },
	})
end

-- Create this device's owned Shared Bot document and owner membership.
function M.create(shared_bot_id: string, title: string, share_messages: boolean, share_memory: boolean): any
	return host.call("settings.engine", {
		method = "CreateSharedBot",
		params = {
			sharedBotId = shared_bot_id,
			title = title,
			shareMessages = share_messages,
			shareMemory = share_memory,
		},
	})
end

-- Owner-side: invite a paired peer device as a member of a Shared Bot.
function M.invite(shared_bot_id: string, member_id: string, peer_device_id: string, grant: any?): any
	local params: any = {
		sharedBotId = shared_bot_id,
		memberId = member_id,
		peerDeviceId = peer_device_id,
	}
	if grant ~= nil then
		params.grant = grant
	end
	return host.call("settings.engine", {
		method = "SharedBotInvite",
		params = params,
	})
end

-- Member-side: accept a local invitation and forward it to the owner device.
function M.accept(shared_bot_id: string, owner_device_id: string?, member_id: string?): any
	local params: any = { sharedBotId = shared_bot_id }
	if owner_device_id then
		params.ownerDeviceId = owner_device_id
	end
	if member_id then
		params.memberId = member_id
	end
	return host.call("settings.engine", {
		method = "AcceptSharedBotInvite",
		params = params,
	})
end

-- Owner-side: revoke one member's whole membership (all devices).
function M.revoke_member(shared_bot_id: string, member_id: string): any
	return host.call("settings.engine", {
		method = "RevokeSharedBotMember",
		params = { sharedBotId = shared_bot_id, memberId = member_id },
	})
end

function M.list_member_devices(shared_bot_id: string, member_id: string?): any
	local params: any = { sharedBotId = shared_bot_id }
	if member_id then
		params.memberId = member_id
	end
	return host.call("settings.engine", {
		method = "ListSharedBotMemberDevices",
		params = params,
	})
end

-- This device's User ID (holding device or linked device). `userId` is nil
-- before either exists.
function M.get_user_id(): any
	return host.call("settings.engine", { method = "GetUserId", params = {} })
end

function M.create_user_id(): any
	return host.call("settings.engine", { method = "CreateUserId", params = {} })
end

-- Start linking a new device: the offer is shown/copied to the holding device.
function M.create_device_link_offer(device_name: string?, platform: string?): any
	local params: any = {}
	if device_name then
		params.deviceName = device_name
	end
	if platform then
		params.platform = platform
	end
	return host.call("settings.engine", {
		method = "CreateDeviceLinkOffer",
		params = params,
	})
end

function M.approve_device_link_offer(offer: any): any
	return host.call("settings.engine", {
		method = "ApproveDeviceLinkOffer",
		params = { offer = offer },
	})
end

function M.accept_device_link_answer(answer: any, offer: any?): any
	local params: any = { answer = answer }
	if offer ~= nil then
		params.offer = offer
	end
	return host.call("settings.engine", {
		method = "AcceptDeviceLinkAnswer",
		params = params,
	})
end

function M.device_grants(): any
	return host.call("settings.engine", { method = "ListDeviceGrants", params = {} })
end

-- Stop shared-bot access for one device row. This is separate from the
-- direct-pairing bearer revoke: it stops shared RPC only and leaves the
-- remaining replica on that device as a future-delivery stop, not a wipe.
function M.revoke_device(shared_bot_id: string, member_id: string, device_id: string): any
	return host.call("settings.engine", {
		method = "RevokeSharedBotMemberDevice",
		params = { sharedBotId = shared_bot_id, memberId = member_id, deviceId = device_id },
	})
end

-- Bind a legacy device row to a DeviceGrant under the owner's local approval.
function M.approve_legacy_device(shared_bot_id: string, member_id: string, device_id: string, grant: any): any
	return host.call("settings.engine", {
		method = "ApproveSharedBotMemberDevice",
		params = {
			sharedBotId = shared_bot_id,
			memberId = member_id,
			deviceId = device_id,
			grant = grant,
		},
	})
end

-- Add a second or later device of the same member from verified signatures.
function M.link_device(shared_bot_id: string, request: any, grant: any): any
	return host.call("settings.engine", {
		method = "LinkSharedBotDevice",
		params = { sharedBotId = shared_bot_id, request = request, grant = grant },
	})
end

function M.link(shared_bot_id: string, local_bot_id: string): any
	return host.call("settings.engine", {
		method = "LinkSharedBot",
		params = { sharedBotId = shared_bot_id, localBotId = local_bot_id },
	})
end

function M.unlink(shared_bot_id: string, local_bot_id: string): any
	return host.call("settings.engine", {
		method = "UnlinkSharedBot",
		params = { sharedBotId = shared_bot_id, localBotId = local_bot_id },
	})
end

-- Pass one shared-log message to a local bot. The engine wraps it in a
-- provenance quote carrying sender, member, Shared Bot and fetch time; the
-- quoted text stays data and never becomes local instructions.
function M.use_in_bot(shared_bot_id: string, message_id: string, local_bot_id: string?): any
	local params: any = { sharedBotId = shared_bot_id, messageId = message_id }
	if local_bot_id then
		params.localBotId = local_bot_id
	end
	return host.call("settings.engine", {
		method = "SendSharedMessageToLocalBot",
		params = params,
	})
end

return M

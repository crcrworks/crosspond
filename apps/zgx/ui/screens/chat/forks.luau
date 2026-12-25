--!strict
-- A conversation's forked lanes, as horizontal branches inside the chat
-- view: the root conversation in the middle, its forks on either side,
-- branching from the vertical center of the message they forked at.
--
-- The top strip carries a chip for each lane (root and forks), with the
-- unread count and any waiting/working indicator, and clicking one goes to
-- that lane. A peeking adjacent lane shows its own side of the branch and
-- clicking a message in it goes there too; scrolling the lanes sideways
-- settles on the nearest lane and opens it.
--
--   Forks.Layout { session = fn, center = node, on_open = fn(id) }
--   Forks.note_row(session, message, y, h, card_y, card_h)   -- row and card heights

local T = require("@ds/transcript")
local sessions = require("@account/sessions")
local store = require("@app/screens/chat/store")
local prefs = require("@app/screens/settings/prefs")
local lanes = require("@app/screens/chat/lanes")
local shared = require("@app/screens/chat/shared")
local Dock = require("@app/screens/chat/dock")
local Icon = require("@ds/icon")
local locale = require("@ds/locale")

local M = {}

-- How tight the lanes sit and the space they leave each side: every lane is
-- exactly the composer's width, the active lane is centered, and the equal
-- leftover room at each end peeks the neighbouring conversations. The peeked
-- lane keeps the active chat's prose measure and is anchored toward that
-- visible edge, so it reads as a full conversation continuing offscreen
-- rather than reflowing into the peek slice.
local GAP = 8
local PEEK_SIDE = 8
local PROSE_EXTRA = 24
-- Where a fork lane starts relative to its fork-point card: the lane opens at
-- the card's vertical center, and the first new card opens one transcript gap
-- (ROW_TOP_GAP) below the lane top, so the connector has a genuine downward
-- leg instead of collapsing onto the source row.
local ROW_TOP_GAP = 16

local row_positions = ui.shared("chat_forks.row_positions", {} :: { [string]: { [string]: { y: number, h: number, card_y: number?, card_h: number? } } })
local seams = ui.shared("chat_forks.seams", {} :: { [string]: { fork: boolean, source: string?, entry: string?, title: string?, first_new: string?, first_new_role: string?, first_new_text: string? } })
local asks = ui.shared("chat.asks", {} :: { [string]: string })

-- Remember where a message's row and inner card lie inside its transcript's
-- viewport, so a branch can stand at the fork-point card's vertical center.
function M.note_row(session: string?, id: string, y: number, h: number, card_y: number?, card_h: number?)
	if not session or id == "" then
		return
	end
	local cy = card_y or (y + ROW_TOP_GAP)
	local ch = card_h or math.max(0, h - ROW_TOP_GAP)
	local all = row_positions:peek()
	local mine = all[session]
	local prev = if mine then mine[id] else nil
	if prev
		and math.abs(prev.y - y) < 0.5
		and math.abs(prev.h - h) < 0.5
		and math.abs((prev.card_y or (prev.y + ROW_TOP_GAP)) - cy) < 0.5
		and math.abs((prev.card_h or math.max(0, prev.h - ROW_TOP_GAP)) - ch) < 0.5 then
		return
	end
	local next_all = table.clone(all)
	local next_mine: { [string]: { y: number, h: number, card_y: number?, card_h: number? } } = if mine then table.clone(mine) else {}
	next_mine[id] = { y = y, h = h, card_y = cy, card_h = ch }
	next_all[session] = next_mine
	row_positions:set(next_all)
end

function M.row_pos(session: string?, id: string?): { y: number, h: number, card_y: number?, card_h: number? }?
	if not session or not id or id == "" then
		return nil
	end
	local mine = row_positions:get()[session]
	return if mine then mine[id] else nil
end

local function card_span(row: { y: number, h: number, card_y: number?, card_h: number? }): (number, number)
	local y = row.card_y or (row.y + ROW_TOP_GAP)
	local h = row.card_h or math.max(0, row.h - ROW_TOP_GAP)
	return y, h
end

function M.row_y(session: string?, id: string?): number?
	local row = M.row_pos(session, id)
	return if row then row.y else nil
end

function M.row_h(session: string?, id: string?): number?
	local row = M.row_pos(session, id)
	return if row then row.h else nil
end

-- A lane candidate is any direct child that is a conversation (not a
-- delegated subagent or a collaboration thread).
local function conversational(child: any): boolean
	return child.child_kind ~= "subagent" and child.child_kind ~= "collaboration"
end

-- A fork transcript copies its source's prefix, which can itself contain
-- ancestor fork seams, and then appends the fork's own seam. The lane's
-- source, fork point, and first new message therefore come from the *last*
-- seam in the list, not the first copied one.
local function last_seam_index(list: { any }?): number?
	local seam: number? = nil
	for i, m in list or {} do
		if m.role == "fork" then
			seam = i
		end
	end
	return seam
end

local function seam_record(list: { any }?): any?
	local seam = last_seam_index(list)
	if not seam then
		return nil
	end
	local m = (list :: any)[seam]
	local source = m.source_chat_id
	if type(source) ~= "string" or source == "" then
		source = if type(m.fork) == "table" then m.fork.chat else nil
	end
	if type(source) ~= "string" or source == "" then
		source = nil
	end
	local entry = m.fork_point_entry_id or (type(m.fork) == "table" and m.fork.entry) or nil
	if type(entry) ~= "string" or entry == "" then
		entry = nil
	end
	local title = m.source_title or (type(m.fork) == "table" and m.fork.title) or nil
	if type(title) ~= "string" or title == "" then
		title = nil
	end
	local first: any = nil
	for i = seam + 1, #(list :: any) do
		local row = (list :: any)[i]
		if row.role ~= "fork" and type(row.id) == "string" and row.id ~= "" then
			first = row
			break
		end
	end
	return {
		fork = true,
		source = source,
		entry = entry,
		title = title,
		first_new = if first then first.id else nil,
		first_new_role = if first then first.role else nil,
		first_new_text = if first and type(first.text) == "string" then first.text else nil,
	}
end

local function row_fork_point(child: any): string?
	for _, v in {
		child.fork_point_entry_id,
		child.fork_point,
		child.forkPointEntryId,
		if type(child.fork) == "table" then child.fork.entry else nil,
	} do
		if type(v) == "string" and v ~= "" then
			return v
		end
	end
	return nil
end

local function row_fork_source(child: any): string?
	for _, v in {
		child.source_chat_id,
		child.sourceChatId,
		if type(child.fork) == "table" then child.fork.chat else nil,
	} do
		if type(v) == "string" and v ~= "" then
			return v
		end
	end
	return nil
end

-- Whether a child row already says it is a fork (a recorded fork point, a
-- just-made branch, or the host's fork kind): only those need a transcript
-- watch to find their seam; ordinary side chats and subagents stay untouched.
local function fork_hint(child: any, branches: any): boolean
	if branches[child.id] ~= nil or child.child_kind == "fork" or child.fork == true then
		return true
	end
	if type(child.fork) == "table" then
		return true
	end
	if row_fork_point(child) ~= nil or row_fork_source(child) ~= nil then
		return true
	end
	return false
end

-- Canonical fork metadata for a lane, used by both the active transcript and
-- the watched lanes so the same fork never changes identity with the view.
local function fork_record(child: any, messages: { any }?, branch: any, watched: any): any?
	local rec = seam_record(messages)
	if rec == nil and watched and watched.fork then
		rec = watched
	end
	local marker = row_fork_point(child)
	local branch_point = if branch and type(branch.boundary) == "string" and branch.boundary ~= "" then branch.boundary else nil
	local hint = rec ~= nil or branch ~= nil or fork_hint(child, {})
	local point = marker
	if point == nil and rec and rec.entry ~= nil then
		point = rec.entry
	end
	if point == nil and branch_point ~= nil then
		point = branch_point
	end
	if point == nil and hint then
		point = ""
	end
	if point == nil then
		return nil
	end
	local source = if rec then rec.source else nil
	if (source == nil or source == "") and branch and type(branch.source) == "string" and branch.source ~= "" then
		source = branch.source
	end
	if source == nil or source == "" then
		source = row_fork_source(child)
	end
	if source == "" then
		source = nil
	end
	return {
		fork = true,
		source = source,
		point = point,
		title = if rec then rec.title else nil,
		first_new = if rec then rec.first_new else nil,
		first_new_role = if rec then rec.first_new_role else nil,
		first_new_text = if rec then rec.first_new_text else nil,
	}
end

local function watcher_slot(id: string): string
	return `fork:{id}`
end

local function safe_watch(slot: string, id: string?)
	-- A fixture with no host has no `chat.open_lane` action; keep quiet there.
	pcall(function()
		lanes.watch(slot, id)
	end)
end

-- The root conversation of `id`: climb its parents until one has none.
local function family_rows(id: string?): { root: string?, by_id: { [string]: any }, children: { any }, parent: { [string]: string } }
	local now = sessions.now:get()
	local by_id: { [string]: any } = {}
	local parent: { [string]: string } = {}
	for _, c in now.chats or {} do
		by_id[c.id] = c
		if c.parent and c.parent ~= "" then
			parent[c.id] = c.parent
		end
	end
	for p, list in (now.children or {}) :: any do
		for _, c in list do
			if by_id[c.id] == nil then
				by_id[c.id] = c
			end
			parent[c.id] = c.parent or p
		end
	end
	if not id or id == "" then
		return { root = nil, by_id = by_id, children = {}, parent = parent }
	end
	local root = id
	local seen: { [string]: boolean } = {}
	while not seen[root] do
		seen[root] = true
		local up = parent[root]
		if not up or up == "" then
			break
		end
		root = up
	end
	-- Direct children of the root, one level only: forks stay flat.
	local kids: { any } = {}
	local seen_kid: { [string]: boolean } = {}
	local function add(c: any)
		if c and c.id and not seen_kid[c.id] then
			seen_kid[c.id] = true
			table.insert(kids, c)
		end
	end
	local root_row = by_id[root]
	for _, c in (now.children or {})[root] or {} do
		add(c)
	end
	for _, c in by_id :: any do
		if parent[c.id] == root then
			add(c)
		end
	end
	-- A fork just made in this window whose row has not reached the store yet.
	local branches = lanes.branches:get()
	for id, branch in branches do
		if not seen_kid[id] then
			local src_root = branch.source
			local seen: { [string]: boolean } = {}
			while src_root and not seen[src_root] do
				seen[src_root] = true
				local up = parent[src_root]
				if not up or up == "" then
					break
				end
				src_root = up
			end
			if src_root == root then
				add({
					id = id,
					parent = root,
					title = branch.title or locale.s("chat.forks.fork"),
					device = "d",
					updated = os.time(),
					created = os.time(),
				})
			end
		end
	end
	-- (The root's own row, if the store only knows it through a child list.)
	if root_row == nil then
		root_row = { id = root, title = "Conversation", device = "d", updated = 0, created = 0 }
	end
	local cleaned: { any } = {}
	for _, c in kids do
		if c.id ~= root then
			table.insert(cleaned, c)
		end
	end
	table.sort(cleaned, function(a: any, b: any): boolean
		local ca, cb = a.created or 0, b.created or 0
		if ca ~= cb then
			return ca < cb
		end
		return a.id < b.id
	end)
	return { root = root, by_id = { [root] = root_row }, children = cleaned, parent = parent }
end

local function lane_title(row: any, fallback: string): string
	local t = if row and type(row.title) == "string" then row.title else ""
	if t == "" then
		return fallback
	end
	return t
end

local function lane_icon(is_root: boolean): string
	return if is_root then "chat-round-line" else "git-branch"
end

local function lane_chip(lane: any): Node
	local row = lane.row or {}
	local unread = tonumber(row.unread) or 0
	local ask = lane.ask
	local indicator: string? = nil
	if ask == "approval" then
		indicator = "approval"
	elseif ask == "question" or ask == "input" then
		indicator = "input"
	elseif row.status == "working" then
		indicator = "working"
	elseif row.status == "waiting" then
		indicator = "waiting"
	elseif row.status == "failed" then
		indicator = "failed"
	elseif row.status == "done" then
		indicator = "done"
	end
	local tooltip_bits = { lane.title }
	if unread > 0 then
		table.insert(tooltip_bits, locale.s("chat.forks.unread", { n = unread }))
	end
	if indicator == "approval" or indicator == "input" then
		table.insert(tooltip_bits, locale.s("chat.forks.needs_you"))
	elseif indicator == "working" then
		table.insert(tooltip_bits, locale.s("chat.forks.working"))
	elseif indicator == "failed" then
		table.insert(tooltip_bits, locale.s("chat.forks.failed"))
	end
	return ui.button {
		id = `fork-chip-{lane.id}`,
		class = if lane.active then "fork-chip fork-chip-active" else "fork-chip",
		label = lane.title,
		tooltip = table.concat(tooltip_bits, " · "),
		h = 28,
		px = "$space.2",
		gap = "$space.1",
		items = "center",
		shrink = 0,
		rounded = "$radius.full",
		bg = if lane.active then "$zeron.secondary.active" else "#00000000",
		hover = { bg = "$zeron.secondary.hover" },
		active = { bg = "$zeron.secondary.active" },
		on_click = function()
			if not lane.active then
				lane.open(lane)
			end
		end,
		Icon { name = lane_icon(lane.is_root), size = 13 },
		ui.text {
			lane.title,
			min_w = 0,
			truncate = true,
			max_w = 160,
			text_size = "$font.size.sm",
			color = if lane.active then "$text.primary" else "$text.secondary",
			weight = if lane.active then "$font.weight.medium" else "$font.weight.regular",
		},
		if indicator ~= nil then ui.div {
			class = `fork-chip-status fork-chip-{indicator}`,
			w = 7,
			h = 7,
			rounded = "$radius.full",
			bg = if indicator == "approval" or indicator == "input" or indicator == "failed" then "$accent"
				elseif indicator == "working" then "$zeron.tone.info.ink"
				elseif indicator == "done" then "$zeron.tone.success.ink"
				else "$text.tertiary",
		} else nil,
		if unread > 0 then ui.text {
			tostring(unread),
			class = "fork-chip-unread",
			shrink = 0,
			text_size = "$font.size.xs",
			weight = "$font.weight.semibold",
			color = "$accent",
		} else nil,
	}
end

-- A fork's displayed messages: only what was added after its fork seam.
-- The copied prefix above the seam (and the seam itself) stays in the
-- session for the agent, but the source lane already shows it; the fork
-- lane renders just its own new messages.
function M.display_messages(list: { any }): { any }
	local seam = last_seam_index(list)
	-- No seam: the list is already what shows, returned as-is. A copy made
	-- here would hand the transcript a new list identity on every read
	-- (issue #1143 follow-up: a bot conversation's send then moved instead
	-- of appending in place).
	if not seam then
		return list
	end
	local out: { any } = {}
	for i = seam + 1, #list do
		local m = list[i]
		if m.role ~= "fork" then
			table.insert(out, m)
		end
	end
	return out
end

local function first_after_seam(list: { any }): any?
	local seam = last_seam_index(list) or 0
	for i = seam + 1, #list do
		local m = list[i]
		if m.role ~= "fork" and type(m.id) == "string" and m.id ~= "" then
			return m
		end
	end
	return nil
end

local function rounded_elbow(x1: number, y1: number, x2: number, y2: number, radius: number): any
	local path = ui.path():move(x1, y1)
	local dx, dy = x2 - x1, y2 - y1
	local r = math.min(radius, math.abs(dx) * 0.45, math.abs(dy) * 0.45)
	if r <= 0.5 then
		return path:line(x2, y1):line(x2, y2)
	end
	local hx = if dx >= 0 then x2 - r else x2 + r
	local down = if dy >= 0 then 1 else -1
	return path:line(hx, y1):quad(x2, y1, x2, y1 + down * r):line(x2, y2)
end

-- A connector whose target is not adjacent to its source leaves the source
-- edge, rises into the clear strip above the intervening lanes, crosses
-- there, and drops into the target lane. That keeps a third or nested fork's
-- arrow from cutting through another lane's cards/transcript.
local function vertical_rail(x1: number, y1: number, x2: number, y2: number, rail_y: number, radius: number): any
	local path = ui.path():move(x1, y1)
	local dx = x2 - x1
	local dy1 = rail_y - y1
	local dy2 = y2 - rail_y
	local r = math.min(radius, math.abs(dx) * 0.45, math.abs(dy1) * 0.45, math.abs(dy2) * 0.45)
	if r <= 0.5 then
		return path:line(x1, rail_y):line(x2, rail_y):line(x2, y2)
	end
	local dirx = if dx >= 0 then 1 else -1
	local dir1 = if dy1 >= 0 then 1 else -1
	local dir2 = if dy2 >= 0 then 1 else -1
	path = path:line(x1, rail_y - dir1 * r)
	path = path:quad(x1, rail_y, x1 + dirx * r, rail_y)
	path = path:line(x2 - dirx * r, rail_y)
	path = path:quad(x2, rail_y, x2, rail_y + dir2 * r)
	return path:line(x2, y2)
end

local function arrow_head(c: any, x: number, y: number, ux: number, uy: number, color: string, size: number)
	local len = math.sqrt(ux * ux + uy * uy)
	if len < 0.001 then
		return
	end
	local nx, ny = ux / len, uy / len
	local px, py = -ny, nx
	local bx, by = x - nx * size, y - ny * size
	c:fill(
		ui.path()
			:move(x, y)
			:line(bx + px * (size / 2), by + py * (size / 2))
			:line(bx - px * (size / 2), by - py * (size / 2))
			:close(),
		color
	)
end

-- A peeking lane's own transcript (the messages added after its fork seam).
local PeekLane = ui.component(function(props: { lane: any, left: () -> number, top: () -> number, on_open: () -> () }): Node
	local lane = props.lane
	local view = lanes.view(watcher_slot(lane.id))
	local offset = ui.use_state(0)
	local shown = ui.use_state({} :: { any })
	ui.effect(function()
		shown:set(M.display_messages(view.messages:get()))
	end)
	local entering = ui.use_state(nil :: string?)
	return ui.div {
		id = `fork-lane-{lane.id}`,
		class = "fork-lane fork-lane-peek",
		absolute = true,
		left = props.left,
		top = props.top,
		w = lane.w,
		h = lane.h,
		shrink = 0,
		relative = true,
		overflow_x = "hidden",
		overflow_y = "hidden",
		cursor = "pointer",
		on_click = function()
			props.on_open()
		end,
		ui.column {
			w = lane.w,
			h = lane.content_h,
			min_h = 0,
			shrink = 0,
			relative = true,
			x = ui.raw(lane.peek_x or 0, "the peeked lane's content toward its visible edge"),
			T.Transcript {
				id = `fork-transcript-{lane.id}`,
				measure = function(): number
					return prefs.conversation_width:get() + PROSE_EXTRA
				end,
				side = PEEK_SIDE,
				fade_lead = 12,
				messages = shown,
				offset = offset,
				session = entering,
				keep = nil,
				was_at_end = function(): boolean
					return false
				end,
				foot = function(): number
					return 0
				end,
				compact = function(): boolean
					return prefs.compact_transcript:get()
				end,
				speaker = function()
					local s = view.session:get()
					return sessions.chat_speaker(if s then (s :: any).bot else nil, if s then (s :: any).subbot else nil)
				end,
				on_row_pos = function(id: string, y: number, h: number, card_y: number, card_h: number)
					M.note_row(lane.id, id, y, h, card_y, card_h)
				end,
			},
		},
	}
end)

-- A non-active root lane (when a fork is the chat open): the whole root
-- transcript, watched beside the active chat.
local PeekRoot = ui.component(function(props: { lane: any, left: () -> number, top: () -> number, on_open: () -> () }): Node
	local lane = props.lane
	local view = lanes.view(watcher_slot(lane.id))
	local offset = ui.use_state(0)
	local entering = ui.use_state(nil :: string?)
	return ui.div {
		id = `fork-lane-{lane.id}`,
		class = "fork-lane fork-lane-peek fork-lane-root",
		absolute = true,
		left = props.left,
		top = props.top,
		w = lane.w,
		h = lane.h,
		shrink = 0,
		relative = true,
		overflow_x = "hidden",
		overflow_y = "hidden",
		cursor = "pointer",
		on_click = function()
			props.on_open()
		end,
		ui.column {
			w = lane.w,
			h = lane.content_h,
			min_h = 0,
			shrink = 0,
			relative = true,
			x = ui.raw(lane.peek_x or 0, "the peeked lane's content toward its visible edge"),
			T.Transcript {
				id = `fork-transcript-{lane.id}`,
				measure = function(): number
					return prefs.conversation_width:get() + PROSE_EXTRA
				end,
				side = PEEK_SIDE,
				fade_lead = 12,
				messages = view.messages,
				offset = offset,
				session = entering,
				keep = nil,
				was_at_end = function(): boolean
					return false
				end,
				foot = function(): number
					return 0
				end,
				compact = function(): boolean
					return prefs.compact_transcript:get()
				end,
				speaker = function()
					local s = view.session:get()
					return sessions.chat_speaker(if s then (s :: any).bot else nil, if s then (s :: any).subbot else nil)
				end,
				on_row_pos = function(id: string, y: number, h: number, card_y: number, card_h: number)
					M.note_row(lane.id, id, y, h, card_y, card_h)
				end,
			},
		},
	}
end)

local function LayoutView(props: {
	session: () -> string?,
	center: () -> Node,
	on_open: (id: string) -> (),
}): Node
	local active = ui.computed(function(): string
		return props.session() or ""
	end)
	-- The lanes already watched, by id: watched as candidates come and go.
	local watched: { [string]: boolean } = {}

	local base = ui.computed(function(): any
		return family_rows(active:get())
	end)

	-- Watch each direct conversational child so its seam can be read.
	ui.effect(function()
		local fam = base:get()
		local a = active:get()
		local want: { [string]: boolean } = {}
		-- (A fork open: the source root is the lane peeking beside it, so it
		-- is watched as any peeking lane is.)
		if fam.root and fam.root ~= a then
			want[fam.root] = true
		end
		for _, c in fam.children do
			if c.id ~= a and conversational(c) then
				want[c.id] = true
			end
		end
		for id in want do
			if not watched[id] then
				watched[id] = true
				safe_watch(watcher_slot(id), id)
			end
		end
		for id in watched do
			if not want[id] then
				safe_watch(watcher_slot(id), nil)
				watched[id] = nil
			end
		end
	end)
	ui.on_cleanup(function()
		for id in watched do
			safe_watch(watcher_slot(id), nil)
		end
		watched = {}
	end)

	-- Read each watched lane's fork seam (in an effect, not a computed: the
	-- lane views are shared states of their own).
	ui.effect(function()
		local a = active:get()
		local next: { [string]: { fork: boolean, source: string?, entry: string?, title: string?, first_new: string?, first_new_role: string?, first_new_text: string? } } = {}
		for _, c in base:get().children do
			if c.id == a or not conversational(c) then
				continue
			end
			if not watched[c.id] then
				continue
			end
			local list = lanes.view(watcher_slot(c.id)).messages:get()
			local rec = seam_record(list)
			if rec then
				next[c.id] = rec
			end
		end
		local before = seams:peek()
		local changed = false
		for id, v in next do
			local old = before[id]
			if not old or old.fork ~= v.fork or old.source ~= v.source or old.entry ~= v.entry or old.title ~= v.title
				or old.first_new ~= v.first_new or old.first_new_role ~= v.first_new_role or old.first_new_text ~= v.first_new_text then
				changed = true
				break
			end
		end
		if not changed then
			for id in before do
				if next[id] == nil then
					changed = true
					break
				end
			end
		end
		if changed then
			seams:set(next)
		end
	end)

	local view_width = ui.use_state(900)
	local view_height = ui.use_state(684)
	-- The lane row's laid-out width: the centring runs as the row is measured
	-- at a new width, not while the scroll view still clamps to the old one.
	local row_width = ui.use_state(0)
	local READY_VIEW = 900
	local function width_now(): number
		local w = view_width:get()
		return if w > 0 then w else READY_VIEW
	end

	local function by_created(a: any, b: any): boolean
		local ca, cb = a.created or 0, b.created or 0
		if ca ~= cb then
			return ca < cb
		end
		return a.id < b.id
	end

	local lanes_out = ui.computed(function(): { any }
		local fam = base:get()
		local a = active:get()
		if not fam.root or a == "" then
			return {}
		end
		local branches = lanes.branches:get()
		local seam_map = seams:get()
		-- The chat the window shows (root or a fork): its own transcript
		-- says where it was forked from.
		local active_msgs = store.messages:get()
		local candidates: { any } = {}
		local candidate_by_id: { [string]: any } = {}
		local seen_candidates: { [string]: boolean } = {}
		local function add_candidate(c: any, messages: { any }?, watched: any)
			if not c or not c.id or seen_candidates[c.id] then
				return
			end
			local branch = branches[c.id]
			local rec = fork_record(c, messages, branch, watched)
			if rec == nil then
				return
			end
			seen_candidates[c.id] = true
			local item = {
				id = c.id,
				row = c,
				point = rec.point,
				source_raw = rec.source,
				title_source = rec.title,
				first_new = rec.first_new,
				first_new_role = rec.first_new_role,
				first_new_text = rec.first_new_text,
				created = tonumber(c.created) or 0,
			}
			table.insert(candidates, item)
			candidate_by_id[c.id] = item
		end
		for _, c in fam.children do
			if c.id == fam.root or not conversational(c) then
				continue
			end
			if c.id == a then
				add_candidate(c, active_msgs, seam_map[c.id])
			else
				add_candidate(c, nil, seam_map[c.id])
			end
		end
		-- Recognise the active chat as a fork if its own transcript says so,
		-- even when it no longer appears in the root's child list.
		if a ~= fam.root and not seen_candidates[a] then
			local row = fam.by_id[a] or { id = a, title = locale.s("chat.forks.fork") }
			add_candidate(row, active_msgs, seam_map[a])
		end
		table.sort(candidates, by_created)

		-- Resolve each fork's source within the lane family. The host keeps
		-- fork rows flat under the root, so the seam's source_chat_id (or the
		-- just-made branch's source) is what makes a fork a child of another
		-- fork rather than of the root. Unknown/self sources fall back to root.
		for _, item in candidates do
			local raw = item.source_raw
			if raw and raw ~= "" and raw ~= item.id and candidate_by_id[raw] then
				item.source_id = raw
			else
				item.source_id = fam.root
			end
		end
		for _, item in candidates do
			local seen_chain: { [string]: boolean } = {}
			local cur: any = item
			while cur and cur.source_id ~= fam.root do
				if seen_chain[cur.id] then
					item.source_id = fam.root
					break
				end
				seen_chain[cur.id] = true
				cur = candidate_by_id[cur.source_id]
			end
		end

		local children_of: { [string]: { any } } = {}
		local direct: { any } = {}
		for _, item in candidates do
			if item.source_id == fam.root then
				table.insert(direct, item)
			else
				local list = children_of[item.source_id]
				if not list then
					list = {}
					children_of[item.source_id] = list
				end
				table.insert(list, item)
			end
		end
		for _, list in children_of do
			table.sort(list, by_created)
		end
		table.sort(direct, by_created)

		-- Direct root forks alternate sides by creation order, exactly as
		-- before. Right-side roots grow outward oldest-first; left-side roots
		-- are emitted farthest-first, so the newest left fork sits outside the
		-- older ones instead of between them and the root. A nested fork is
		-- emitted immediately to the right of its source lane, recursively.
		local left_direct, right_direct = {}, {}
		for i, item in direct do
			local side = if i % 2 == 1 then "right" else "left"
			item.side = side
			if side == "right" then
				table.insert(right_direct, item)
			else
				table.insert(left_direct, item)
			end
		end

		local root_row = fam.by_id[fam.root] or { id = fam.root, title = locale.s("chat.forks.conversation") }
		local root_lane: any = {
			id = fam.root,
			row = root_row,
			title = lane_title(root_row, locale.s("chat.forks.conversation")),
			is_root = true,
			side = "center",
			fork_point = nil,
			first_new = nil,
			first_new_role = nil,
			first_new_text = nil,
			branch_y = 0,
			top = 0,
		}

		local ordered: { any } = {}
		local emitted: { [string]: boolean } = {}
		local function emit(item: any)
			if emitted[item.id] then
				return
			end
			emitted[item.id] = true
			item.is_root = false
			item.title = lane_title(item.row, locale.s("chat.forks.fork"))
			item.fork_point = item.point
			table.insert(ordered, item)
			for _, child in children_of[item.id] or {} do
				emit(child)
			end
		end
		for i = #left_direct, 1, -1 do
			emit(left_direct[i])
		end
		table.insert(ordered, root_lane)
		for _, item in right_direct do
			emit(item)
		end

		-- Fork-point rows are reactive: the transcripts fill row_positions as
		-- they lay out. Each lane anchors against its own source lane's row
		-- map and placed top (the root for direct forks, the source fork for a
		-- nested fork), keeping fork_y/branch_y absolute row coordinates.
		local lanes_by_id: { [string]: any } = { [fam.root] = root_lane }
		for _, lane in ordered do
			lanes_by_id[lane.id] = lane
		end
		for _, lane in ordered do
			if not lane.is_root then
				local source = lanes_by_id[lane.source_id] or root_lane
				lane.source = source
				local source_top = source.top or 0
				local row = M.row_pos(source.id, lane.fork_point)
				local rel_fork_y: number? = nil
				local rel_branch_y: number? = nil
				if row then
					rel_fork_y = row.y
					local card_y, card_h = card_span(row)
					rel_branch_y = card_y + card_h / 2
				end
				lane.fork_y = if rel_fork_y ~= nil then source_top + rel_fork_y else nil
				lane.branch_y = if rel_branch_y ~= nil then source_top + rel_branch_y else nil
				lane.top = if lane.branch_y and lane.branch_y > 0 then math.floor(lane.branch_y) else 0
			end
		end

		local ask_map = asks:get()
		local body_h = math.max(0, view_height:get())
		local active_idx = 1
		for i, lane in ordered do
			if lane.id == a then
				active_idx = i
				break
			end
		end
		-- Every lane is exactly as wide as the composer's input column: its
		-- configured conversation width, clamped the same way the composer is
		-- by the page's side room on a narrow window. Adjacent lanes stay one
		-- compact GAP apart at every window width; the active lane is centered
		-- in the view, and the equal room at each end peeks the neighbours.
		local w = width_now()
		local prose = prefs.conversation_width:get() + PROSE_EXTRA
		local col_w = math.max(1, math.min(prefs.conversation_width:get(), w - 2 * Dock.SIDES_PX))
		local card_margin = PEEK_SIDE + math.max(0, (col_w - 2 * PEEK_SIDE - prose) / 2)
		for i, lane in ordered do
			lane.index = i
			lane.active = lane.id == a
			lane.w = col_w
			lane.ask = ask_map[lane.id]
			local offset_y = if lane.branch_y and lane.branch_y > 0 then lane.branch_y else 0
			-- The lane opens below the fork point, but its transcript viewport
			-- keeps the room from the fork-point row's top: the visible foot is
			-- the same body foot, while the first new row stays at the top of
			-- its transcript instead of scrolling out of reach.
			local height_from = if lane.is_root then 0 else (lane.fork_y or offset_y)
			lane.h = math.max(0, body_h - offset_y)
			lane.content_h = math.max(0, body_h - height_from)
			lane.display_side = if i < active_idx then "left" elseif i > active_idx then "right" else "center"
			-- Keep the visible 200px slice at the edge beside the active lane:
			-- a right peek shows its cards' left edge and continues right
			-- offscreen; a left peek shows its cards' right edge and continues
			-- left offscreen.
			lane.peek_x = if lane.display_side == "left"
				then math.max(0, col_w - PEEK_SIDE - prose - card_margin)
				else PEEK_SIDE - card_margin
		end
		return ordered
	end)

	-- Room the lanes keep at each end of the row: half the view left over
	-- after the lane's composer width, so an active lane at offset `(idx-1) *
	-- pitch` sits exactly centered under the window's composer, with equal
	-- peeks of its neighbours on either side.
	local function pads_of(list: { any }): (number, number)
		if #list == 0 then
			return 0, 0
		end
		local pad = math.max(0, (width_now() - list[1].w) / 2)
		return pad, pad
	end

	local function row_width_of(list: { any }): number
		if #list == 0 then
			return width_now()
		end
		local left, right = pads_of(list)
		return #list * list[1].w + (#list - 1) * GAP + left + right
	end

	-- Where a lane's left edge sits at offset 0, and so the offset that puts
	-- lane `idx` at the horizontal center of the view: each lane advances by
	-- the full lane pitch (its width plus the gap after it). The view can
	-- only go as far as its content allows, so the target is clamped to the
	-- reachable limit: a target beyond it is not a user scroll.
	local function offset_for(lanes_list: { any }, idx: number): number
		local first = lanes_list[1]
		local w = first and first.w or width_now()
		if idx <= 1 then
			return 0
		end
		return (idx - 1) * (w + GAP)
	end

	local function lane_offset(lanes_list: { any }, idx: number): number
		local max_offset = math.max(0, row_width_of(lanes_list) - width_now())
		return math.max(0, math.min(offset_for(lanes_list, idx), max_offset))
	end

	local function lane_top(lane: any): number
		if lane.is_root then
			return 0
		end
		-- The lane is placed with `math.floor(branch_y)` as its top;
		-- read the same snapped value so connector y matches rendered rows.
		return if lane.branch_y and lane.branch_y > 0 then math.floor(lane.branch_y) else 0
	end

	local function lane_x(lane: any): number
		local left = pads_of(lanes_out:get())
		return left + (lane.index - 1) * (lane.w + GAP)
	end

	local scroll_offset = ui.state("chat_forks_scroll_offset", 0)

	-- The branch arrows, in the horizontal row's own coordinates: from beside
	-- the fork-point message on the source lane, across the gap, then down
	-- to the fork's first new message (or the composer when it has none yet).
	-- Both endpoints are read from the lanes' own rendered geometry, and a
	-- connector is only drawn while its source anchor and enough of its target
	-- lane are in the visible row window.
	local connectors = ui.computed(function(): { any }
		local list = lanes_out:get()
		if #list <= 1 then
			return {}
		end
		local left_pad = pads_of(list)
		local function x_of(lane: any): number
			return left_pad + (lane.index - 1) * (lane.w + GAP)
		end
		local root_lane: any = nil
		local by_id: { [string]: any } = {}
		for _, lane in list do
			by_id[lane.id] = lane
			if lane.is_root then
				root_lane = lane
			end
		end
		local body_h = math.max(0, view_height:get())
		local dock_h = math.max(0, shared.dock_h:get())
		local scroll_at = scroll_offset:get()
		local vis_left = scroll_at
		local vis_right = scroll_at + width_now()
		local out: { any } = {}
		for _, lane in list do
			if not lane.is_root then
				local source = if lane.source_id and by_id[lane.source_id] then by_id[lane.source_id] else (root_lane or list[1])
				local source_x = x_of(source)
				local lane_x = x_of(lane)
				local dir = if lane_x + lane.w * 0.5 >= source_x + source.w * 0.5 then 1 else -1
				local source_top = lane_top(source)
				local point_row = M.row_pos(source.id, lane.fork_point)
				local sy = lane.branch_y or source_top
				if point_row then
					local card_y, card_h = card_span(point_row)
					sy = source_top + card_y + card_h / 2
				end
				local sx = if dir > 0 then source_x + source.w - 10 else source_x + 10
				-- The source edge may be offscreen (a 3rd fork or a nested fork
				-- opened while its source is two lanes away): keep the connector
				-- so its visible leg still enters from that source's side, while
				-- the row's scroll viewport clips the offscreen part.
				-- The target is the horizontal center of the fork lane: the same
				-- center as the composer (when active) and as the lane's first new
				-- message card (when populated). A lane whose center is offscreen
				-- cannot show its arrowhead, so leave it unattached.
				local dx = lane_x + lane.w * 0.5
				if dx < vis_left + 4 or dx > vis_right - 4 then
					continue
				end
				local first = lane.first_new
				local to_input = first == nil or first == ""
				local lane_t = lane_top(lane)
				local dy = 0
				if to_input then
					-- The docked composer is in row coordinates at the foot of every
					-- lane; its top is the target for an empty fork.
					dy = if dock_h > 0 then math.max(0, body_h - Dock.GAP - dock_h) else math.max(0, body_h - 12)
				else
					local row = M.row_pos(lane.id, first)
					local row_y = if row then row.y else 0
					local card_y = if row then (row.card_y or row_y + ROW_TOP_GAP) else row_y + ROW_TOP_GAP
					-- Aim at the top edge of the first new message card, in its lane.
					dy = lane_t + card_y
				end
				-- The route is horizontal then down. If there is no room for a
				-- downward leg, omit the connector rather than pointing up.
				if dy < sy + 8 then
					continue
				end
				-- If the target message has scrolled out of its lane, do not
				-- draw an arrow to a place outside the lane's view.
				if not to_input and dy > lane_t + math.max(0, lane.h) - 4 then
					continue
				end
				-- A non-adjacent fork rises above the lanes between source and
				-- target before crossing; stagger the rail by span so two far
				-- forks from the same source do not draw over each other.
				local rail_y: number? = nil
				local source_idx = source.index or 1
				local lane_idx = lane.index or 1
				if math.abs(lane_idx - source_idx) > 1 then
					local lo = math.min(source_idx, lane_idx) + 1
					local hi = math.max(source_idx, lane_idx) - 1
					local min_top: number? = nil
					for j = lo, hi do
						local mid = list[j]
						if mid then
							local t = lane_top(mid)
							if min_top == nil or t < min_top then
								min_top = t
							end
						end
					end
					if min_top ~= nil and min_top > 12 and sy > min_top - 2 then
						local span = math.abs(lane_idx - source_idx)
						rail_y = math.max(2, min_top - 6 - span * 3)
					end
				end
				table.insert(out, { id = lane.id, sx = sx, sy = sy, dx = dx, dy = dy, to_input = to_input, rail_y = rail_y })
			end
		end
		return out
	end)

	-- Only show the lane layout when there is at least one fork (otherwise
	-- the chat page stays exactly as it was).
	local has_forks = ui.computed(function(): boolean
		local list = lanes_out:get()
		return #list > 1
	end)

	local split = ui.computed(function(): any
		local list = lanes_out:get()
		local left, right: { any } = {}, {}
		local current: any = nil
		for i, lane in list do
			if lane.active then
				current = lane
			elseif current == nil then
				table.insert(left, lane)
			else
				table.insert(right, lane)
			end
		end
		return { left = left, right = right, active = current }
	end)
	local left_lanes = ui.computed(function(): { any }
		return split:get().left
	end)
	local right_lanes = ui.computed(function(): { any }
		return split:get().right
	end)
	local active_lane = ui.computed(function(): any
		return split:get().active
	end)

	local expected_offset = scroll_offset:peek()
	local scroll_token = 0
	-- (The offset the view is being put at, while it is being put there: the
	-- centring runs once the row is laid out at its new width, so the scroll
	-- view does not clamp the put to the previous extent, and while it is on
	-- its way the offset's changes are not the person's scrolling.)
	local centering: number? = nil

	local function center_on(lanes_list: { any }, idx: number)
		expected_offset = lane_offset(lanes_list, idx)
		centering = expected_offset
		if math.abs(scroll_offset:peek() - expected_offset) >= 0.5 then
			scroll_offset:set(expected_offset)
		end
	end

	local last_center: string? = nil
	ui.effect(function()
		local list = lanes_out:get()
		-- (Read so this runs once the row has been laid out at the width the
		-- offsets are measured in.)
		local laid = row_width:get()
		if #list <= 1 then
			return
		end
		local idx = 1
		for i, lane in list do
			if lane.active then
				idx = i
				break
			end
		end
		local key = `{list[idx].id}:{#list}:{list[1].w}:{laid}:{width_now()}`
		if key == last_center then
			return
		end
		last_center = key
		center_on(list, idx)
	end)

	-- Horizontal scrolling settles on the nearest lane and navigates there.
	ui.effect(function()
		local at = scroll_offset:get()
		local list = lanes_out:get()
		if #list <= 1 then
			centering = nil
			return
		end
		-- (While the view is being put at a lane, the offset's changes are
		-- the put's, not the person's scrolling: `center_on` carries it. Once
		-- it rests there — or the view's own limit keeps it from it — the
		-- offset is the person's again.)
		if centering ~= nil then
			if math.abs(at - expected_offset) < 0.5 then
				centering = nil
				return
			end
			local want = expected_offset
			ui.after(0, function()
				if centering == want and math.abs(scroll_offset:peek() - want) >= 0.5 then
					centering = nil
				end
			end)
			return
		end
		if math.abs(at - expected_offset) < 0.5 then
			return
		end
		local first = list[1]
		if not first then
			return
		end
		scroll_token += 1
		local token = scroll_token
		ui.after(140, function()
			if token ~= scroll_token then
				return
			end
			local list_now = lanes_out:peek()
			if #list_now <= 1 then
				return
			end
			local at_now = scroll_offset:peek()
			local target: any = nil
			local target_idx = 1
			local best = math.huge
			for i, lane in list_now do
				local distance = math.abs(lane_offset(list_now, i) - at_now)
				if distance < best then
					target, best, target_idx = lane, distance, i
				end
			end
			if target then
				if target.active then
					center_on(list_now, target_idx)
				else
					props.on_open(target.id)
				end
			end
		end)
	end)

	local function lane_node(lane: any): Node
		local function at_x(): number
			return lane_x(lane)
		end
		local function at_y(): number
			return lane_top(lane)
		end
		if lane.active then
			return ui.column {
				id = `fork-lane-{lane.id}`,
				class = "fork-lane fork-lane-active",
				absolute = true,
				left = at_x,
				top = at_y,
				w = lane.w,
				h = lane.h,
				min_h = 0,
				shrink = 0,
				relative = true,
				props.center(),
			}
		end
		if lane.is_root then
			return PeekRoot {
				lane = lane,
				left = at_x,
				top = at_y,
				on_open = function()
					props.on_open(lane.id)
				end,
			}
		end
		return PeekLane {
			lane = lane,
			left = at_x,
			top = at_y,
			on_open = function()
				props.on_open(lane.id)
			end,
		}
	end

	local chips = ui.scroll_x {
		id = "fork-chips",
		w_full = true,
		h = 38,
		px = "$space.3",
		items = "center",
		justify = "start",
		gap = "$space.1",
		fade_x = { 16, 16 },
		overflow_x = "auto",
		ui.row {
			gap = "$space.1",
			items = "center",
			ui.each(ui.computed(function(): { any }
				return lanes_out:get()
			end), function(lane: any): Node
				local copy = table.clone(lane)
				copy.open = function()
					props.on_open(lane.id)
				end
				return lane_chip(copy)
			end, { key = function(lane: any): string
				return lane.id
			end }),
		},
	}

	local body = ui.scroll_x {
		id = "fork-lanes",
		w_full = true,
		grow = 1,
		min_h = 0,
		offset = scroll_offset,
		fade_x = { 16, 16 },
		on_resize = function(size: { w: number, h: number })
			local w = math.floor(size.w)
			if w > 0 and math.abs(w - view_width:peek()) >= 1 then
				view_width:set(w)
			end
			local h = math.floor(size.h)
			if h > 0 and math.abs(h - view_height:peek()) >= 1 then
				view_height:set(h)
			end
		end,
		ui.div {
			relative = true,
			w = function(): number
				return row_width_of(lanes_out:get())
			end,
			on_resize = function(size: { w: number, h: number })
				local w = math.floor(size.w)
				if w > 0 and math.abs(w - row_width:peek()) >= 1 then
					row_width:set(w)
				end
			end,
			h_full = true,
			ui.each(left_lanes, function(lane: any): Node
				return lane_node(lane)
			end, { key = function(lane: any): string
				return lane.id
			end }),
			ui.each(ui.computed(function(): { any }
				local lane = active_lane:get()
				return if lane then { lane } else {}
			end), function(lane: any): Node
				return lane_node(lane)
			end, { key = function(lane: any): string
				return lane.id
			end }),
			ui.each(right_lanes, function(lane: any): Node
				return lane_node(lane)
			end, { key = function(lane: any): string
				return lane.id
			end }),
			ui.each(connectors, function(con: any): Node
				return ui.canvas {
					id = `fork-connector-{con.id}`,
					class = if con.to_input
						then "fork-connector fork-branch fork-connector-to-input"
						else "fork-connector fork-branch fork-connector-to-message",
					absolute = true,
					left = 0,
					top = 0,
					w = function(): number
						return row_width_of(lanes_out:get())
					end,
					h = function(): number
						return math.max(1, view_height:get())
					end,
					pointer_events = "none",
					draw = function(c: any)
						local cur: any = nil
						for _, item in connectors:get() do
							if item.id == con.id then
								cur = item
								break
							end
						end
						if not cur then
							return
						end
						local color = "$text.tertiary"
						local size = 7
						local tip_y = cur.dy - size * 0.7
						local path = if cur.rail_y
							then vertical_rail(cur.sx, cur.sy, cur.dx, tip_y, cur.rail_y, 12)
							else rounded_elbow(cur.sx, cur.sy, cur.dx, tip_y, 12)
						c:stroke(path, color, 1.25, { cap = "round" })
						arrow_head(c, cur.dx, cur.dy, 0, 1, color, size)
					end,
				}
			end, { key = function(con: any): string
				return con.id
			end }),
		},
	}

	local view = ui.column {
		id = "fork-view",
		w_full = true,
		h_full = true,
		min_h = 0,
		chips,
		body,
	}
	return ui.presence(function(): string?
		return if has_forks:get() then "forks" else "plain"
	end, function(kind: string): Node
		if kind == "plain" then
			return props.center()
		end
		return view
	end, { w_full = true, h_full = true, min_h = 0 })
end

M.Layout = ui.component(LayoutView)

return M

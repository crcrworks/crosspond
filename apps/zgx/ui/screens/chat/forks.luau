--!strict
-- A conversation's forked lanes, as horizontal branches inside the chat
-- view: the root conversation in the middle, its forks on either side,
-- branching from the vertical height of the message they forked at.
--
-- The top strip carries a chip for each lane (root and forks), with the
-- unread count and any waiting/working indicator, and clicking one goes to
-- that lane. A peeking adjacent lane shows its own side of the branch and
-- clicking a message in it goes there too; scrolling the lanes sideways
-- settles on the nearest lane and opens it.
--
--   Forks.Layout { session = fn, center = node, on_open = fn(id) }
--   Forks.note_row(session, message, y, h)   -- the transcript's row heights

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

-- How much of the neighboring lane shows beside the active chat (and how
-- tight the lanes sit and the space they leave each side): the forked chat
-- reads as a lane right beside the conversation, not a sliver at the
-- window's edge. The peeked lane keeps the active chat's prose measure and
-- is anchored toward that visible edge, so it reads as a full conversation
-- continuing offscreen rather than reflowing into the peek slice.
local PEEK = 200
local GAP = 8
local PEEK_SIDE = 8
local PROSE_EXTRA = 24
-- The lane's own column width: the conversation's prose measure plus its
-- side inset, so two lanes stay a compact GAP apart on any window width
-- instead of stretching apart as the window grows.
local LANE_SIDE = 20
local CONNECTOR_INSET = 32
-- Where a fork lane starts relative to its fork-point row: the lane opens at
-- the fork-point card's top (BRANCH_START) and the arrow leaves its side a
-- few pixels into the card (BRANCH_ANCHOR). The first new card opens one
-- transcript gap (ROW_TOP_GAP) below the lane top, so the connector has a
-- genuine downward leg instead of collapsing onto the source row.
local BRANCH_START = 16
local BRANCH_ANCHOR = 20
local ROW_TOP_GAP = 16

local row_positions = ui.shared("chat_forks.row_positions", {} :: { [string]: { [string]: { y: number, h: number } } })
local seams = ui.shared("chat_forks.seams", {} :: { [string]: { fork: boolean, entry: string?, title: string?, first_new: string?, first_new_role: string?, first_new_text: string? } })
local asks = ui.shared("chat.asks", {} :: { [string]: string })

-- Remember where a message's row lies inside its transcript's viewport, so
-- a branch can stand at the fork-point message's height.
function M.note_row(session: string?, id: string, y: number, h: number)
	if not session or id == "" then
		return
	end
	local all = row_positions:peek()
	local mine = all[session]
	local prev = if mine then mine[id] else nil
	if prev and math.abs(prev.y - y) < 0.5 and math.abs(prev.h - h) < 0.5 then
		return
	end
	local next_all = table.clone(all)
	local next_mine: { [string]: { y: number, h: number } } = if mine then table.clone(mine) else {}
	next_mine[id] = { y = y, h = h }
	next_all[session] = next_mine
	row_positions:set(next_all)
end

function M.row_pos(session: string?, id: string?): { y: number, h: number }?
	if not session or not id or id == "" then
		return nil
	end
	local mine = row_positions:get()[session]
	return if mine then mine[id] else nil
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

-- The lane's fork point, as its own row or seam says: a fork point recorded
-- on the row (fixtures / newer hosts), a just-made branch, or the fork seam
-- at the start of its transcript.
local function fork_of(child: any, messages: { any }?, branches: any): string?
	local from_message: string? = nil
	local has_seam = false
	for _, m in messages or {} do
		if m.role == "fork" then
			has_seam = true
			local point = m.fork_point_entry_id or (type(m.fork) == "table" and m.fork.entry) or nil
			if type(point) == "string" and point ~= "" then
				from_message = point
			end
		end
	end
	local marker: string? = nil
	for _, v in {
		child.fork_point_entry_id,
		child.fork_point,
		child.forkPointEntryId,
		if type(child.fork) == "table" then child.fork.entry else nil,
	} do
		if type(v) == "string" and v ~= "" then
			marker = v
			break
		end
	end
	if marker ~= nil then
		return marker
	end
	if from_message ~= nil then
		return from_message
	end
	local branch = branches[child.id]
	if branch and type(branch.boundary) == "string" and branch.boundary ~= "" then
		return branch.boundary
	end
	if has_seam or (type(child.fork) == "table") or child.fork == true or child.child_kind == "fork" or branch ~= nil then
		return ""
	end
	return nil
end

local function watcher_slot(id: string): string
	return `fork:{id}`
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
	for _, key in { "fork_point", "fork_point_entry_id", "forkPointEntryId" } do
		local v = child[key]
		if type(v) == "string" and v ~= "" then
			return true
		end
	end
	return false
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
	local start = 1
	local seam: number? = nil
	for i, m in list do
		if m.role == "fork" then
			seam = i
			start = i + 1
			break
		end
	end
	-- No seam: the list is already what shows, returned as-is. A copy made
	-- here would hand the transcript a new list identity on every read
	-- (issue #1143 follow-up: a bot conversation's send then moved instead
	-- of appending in place).
	if not seam then
		return list
	end
	local out: { any } = {}
	for i = start, #list do
		local m = list[i]
		if m.role ~= "fork" then
			table.insert(out, m)
		end
	end
	return out
end

local function first_after_seam(list: { any }): any?
	local start = 1
	for i, m in list do
		if m.role == "fork" then
			start = i + 1
			break
		end
	end
	for i = start, #list do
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
local PeekLane = ui.component(function(props: { lane: any, on_open: () -> () }): Node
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
		w = lane.w,
		h = lane.h,
		shrink = 0,
		relative = true,
		overflow_x = "hidden",
		overflow_y = "hidden",
		cursor = "pointer",
		mt = if lane.branch_y and lane.branch_y > 0 then ui.raw(math.floor(lane.branch_y), "the fork point's branch height in the root lane") else 0,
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
				on_row_pos = function(id: string, y: number, h: number)
					M.note_row(lane.id, id, y, h)
				end,
			},
		},
	}
end)

-- A non-active root lane (when a fork is the chat open): the whole root
-- transcript, watched beside the active chat.
local PeekRoot = ui.component(function(props: { lane: any, on_open: () -> () }): Node
	local lane = props.lane
	local view = lanes.view(watcher_slot(lane.id))
	local offset = ui.use_state(0)
	local entering = ui.use_state(nil :: string?)
	return ui.div {
		id = `fork-lane-{lane.id}`,
		class = "fork-lane fork-lane-peek fork-lane-root",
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
				on_row_pos = function(id: string, y: number, h: number)
					M.note_row(lane.id, id, y, h)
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
		local next: { [string]: { fork: boolean, entry: string?, title: string?, first_new: string?, first_new_role: string?, first_new_text: string? } } = {}
		for _, c in base:get().children do
			if c.id == a or not conversational(c) then
				continue
			end
			if not watched[c.id] then
				continue
			end
			local list = lanes.view(watcher_slot(c.id)).messages:get()
			for _, m in list do
				if m.role == "fork" then
					local entry = m.fork_point_entry_id or (m.fork and m.fork.entry) or nil
					if entry == "" then
						entry = nil
					end
					local title = m.source_title or (m.fork and m.fork.title) or nil
					local first = first_after_seam(list)
					next[c.id] = {
						fork = true,
						entry = entry,
						title = title,
						first_new = if first then first.id else nil,
						first_new_role = if first then first.role else nil,
						first_new_text = if first and type(first.text) == "string" then first.text else nil,
					}
					break
				end
			end
		end
		local before = seams:peek()
		local changed = false
		for id, v in next do
			local old = before[id]
			if not old or old.fork ~= v.fork or old.entry ~= v.entry or old.title ~= v.title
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

	-- Where the root's fork-point rows are (reactive: the transcript's effect
	-- fills this as rows lay out and scroll). A fork lane starts just below
	-- the point its branch arrow leaves the card, leaving a downward leg to
	-- the first new row.
	local function root_fork_y(point: string?): number?
		local fam = base:get()
		local row = M.row_pos(fam.root, point)
		return if row then row.y else nil
	end
	local function root_branch_y(point: string?): number?
		local y = root_fork_y(point)
		return if y then y + BRANCH_START else nil
	end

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
		local forks: { any } = {}
		local seen_forks: { [string]: boolean } = {}
		for _, c in fam.children do
			if c.id == fam.root or not conversational(c) then
				continue
			end
			local point: string? = nil
			local first_new: string? = nil
			local first_new_role: string? = nil
			local first_new_text: string? = nil
			if c.id == a then
				point = fork_of(c, active_msgs, branches)
				local first = first_after_seam(active_msgs)
				first_new = if first then first.id else nil
				first_new_role = if first then first.role else nil
				first_new_text = if first and type(first.text) == "string" then first.text else nil
				if point == nil then
					local seam = seam_map[c.id]
					if seam and seam.fork then
						point = seam.entry or ""
					end
				end
			else
				local seam = seam_map[c.id]
				if fork_hint(c, branches) then
					point = fork_of(c, nil, branches)
					if point == nil or point == "" then
						point = if seam and seam.fork then (seam.entry or "") else (point or "")
					end
				elseif seam and seam.fork then
					point = seam.entry or ""
				end
				if seam and seam.fork then
					first_new = seam.first_new
					first_new_role = seam.first_new_role
					first_new_text = seam.first_new_text
				end
			end
			if point ~= nil then
				seen_forks[c.id] = true
				table.insert(forks, {
					row = c,
					point = point,
					first_new = first_new,
					first_new_role = first_new_role,
					first_new_text = first_new_text,
				})
			end
		end
		-- Recognise the active chat as a fork if its own transcript says so,
		-- even when it no longer appears in the root's child list.
		if a ~= fam.root and not seen_forks[a] then
			local point = fork_of({ id = a }, active_msgs, { [a] = branches[a] })
			if point ~= nil then
				local row = fam.by_id[a] or { id = a, title = locale.s("chat.forks.fork") }
				local first = first_after_seam(active_msgs)
				seen_forks[a] = true
				table.insert(forks, {
					row = row,
					point = point,
					first_new = if first then first.id else nil,
					first_new_role = if first then first.role else nil,
					first_new_text = if first and type(first.text) == "string" then first.text else nil,
				})
			end
		end
		-- Keep only real child conversations of the root; the active fork is
		-- already included above if it is one.
		local w = width_now()
		local left, right = {}, {}
		for i, f in forks do
			local side = if i % 2 == 1 then "right" else "left"
			f.side = side
			if side == "right" then
				table.insert(right, f)
			else
				table.insert(left, f)
			end
		end
		-- Left lanes are ordered farthest..nearest the root (alternating by
		-- creation: the second fork sits left of the first).
		local ordered: { any } = {}
		local root_row = fam.by_id[fam.root] or { id = fam.root, title = locale.s("chat.forks.conversation") }
		for _, f in left do
			table.insert(ordered, {
				id = f.row.id,
				row = f.row,
				title = lane_title(f.row, locale.s("chat.forks.fork")),
				is_root = false,
				side = "left",
				fork_point = f.point,
				first_new = f.first_new,
				first_new_role = f.first_new_role,
				first_new_text = f.first_new_text,
				fork_y = root_fork_y(f.point),
				branch_y = root_branch_y(f.point),
			})
		end
		table.insert(ordered, {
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
		})
		for _, f in right do
			table.insert(ordered, {
				id = f.row.id,
				row = f.row,
				title = lane_title(f.row, locale.s("chat.forks.fork")),
				is_root = false,
				side = "right",
				fork_point = f.point,
				first_new = f.first_new,
				first_new_role = f.first_new_role,
				first_new_text = f.first_new_text,
				fork_y = root_fork_y(f.point),
				branch_y = root_branch_y(f.point),
			})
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
		-- Room each side is only kept for a lane that is actually there: a
		-- fork alone on one side leaves the active chat the other side's
		-- width, and the peeking lane shows PEEK of its conversation. The
		-- lane column itself stays at the conversation's prose width so the
		-- gap between adjacent lanes is the same compact distance at every
		-- window width (or shrinks to fit a narrow window, keeping the peek).
		local sides = (if active_idx > 1 then 1 else 0) + (if active_idx < #ordered then 1 else 0)
		local prose = prefs.conversation_width:get() + PROSE_EXTRA
		local lane_max = prose + 2 * LANE_SIDE
		local col_w = math.max(360, math.min(lane_max, w - (PEEK + GAP) * sides))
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

	-- Room the lanes keep at each end of the row: only where a lane peeks.
	local function pads_of(list: { any }): (number, number)
		local idx = 1
		for i, lane in list do
			if lane.active then
				idx = i
				break
			end
		end
		return if idx > 1 then PEEK else 0, if idx < #list then PEEK else 0
	end

	local function row_width_of(list: { any }): number
		if #list == 0 then
			return width_now()
		end
		local left, right = pads_of(list)
		return #list * list[1].w + (#list - 1) * GAP + left + right
	end

	-- Where a lane's left edge sits at offset 0, and so the offset that puts
	-- lane `idx` at its place in the view: the first lane opens at the left
	-- edge, any other one past a peeking lane and the gap after it. The view
	-- can only go as far as its content allows, so the target is clamped to
	-- the reachable limit: a target beyond it is not a user scroll.
	local function offset_for(lanes_list: { any }, idx: number): number
		local first = lanes_list[1]
		local w = first and first.w or width_now()
		if idx <= 1 then
			return 0
		end
		return (idx - 1) * (w + GAP) - GAP
	end

	local function lane_offset(lanes_list: { any }, idx: number): number
		local max_offset = math.max(0, row_width_of(lanes_list) - width_now())
		return math.max(0, math.min(offset_for(lanes_list, idx), max_offset))
	end

	local function lane_top(lane: any): number
		if lane.is_root then
			return 0
		end
		-- The lane is placed with `math.floor(branch_y)` as its top margin;
		-- read the same snapped value so connector y matches rendered rows.
		return if lane.branch_y and lane.branch_y > 0 then math.floor(lane.branch_y) else 0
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
		for _, lane in list do
			if lane.is_root then
				root_lane = lane
			end
		end
		local body_h = math.max(0, view_height:get())
		local dock_h = math.max(0, shared.dock_h:get())
		local prose = prefs.conversation_width:get() + PROSE_EXTRA
		local scroll_at = scroll_offset:get()
		local vis_left = scroll_at
		local vis_right = scroll_at + width_now()
		local function content_bounds(lane: any): (number, number)
			local side = if lane.active then LANE_SIDE else PEEK_SIDE
			local inner = x_of(lane) + (if lane.active then 0 else (lane.peek_x or 0))
			local avail = math.max(0, lane.w - 2 * side)
			local width = math.min(prose, avail)
			local extra = math.max(0, (avail - width) / 2)
			return inner + side + extra, width
		end
		local out: { any } = {}
		for _, lane in list do
			if not lane.is_root then
				local source = root_lane or list[1]
				local source_x = x_of(source)
				local lane_x = x_of(lane)
				local dir = if lane_x + lane.w * 0.5 >= source_x + source.w * 0.5 then 1 else -1
				local source_top = lane_top(source)
				local point_row = M.row_pos(source.id, lane.fork_point)
				local point_y = if point_row then point_row.y else math.max(0, (lane.branch_y or 0) - BRANCH_START)
				local sy = source_top + point_y + BRANCH_ANCHOR
				local sx = if dir > 0 then source_x + source.w - 10 else source_x + 10
				-- The source edge the arrow leaves must be on screen.
				if sx < vis_left + 4 or sx > vis_right - 4 then
					continue
				end
				-- Only draw toward a lane with room for the arrowhead, and keep
				-- the vertical leg inside that visible slice rather than at the
				-- viewport edge. A narrow peek slice gets a proportionally
				-- smaller inset so the arrow lands within what is on screen.
				local lane_left = lane_x
				local lane_right = lane_x + lane.w
				local slice_l = math.max(vis_left, lane_left)
				local slice_r = math.min(vis_right, lane_right)
				local slice_w = slice_r - slice_l
				if slice_w < 16 then
					continue
				end
				local inset = math.min(CONNECTOR_INSET, slice_w / 2)
				local first = lane.first_new
				local to_input = first == nil or first == ""
				local card_left, card_w = content_bounds(lane)
				local dx = if dir > 0 then card_left + inset else card_left + card_w - inset
				if not to_input and lane.first_new_role == "user" then
					local text = lane.first_new_text or ""
					local bubble = math.min(card_w, math.max(44, #text * 9 + 32))
					dx = card_left + card_w - bubble + 20
				end
				dx = math.max(slice_l + inset, math.min(dx, slice_r - inset))
				if to_input then
					-- The composer is the one docked input over the chat pane,
					-- centred in the view; an empty fork's arrow only has a real
					-- destination while its visible slice overlaps that input.
					local conv_w = math.min(prefs.conversation_width:get(), width_now())
					local comp_l = scroll_at + math.max(0, (width_now() - conv_w) / 2)
					local comp_r = scroll_at + math.min(width_now(), (width_now() + conv_w) / 2)
					if dx < comp_l - 1 or dx > comp_r + 1 then
						continue
					end
				end
				local lane_t = lane_top(lane)
				local dy = 0
				if to_input then
					-- The docked composer is in row coordinates at the foot of
					-- every lane; its top is the target.
					dy = if dock_h > 0 then math.max(0, body_h - Dock.GAP - dock_h) else math.max(0, body_h - 12)
				else
					local row = M.row_pos(lane.id, first)
					local row_y = if row then row.y else 0
					-- The first displayed row opens under the transcript's turn
					-- gap; stop just at the card's top edge, never inside it.
					dy = lane_t + row_y + ROW_TOP_GAP - 0.5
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
				table.insert(out, { id = lane.id, sx = sx, sy = sy, dx = dx, dy = dy, to_input = to_input })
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
			local best = math.huge
			for i, lane in list_now do
				local distance = math.abs(lane_offset(list_now, i) - at_now)
				if distance < best then
					target, best = lane, distance
				end
			end
			if target and not target.active then
				props.on_open(target.id)
			end
		end)
	end)

	local function lane_node(lane: any): Node
		if lane.active then
			return ui.column {
				id = `fork-lane-{lane.id}`,
				class = "fork-lane fork-lane-active",
				w = lane.w,
				h = lane.h,
				min_h = 0,
				shrink = 0,
				relative = true,
				mt = if lane.branch_y and lane.branch_y > 0 then ui.raw(math.floor(lane.branch_y), "the fork point's branch height in the root lane") else 0,
				props.center(),
			}
		end
		if lane.is_root then
			return PeekRoot {
				lane = lane,
				on_open = function()
					props.on_open(lane.id)
				end,
			}
		end
		return PeekLane {
			lane = lane,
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
		wheel_across = true,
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
		wheel_across = true,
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
		ui.row {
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
			items = "start",
			gap = ui.raw(GAP, "the gap between horizontal lanes"),
			pl = function(): number
				local left = pads_of(lanes_out:get())
				return ui.raw(left, "room for a lane peeking on the left of the active chat")
			end,
			pr = function(): number
				local _, right = pads_of(lanes_out:get())
				return ui.raw(right, "room for a lane peeking on the right of the active chat")
			end,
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
						c:stroke(rounded_elbow(cur.sx, cur.sy, cur.dx, tip_y, 12), color, 1.25, { cap = "round" })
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

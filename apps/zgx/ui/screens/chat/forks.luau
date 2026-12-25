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

local row_positions = ui.shared("chat_forks.row_positions", {} :: { [string]: { [string]: { y: number, h: number } } })
local seams = ui.shared("chat_forks.seams", {} :: { [string]: { fork: boolean, entry: string?, title: string? } })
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

function M.row_y(session: string?, id: string?): number?
	if not session or not id or id == "" then
		return nil
	end
	local mine = row_positions:get()[session]
	local row = if mine then mine[id] else nil
	return if row then row.y else nil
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

-- A fork's peeked transcript: from the fork point down. A real fork document
-- is the copied prefix up to the boundary followed by the seam entry, so
-- include the boundary message just above the seam (when the seam names it):
-- a fork with no reply yet still has the message it forked from to show, and
-- the peek starts at the fork point. Fixtures with seam-first lists keep just
-- the seam and its messages.
local function peek_messages(list: { any }): { any }
	local seam_at: number? = nil
	local point: string? = nil
	for i, m in list do
		if m.role == "fork" then
			seam_at = i
			local p = m.fork_point_entry_id or (type(m.fork) == "table" and m.fork.entry) or nil
			if type(p) == "string" and p ~= "" then
				point = p
			end
			break
		end
	end
	local start = 1
	if seam_at then
		start = seam_at
		local prev = if seam_at > 1 then list[seam_at - 1] else nil
		if prev and (point == nil or prev.id == point) then
			start = seam_at - 1
		end
	end
	local out: { any } = {}
	for i = start, #list do
		table.insert(out, list[i])
	end
	return out
end

-- A peeking lane's own transcript (the messages from its fork seam down).
local PeekLane = ui.component(function(props: { lane: any, on_open: () -> () }): Node
	local lane = props.lane
	local view = lanes.view(watcher_slot(lane.id))
	local offset = ui.use_state(0)
	local shown = ui.use_state({} :: { any })
	ui.effect(function()
		shown:set(peek_messages(view.messages:get()))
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
		mt = if lane.branch_y and lane.branch_y > 0 then ui.raw(math.floor(lane.branch_y), "the fork point's height in the root lane") else 0,
		on_click = function()
			props.on_open()
		end,
		-- The elbow from the parent lane toward this one at the fork point.
		ui.div {
			class = "fork-branch",
			absolute = true,
			top = 0,
			left = if (lane.display_side or lane.side) == "right" then ui.raw(-8, "the gap between lanes") else nil,
			right = if (lane.display_side or lane.side) == "left" then ui.raw(-8, "the gap between lanes") else nil,
			w = 8,
			h = 1,
			bg = "$border.strong",
			pointer_events = "none",
		},
		ui.column {
			w = lane.w,
			h = lane.h,
			min_h = 0,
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
			h = lane.h,
			min_h = 0,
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
		local next: { [string]: { fork: boolean, entry: string?, title: string? } } = {}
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
					next[c.id] = { fork = true, entry = entry, title = title }
					break
				end
			end
		end
		local before = seams:peek()
		local changed = false
		for id, v in next do
			local old = before[id]
			if not old or old.fork ~= v.fork or old.entry ~= v.entry or old.title ~= v.title then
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
	-- fills this as rows lay out and scroll).
	local function root_row_y(point: string?): number?
		local fam = base:get()
		return M.row_y(fam.root, point)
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
			if c.id == a then
				point = fork_of(c, active_msgs, branches)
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
			end
			if point ~= nil then
				seen_forks[c.id] = true
				table.insert(forks, { row = c, point = point })
			end
		end
		-- Recognise the active chat as a fork if its own transcript says so,
		-- even when it no longer appears in the root's child list.
		if a ~= fam.root and not seen_forks[a] then
			local point = fork_of({ id = a }, active_msgs, { [a] = branches[a] })
			if point ~= nil then
				local row = fam.by_id[a] or { id = a, title = locale.s("chat.forks.fork") }
				seen_forks[a] = true
				table.insert(forks, { row = row, point = point })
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
				branch_y = root_row_y(f.point),
			})
		end
		table.insert(ordered, {
			id = fam.root,
			row = root_row,
			title = lane_title(root_row, locale.s("chat.forks.conversation")),
			is_root = true,
			side = "center",
			fork_point = nil,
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
				branch_y = root_row_y(f.point),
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
		-- width, and the peeking lane shows PEEK of its conversation.
		local sides = (if active_idx > 1 then 1 else 0) + (if active_idx < #ordered then 1 else 0)
		local col_w = math.max(360, w - (PEEK + GAP) * sides)
		-- The peeked lane renders its transcript at the active chat's prose
		-- measure inside the full lane width; align its cards toward the
		-- visible 200px slice so the conversation continues offscreen instead
		-- of being squeezed into the slice.
		local prose = prefs.conversation_width:get() + PROSE_EXTRA
		local card_margin = PEEK_SIDE + math.max(0, (col_w - 2 * PEEK_SIDE - prose) / 2)
		for i, lane in ordered do
			lane.index = i
			lane.active = lane.id == a
			lane.w = col_w
			lane.ask = ask_map[lane.id]
			local offset_y = if lane.branch_y and lane.branch_y > 0 then lane.branch_y else 0
			if lane.active then
				offset_y = 0
			end
			lane.h = math.max(0, body_h - offset_y)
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

	local scroll_offset = ui.state("chat_forks_scroll_offset", 0)
	local expected_offset = scroll_offset:peek()
	local scroll_token = 0
	-- (The offset the view is being put at, while it is being put there: the
	-- centring runs once the row is laid out at its new width, so the scroll
	-- view does not clamp the put to the previous extent, and while it is on
	-- its way the offset's changes are not the person's scrolling.)
	local centering: number? = nil

	-- Where a lane's left edge sits at offset 0, and so the offset that puts
	-- lane `idx` at its place in the view: the first lane opens at the
	-- left edge, any other one past a peeking lane and the gap after it.
	local function offset_for(lanes_list: { any }, idx: number): number
		local first = lanes_list[1]
		local w = first and first.w or width_now()
		if idx <= 1 then
			return 0
		end
		return (idx - 1) * (w + GAP) - GAP
	end

	local function center_on(lanes_list: { any }, idx: number)
		expected_offset = offset_for(lanes_list, idx)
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
		local key = `{list[idx].id}:{#list}:{list[1].w}:{laid}`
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
				local distance = math.abs(offset_for(list_now, i) - at_now)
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
			w = function(): number
				local list = lanes_out:get()
				if #list == 0 then
					return width_now()
				end
				local left, right = pads_of(list)
				return #list * list[1].w + (#list - 1) * GAP + left + right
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

--!strict
-- A task's workflow as a node graph (the task detail's Workflow graph):
-- every stage the run's frozen template declares is a node, the template's
-- transitions are edges, and the stage the run stands in is set apart from
-- the stages it has left and the stages ahead of it.
--
-- The graph is a pannable, zoomable canvas rather than a fixed two-column
-- list. Its layout is layered left to right: stages follow the forward flow
-- of the template, branches sit in their own lanes, and stages that cycle or
-- loop back are drawn as concise dashed loops below or beside the flow. Long
-- transitions pass through reserved waypoints so they do not run over the
-- nodes and arrows in the intermediate columns. The nodes are dragged by
-- their own bodies in graph coordinates; where they were put is kept for
-- this session (the graph is a reading aid, not ledger data). Scroll or drag
-- the background to pan, pinch or Cmd/Ctrl+scroll to zoom; the toolbar offers
-- zoom in/out, Fit to the pane, and Reset (1:1, auto layout).
--
-- The data is the run the task already carries (`ListTasks` →
-- `task_view` → `workflow_view`): `run.template` is the frozen template
-- (stages, paths, transitions), `run.path` the route, `run.stage` where it is
-- and `run.history` the stages it crossed. The accent trail is only what that
-- history records; the moves the template offers from where the run stands
-- (`run.nextStages`) are not a trail and stay quiet (issue #1076). A run with
-- no frozen template (a fixture, or a row from before templates were data)
-- still draws the one stage it knows.

local locale = require("@ds/locale")
local IconButton = require("@ds/icon_button").IconButton
local Trail = require("@app/screens/panel/task_graph_trail")

local M = {}

local NODE_W = 156
local NODE_H = 30
local ROW_GAP = 12
local COL_GAP = 72
local PAD = 12
local DEFAULT_W = 280
local MAX_H = 480
local MIN_SCALE = 0.12
local MAX_SCALE = 2.5
local FIT_MAX = 1.25
local ZOOM_FACTOR = 1.25
local FIT_MARGIN = 16
local SUB = "$font.size.xs"

-- Where the person put each node, by run and stage, and the view they left
-- the canvas at. Kept in the UI's own state for the session: it is a display
-- preference, and nothing in the engine's task ledger records view geometry.
local positions = ui.state("panel_bot_info_task_graph_positions", {} :: { [string]: { [string]: { x: number, y: number } } })
local views = ui.state("panel_bot_info_task_graph_views", {} :: { [string]: { scale: number, x: number, y: number } })

export type Props = {
	-- The task detail's computed row (reads the store, `:get()`).
	task: any,
}

-- Every stage the frozen template declares, in template order. The whole
-- template is the graph: a path narrows which stages a run may enter, but the
-- stages connected by its transitions stay visible so the person can see where
-- this route sits in the workflow. A template with no top-level stages falls
-- back to its named path; the current stage is always included so the graph
-- never hides where the run is.
local function stages_of(task: any): { string }
	local run = task.run
	local template = if run then run.template else nil
	local out: { string } = {}
	local seen: { [string]: boolean } = {}
	local function add(stage: any)
		if type(stage) == "string" and stage ~= "" and not seen[stage] then
			seen[stage] = true
			table.insert(out, stage)
		end
	end
	if type(template) == "table" then
		local source: { any }? = nil
		if type(template.stages) == "table" and #template.stages > 0 then
			source = template.stages
		else
			local path_name = if run then run.path else nil
			if type(path_name) == "string" and path_name ~= "" and type(template.paths) == "table" then
				for _, path in template.paths do
					if type(path) == "table" and path.name == path_name and type(path.stages) == "table" and #path.stages > 0 then
						source = path.stages
						break
					end
				end
			end
			if source == nil and type(template.stages) == "table" then
				source = template.stages
			end
		end
		if source ~= nil then
			for _, stage in source do
				add(stage)
			end
		end
	end
	local current = if run and type(run.stage) == "string" and run.stage ~= "" then run.stage else task.stage
	add(current)
	return out
end

-- The template's declared transitions between stages in the graph: each
-- from→to pair is one arrow (the same move may be declared for several
-- outcomes). A template that declares no transitions (the compatibility shape)
-- still reads as a route: the stages in their declared order, one after another.
local function edges_of(task: any, stages: { string }): { { from: string, to: string, loop: boolean, back: boolean, chain: any?, bottom_slot: number?, side_slot: number? } }
	local run = task.run
	local template = if run then run.template else nil
	local out: any = {}
	local known: { [string]: boolean } = {}
	for _, stage in stages do
		known[stage] = true
	end
	local raw = if type(template) == "table" and type(template.transitions) == "table" then template.transitions else {}
	local seen: { [string]: any } = {}
	for _, step in raw do
		if type(step) == "table" and known[step.from] and known[step.to] and step.from ~= step.to then
			local key = step.from .. "\0" .. step.to
			local existing = seen[key]
			if not existing then
				local edge = { from = step.from, to = step.to, loop = step.on == "loopBack", back = false }
				seen[key] = edge
				table.insert(out, edge)
			elseif step.on == "loopBack" then
				existing.loop = true
			end
		end
	end
	if #out == 0 and #stages > 1 then
		for i = 1, #stages - 1 do
			table.insert(out, { from = stages[i], to = stages[i + 1], loop = false, back = false })
		end
	end
	return out
end

-- What the graph's presence is keyed by: the run's route, stage, template and
-- history (so a moved run or a read-back history rebuilds the nodes), without
-- depending on where the person dragged them (positions live in state).
function M.key(task: any): string?
	if task == nil or task.workflow == nil or task.workflow == "" then
		return nil
	end
	local stages = stages_of(task)
	if #stages == 0 then
		return nil
	end
	local run = task.run
	local template = if run then run.template else nil
	local history = if run and type(run.history) == "table" then run.history else {}
	local parts = {
		tostring(task.id or ""),
		tostring(task.workflow),
		tostring(if run then run.id or "" else ""),
		tostring(if run then run.path or "" else ""),
		tostring(if run then run.stage or "" else task.stage or ""),
		tostring(#stages),
		tostring(#history),
		tostring(if template then template.id or "" else ""),
		tostring(if type(template) == "table" and type(template.stages) == "table" then #template.stages else 0),
		tostring(if type(template) == "table" and type(template.transitions) == "table" then #template.transitions else 0),
	}
	if #history > 0 then
		local last = history[#history]
		if type(last) == "table" then
			table.insert(parts, tostring(last.from or "") .. ">" .. tostring(last.to or ""))
		end
	end
	return table.concat(parts, "|")
end

-- A layered left-to-right layout: the template's start nodes (its entry and
-- every path's entry) sit vertically at the left edge, every other stage is
-- ranked by the longest forward path, waypoints are reserved in intermediate
-- columns for edges that span more than one layer, each column is ordered by
-- predecessor/successor barycenters, and columns of different heights are
-- centred. Edges returning into a start node, or against the template's
-- stage order in a cycle, are treated as back edges (drawn as loops). The
-- graph is a progress view only: edges carry no transition-reason labels.
-- Returns the placed nodes, the route chains and the canvas's natural size.
local function build_layout(
	stages: { string },
	edges: any,
	index_of: { [string]: number },
	starts: { [string]: boolean }?
): {
	rank: { [string]: number },
	placed: { [string]: { x: number, y: number } },
	world_w: number,
	world_h: number,
	content_h: number,
	view_h: number,
	max_layer: number,
}
	local n = #stages
	local adjacency: { [string]: { string } } = {}
	for _, s in ipairs(stages) do
		adjacency[s] = {}
	end
	for _, e in ipairs(edges) do
		if adjacency[e.from] ~= nil then
			table.insert(adjacency[e.from], e.to)
		end
	end
	-- Reachability (tiny graph: stages are bounded by a workflow template).
	local reach: { [string]: { [string]: boolean } } = {}
	for _, s in ipairs(stages) do
		local seen = { [s] = true }
		local stack = { s }
		while #stack > 0 do
			local u = table.remove(stack) :: string
			for _, v in ipairs(adjacency[u] or {}) do
				if not seen[v] then
					seen[v] = true
					table.insert(stack, v)
				end
			end
		end
		reach[s] = seen
	end

	local forward: { any } = {}
	local indeg: { [string]: number } = {}
	local out_fwd: { [string]: { any } } = {}
	for _, s in ipairs(stages) do
		indeg[s] = 0
		out_fwd[s] = {}
	end
	local pinned = starts or {}
	for _, e in ipairs(edges) do
		local u, v = e.from, e.to
		local cyclic = (reach[v] or {})[u] == true
		-- An edge into a start node is a return to the left edge (for example
		-- `spec-review → implement`); in a cycle, keep the edge that runs with
		-- template order and treat the return against it as a back edge.
		e.back = (pinned[v] == true and pinned[u] ~= true)
			or (cyclic and (index_of[u] or 0) >= (index_of[v] or 0))
		if not e.back then
			table.insert(forward, e)
			table.insert(out_fwd[u], e)
			indeg[v] += 1
		end
	end

	-- Topological longest-path ranks over the forward DAG.
	local rank: { [string]: number } = {}
	for _, s in ipairs(stages) do
		rank[s] = 0
	end
	local queue: { string } = {}
	for _, s in ipairs(stages) do
		if indeg[s] == 0 then
			table.insert(queue, s)
		end
	end
	local qi = 1
	local processed = 0
	while qi <= #queue do
		local u = queue[qi]
		qi += 1
		processed += 1
		for _, e in ipairs(out_fwd[u]) do
			local v = e.to
			if rank[u] + 1 > rank[v] then
				rank[v] = rank[u] + 1
			end
			indeg[v] -= 1
			if indeg[v] == 0 then
				table.insert(queue, v)
			end
		end
	end
	if processed < n then
		-- (The graph above should be acyclic by construction; keep a total
		-- order as a fallback rather than looping forever on malformed data.)
		for i, s in ipairs(stages) do
			rank[s] = i - 1
		end
	end

	local max_layer = 0
	for _, s in ipairs(stages) do
		if rank[s] > max_layer then
			max_layer = rank[s]
		end
	end
	local layers: { { items: { any } } } = {}
	for l = 0, max_layer do
		layers[l + 1] = { items = {} }
	end

	local item_of: { [string]: any } = {}
	for _, s in ipairs(stages) do
		local item = {
			key = "stage:" .. s,
			stage = s,
			layer = rank[s],
			initial = index_of[s] or 0,
			order = index_of[s] or 0,
			seq = index_of[s] or 0,
			prevs = {},
			nexts = {},
		}
		item_of[s] = item
		table.insert(layers[rank[s] + 1].items, item)
	end

	-- Long edges get a waypoint in each intermediate column, taking a lane row
	-- of their own so curves pass around nodes rather than through them.
	local edge_seq = 0
	for _, e in ipairs(forward) do
		edge_seq += 1
		local ru, rv = rank[e.from], rank[e.to]
		local chain: { any } = { item_of[e.from] }
		if rv - ru > 1 then
			for l = ru + 1, rv - 1 do
				edge_seq += 1
				local dummy = {
					key = e.from .. ">" .. e.to .. "@" .. l,
					layer = l,
					dummy = true,
					edge = e,
					initial = ((index_of[e.from] or 0) + (index_of[e.to] or 0)) / 2,
					order = 0,
					seq = n + edge_seq * 7 + l,
					prevs = {},
					nexts = {},
				}
				table.insert(layers[l + 1].items, dummy)
				table.insert(chain, dummy)
			end
		end
		table.insert(chain, item_of[e.to])
		e.chain = chain
		for i = 1, #chain - 1 do
			local a, b = chain[i], chain[i + 1]
			table.insert(a.nexts, b)
			table.insert(b.prevs, a)
		end
	end

	local function set_order(items: { any })
		for i, item in ipairs(items) do
			item.order = i
		end
	end
	for l = 1, #layers do
		table.sort(layers[l].items, function(a, b)
			if math.abs(a.initial - b.initial) > 0.0001 then
				return a.initial < b.initial
			end
			return a.seq < b.seq
		end)
		set_order(layers[l].items)
	end

	local function sort_layer(layer: { items: { any } }, use_next: boolean)
		local keyed: { { item: any, key: number, idx: number } } = {}
		for i, item in ipairs(layer.items) do
			local field = if use_next then item.nexts else item.prevs
			local sum, count = 0, 0
			for _, nb in ipairs(field) do
				sum += nb.order or 0
				count += 1
			end
			local key = if count > 0 then sum / count else item.order
			table.insert(keyed, { item = item, key = key, idx = i })
		end
		table.sort(keyed, function(a, b)
			if math.abs(a.key - b.key) > 0.0001 then
				return a.key < b.key
			end
			return a.idx < b.idx
		end)
		layer.items = {}
		for i, k in ipairs(keyed) do
			k.item.order = i
			table.insert(layer.items, k.item)
		end
	end

	-- A few barycenter sweeps keep crossing arrows close to a minimum.
	for _ = 1, 6 do
		for l = 2, #layers do
			sort_layer(layers[l], false)
		end
		for l = #layers - 1, 1, -1 do
			-- The leftmost column keeps the template order of start nodes.
			if not (l == 1 and next(pinned) ~= nil) then
				sort_layer(layers[l], true)
			end
		end
	end

	local max_rows = 1
	for l = 1, #layers do
		max_rows = math.max(max_rows, #layers[l].items)
	end
	local content_h = PAD * 2 + max_rows * NODE_H + math.max(0, max_rows - 1) * ROW_GAP
	local placed: { [string]: { x: number, y: number } } = {}
	for l, layer in ipairs(layers) do
		local x = PAD + (l - 1) * (NODE_W + COL_GAP)
		local count = #layer.items
		local offset = (max_rows - count) * (NODE_H + ROW_GAP) / 2
		for row, item in ipairs(layer.items) do
			local y = PAD + offset + (row - 1) * (NODE_H + ROW_GAP)
			item.x = x
			item.y = y
			item.cx = x + NODE_W / 2
			item.cy = y + NODE_H / 2
			if item.stage then
				placed[item.stage] = { x = x, y = y }
			end
		end
	end

	-- Back edges: short returns loop in the gap between their columns; a
	-- return across two or more columns travels below the graph in a lane of
	-- its own.
	local bottom_slot = 0
	for _, e in ipairs(edges) do
		if e.back then
			local lf, lt = rank[e.from], rank[e.to]
			if lf > lt + 1 then
				bottom_slot += 1
				e.bottom_slot = bottom_slot
			end
		end
	end
	local world_w = PAD * 2 + max_layer * (NODE_W + COL_GAP) + NODE_W
	local world_h = content_h + if bottom_slot > 0 then 20 + bottom_slot * 12 else 0

	return {
		rank = rank,
		placed = placed,
		world_w = world_w,
		world_h = world_h,
		content_h = content_h,
		view_h = math.min(content_h, MAX_H),
		max_layer = max_layer,
	}
end

local function arrow(c: any, x: number, y: number, tx: number, ty: number, color: string, size: number?)
	local len = math.sqrt(tx * tx + ty * ty)
	if len < 0.001 then
		return
	end
	local s = size or 7
	local ux, uy = tx / len, ty / len
	local px, py = -uy, ux
	local bx, by = x - ux * s, y - uy * s
	c:fill(
		ui.path()
			:move(x, y)
			:line(bx + px * (s / 2), by + py * (s / 2))
			:line(bx - px * (s / 2), by - py * (s / 2))
			:close(),
		color
	)
end

-- An orthogonal route with rounded corners at its bends.
local function rounded_path(points: { { x: number, y: number } }, radius: number)
	local path = ui.path():move(points[1].x, points[1].y)
	for i = 2, #points - 1 do
		local p0, p1, p2 = points[i - 1], points[i], points[i + 1]
		local v1x, v1y = p1.x - p0.x, p1.y - p0.y
		local v2x, v2y = p2.x - p1.x, p2.y - p1.y
		local l1 = math.sqrt(v1x * v1x + v1y * v1y)
		local l2 = math.sqrt(v2x * v2x + v2y * v2y)
		if l1 > 0.001 and l2 > 0.001 then
			local r1 = math.min(radius, l1 / 2)
			local r2 = math.min(radius, l2 / 2)
			local bx = p1.x - v1x / l1 * r1
			local by = p1.y - v1y / l1 * r1
			local ax = p1.x + v2x / l2 * r2
			local ay = p1.y + v2y / l2 * r2
			path:line(bx, by):quad(p1.x, p1.y, ax, ay)
		else
			path:line(p1.x, p1.y)
		end
	end
	local last = points[#points]
	path:line(last.x, last.y)
	return path
end

local function graph(now: any): Node
	local stages = stages_of(now)
	local run = now.run
	local template = if run then run.template else nil
	local current = if run and type(run.stage) == "string" and run.stage ~= "" then run.stage else (now.stage or "")
	local trail = Trail.of(now)
	local visited = trail.visited
	-- A run that left the entry stage has been there even when its history
	-- was not carried (an older row).
	local entry = if type(template) == "table" and type(template.entry) == "string" and template.entry ~= "" then template.entry else nil
	if entry ~= nil and entry ~= current then
		visited[entry] = true
	end
	local traversed = trail.crossed

	local index_of: { [string]: number } = {}
	for i, stage in ipairs(stages) do
		index_of[stage] = i
	end
	local starts: { [string]: boolean } = {}
	if type(template) == "table" then
		if type(template.entry) == "string" and index_of[template.entry] ~= nil then
			starts[template.entry] = true
		end
		if type(template.paths) == "table" then
			for _, path in template.paths do
				if type(path) == "table" and type(path.entry) == "string" and index_of[path.entry] ~= nil then
					starts[path.entry] = true
				end
			end
		end
	end
	local edges = edges_of(now, stages)
	local layout = build_layout(stages, edges, index_of, starts)
	local graph_key = tostring(if run and run.id then run.id else now.id or "") .. ":" .. tostring(now.workflow or "")

	local dragging = ui.use_state(nil :: string?)
	local viewport_w = ui.use_state(0)
	local viewport_h = ui.use_state(0)
	local function view_size(): { w: number, h: number }
		local w = viewport_w:get()
		local h = viewport_h:get()
		return {
			w = if w > 0 then w else DEFAULT_W,
			h = if h > 0 then h else layout.view_h,
		}
	end

	local function pos_at(stage: string, stored: { [string]: { x: number, y: number } }?): { x: number, y: number }
		local auto = layout.placed[stage] or { x = PAD, y = PAD }
		local p = if stored then stored[stage] else nil
		local x = if p then p.x else auto.x
		local y = if p then p.y else auto.y
		x = math.clamp(x, 0, math.max(0, layout.world_w - NODE_W))
		y = math.clamp(y, 0, math.max(0, layout.content_h - NODE_H))
		return { x = x, y = y }
	end

	local function pos_of(stage: string): { x: number, y: number }
		return pos_at(stage, positions:get()[graph_key])
	end

	local function move_to(stage: string, x: number, y: number)
		x = math.clamp(x, 0, math.max(0, layout.world_w - NODE_W))
		y = math.clamp(y, 0, math.max(0, layout.content_h - NODE_H))
		positions:set_key({ graph_key, stage }, { x = x, y = y })
	end

	local function default_view(): { scale: number, x: number, y: number }
		local size = view_size()
		local anchor = if current ~= "" and layout.placed[current] ~= nil then current else stages[1] or ""
		local p = pos_of(anchor)
		local s = 1
		-- Centre the whole graph along an axis that fits in the pane; along an
		-- axis that scrolls, bring the run's current stage into the middle.
		local x = if layout.world_w <= size.w
			then (size.w - layout.world_w) / 2
			else size.w / 2 - (p.x + NODE_W / 2) * s
		local y = if layout.content_h <= size.h
			then (size.h - layout.content_h) / 2
			else size.h / 2 - (p.y + NODE_H / 2) * s
		return { scale = s, x = x, y = y }
	end

	local function view_get(): { scale: number, x: number, y: number }
		local kept = views:get()[graph_key]
		if
			type(kept) == "table"
			and type(kept.scale) == "number"
			and type(kept.x) == "number"
			and type(kept.y) == "number"
		then
			return kept
		end
		return default_view()
	end

	local function view_set(v: { scale: number, x: number, y: number })
		views:set_key({ graph_key }, { scale = v.scale, x = v.x, y = v.y })
	end

	local function pan_by(dx: number, dy: number)
		local v = view_get()
		view_set({ scale = v.scale, x = v.x + dx, y = v.y + dy })
	end

	local function zoom_to(next_scale: number, px: number, py: number)
		local v = view_get()
		local s = math.clamp(next_scale, MIN_SCALE, MAX_SCALE)
		if math.abs(s - v.scale) < 0.0001 then
			return
		end
		local wx = (px - v.x) / v.scale
		local wy = (py - v.y) / v.scale
		view_set({ scale = s, x = px - wx * s, y = py - wy * s })
	end

	local function fit_view()
		local size = view_size()
		local room_w = math.max(1, size.w - FIT_MARGIN * 2)
		local room_h = math.max(1, size.h - FIT_MARGIN * 2)
		local s = math.min(room_w / math.max(1, layout.world_w), room_h / math.max(1, layout.world_h), FIT_MAX)
		s = math.clamp(s, MIN_SCALE, MAX_SCALE)
		view_set({
			scale = s,
			x = (size.w - layout.world_w * s) / 2,
			y = (size.h - layout.world_h * s) / 2,
		})
	end

	local function reset_view()
		positions:set_key({ graph_key }, ui.null)
		views:set_key({ graph_key }, ui.null)
	end

	local gesture: any = nil
	local function edge_active(e: any): boolean
		return traversed[e.from .. "\0" .. e.to] == true
	end

	local edges_canvas = ui.canvas {
			id = "panel-bot-info-task-graph-edges",
			absolute = true,
			left = 0,
			top = 0,
			w_full = true,
			h_full = true,
			pointer_events = "none",
			bg_grid = { step = 24, min_step = 16, dot = 1, color = "$border" },
			view = function(): { x: number, y: number, zoom: number }
				local v = view_get()
				return { x = v.x, y = v.y, zoom = v.scale }
			end,
			draw = function(c: any, _w: number, _h: number)
				local stored = positions:get()[graph_key]
				local placed_now: { [string]: { x: number, y: number } } = {}
				for _, stage in ipairs(stages) do
					placed_now[stage] = pos_at(stage, stored)
				end

				local function draw_edge(e: any, active: boolean)
					local color = if active then "$accent" else "$border.strong"
					local width = if active then 2 else 1.2
					local dashed = e.loop == true or e.back == true
					local opts = if dashed then { dash = if active then { 5, 4 } else { 4, 4 } } else nil
					local arrow_size = if active then 8 else 6.5

					if not e.back then
						-- Forward transition: smooth cubic segments through the
						-- reserved waypoints of intermediate columns.
						local pts: { { x: number, y: number } } = {}
						local chain = e.chain or {}
						for i, item in ipairs(chain) do
							if item.stage then
								local p = placed_now[item.stage]
								if p then
									if i == 1 then
										table.insert(pts, { x = p.x + NODE_W, y = p.y + NODE_H / 2 })
									elseif i == #chain then
										table.insert(pts, { x = p.x, y = p.y + NODE_H / 2 })
									end
								end
							else
								table.insert(pts, { x = item.cx, y = item.cy })
							end
						end
						if #pts >= 2 then
							local path = ui.path():move(pts[1].x, pts[1].y)
							local last_c2x, last_c2y = pts[#pts - 1].x, pts[#pts - 1].y
							for i = 1, #pts - 1 do
								local a, b = pts[i], pts[i + 1]
								local dx = b.x - a.x
								local handle = math.max(18, math.abs(dx) * 0.45)
								local c1x = a.x + handle
								local c1y = a.y
								local c2x = b.x - handle
								local c2y = b.y
								path:cubic(c1x, c1y, c2x, c2y, b.x, b.y)
								last_c2x, last_c2y = c2x, c2y
							end
							if opts then
								c:stroke(path, color, width, opts)
							else
								c:stroke(path, color, width)
							end
							local endp = pts[#pts]
							arrow(c, endp.x, endp.y, endp.x - last_c2x, endp.y - last_c2y, color, arrow_size)
						end
					else
						-- Back transition: a rounded loop in the column gaps, or below
						-- the graph for a return across several columns, never across a
						-- node.
						local a = placed_now[e.from]
						local b = placed_now[e.to]
						if a and b then
							local lf = layout.rank[e.from] or 0
							local lt = layout.rank[e.to] or 0
							local function gap_x(gap: number): number
								return PAD + gap * (NODE_W + COL_GAP) + NODE_W + 28
							end
							local cy_a, cy_b = a.y + NODE_H / 2, b.y + NODE_H / 2
							if lf == lt then
								local side_right = lf < layout.max_layer
								local lane_x = gap_x(if side_right then lf else math.max(0, lf - 1))
								local sax = if side_right then a.x + NODE_W else a.x
								local sbx = if side_right then b.x + NODE_W else b.x
								local path = rounded_path({
									{ x = sax, y = cy_a },
									{ x = lane_x, y = cy_a },
									{ x = lane_x, y = cy_b },
									{ x = sbx, y = cy_b },
								}, 8)
								if opts then
									c:stroke(path, color, width, opts)
								else
									c:stroke(path, color, width)
								end
								arrow(c, sbx, cy_b, if side_right then -1 else 1, 0, color, arrow_size)
							elseif lf == lt + 1 then
								local lane_x = gap_x(lt)
								if math.abs(cy_a - cy_b) < 4 then
									-- The pair sits on one row: bow the return under the
									-- target so it does not lie over the forward arrow.
									local below = b.y + NODE_H + math.min(8, ROW_GAP - 3)
									local cx = b.x + NODE_W / 2
									local path = rounded_path({
										{ x = a.x, y = cy_a },
										{ x = lane_x, y = cy_a },
										{ x = lane_x, y = below },
										{ x = cx, y = below },
										{ x = cx, y = b.y + NODE_H },
									}, 6)
									if opts then
										c:stroke(path, color, width, opts)
									else
										c:stroke(path, color, width)
									end
									arrow(c, cx, b.y + NODE_H, 0, -1, color, arrow_size)
								else
									-- Adjacent columns, different rows: a compact C in the gap.
									local path = rounded_path({
										{ x = a.x, y = cy_a },
										{ x = lane_x, y = cy_a },
										{ x = lane_x, y = cy_b },
										{ x = b.x + NODE_W, y = cy_b },
									}, 8)
									if opts then
										c:stroke(path, color, width, opts)
									else
										c:stroke(path, color, width)
									end
									arrow(c, b.x + NODE_W, cy_b, -1, 0, color, arrow_size)
								end
							else
								local lane_y = layout.content_h + 16 + math.max(1, e.bottom_slot or 1) * 12
								local src_x = gap_x(lf - 1)
								local dst_x = gap_x(lt)
								local path = rounded_path({
									{ x = a.x, y = cy_a },
									{ x = src_x, y = cy_a },
									{ x = src_x, y = lane_y },
									{ x = dst_x, y = lane_y },
									{ x = dst_x, y = cy_b },
									{ x = b.x + NODE_W, y = cy_b },
								}, 8)
								if opts then
									c:stroke(path, color, width, opts)
								else
									c:stroke(path, color, width)
								end
								arrow(c, b.x + NODE_W, cy_b, -1, 0, color, arrow_size)
							end
						end
					end
				end

				-- Inactive transitions first, so the active path draws over them.
				for pass = 1, 2 do
					for _, e in ipairs(edges) do
						local active = edge_active(e)
						if (active and pass == 2) or (not active and pass == 1) then
							draw_edge(e, active)
						end
					end
				end
			end,
	}

	local world_props: { [any]: any } = {
		id = "panel-bot-info-task-graph-world",
		absolute = true,
		left = function(): number
			return view_get().x
		end,
		top = function(): number
			return view_get().y
		end,
		w = layout.world_w,
		h = layout.world_h,
		zoom = function(): number
			return view_get().scale
		end,
	}

	for i, stage in ipairs(stages) do
		local is_current = stage == current
		local is_visited = not is_current and visited[stage] == true
		local state = if is_current then "current" elseif is_visited then "visited" else "future"
		local bg = if is_current then "$zeron.selected.flat.bg" elseif is_visited then "$zeron.settings.card" else "#00000000"
		local border_color = if is_current then "$accent" elseif is_visited then "$border.strong" else "$border"
		local text_color = if is_current then "$text.primary" elseif is_visited then "$text.secondary" else "$text.tertiary"
		local dot = if is_current then "$accent" elseif is_visited then "$text.secondary" else "$border.strong"
		local node = ui.div {
			id = `panel-bot-info-task-graph-node-{stage}`,
			class = `task-graph-node task-graph-node--{state} task-graph-node--{stage}`,
			absolute = true,
			left = function(): number
				return pos_of(stage).x
			end,
			top = function(): number
				return pos_of(stage).y
			end,
			w = NODE_W,
			h = NODE_H,
			z = 1,
			direction = "row",
			px = "$space.2",
			gap = "$space.1",
			items = "center",
			rounded = "$radius.md",
			bg = bg,
			border = if is_current then 2 else 1,
			border_color = border_color,
			cursor = function(): string
				if dragging:get() == stage then
					return "grabbing"
				end
				return "grab"
			end,
			on_press = function(ev: any)
				local p = pos_of(stage)
				gesture = { kind = "node", stage = stage, x = p.x, y = p.y, px = ev.x, py = ev.y }
				dragging:set(stage)
			end,
			on_pointer_move = function(ev: any)
				if gesture == nil or gesture.kind ~= "node" or gesture.stage ~= stage then
					return
				end
				local s = view_get().scale
				local nx = gesture.x + (ev.x - gesture.px) / s
				local ny = gesture.y + (ev.y - gesture.py) / s
				move_to(stage, nx, ny)
			end,
			on_release = function()
				if gesture ~= nil and gesture.kind == "node" and gesture.stage == stage then
					gesture = nil
					dragging:set(nil)
				end
			end,
			ui.div { w = 7, h = 7, shrink = 0, rounded = "$radius.sm", bg = dot },
			ui.text {
				stage,
				grow = 1,
				min_w = 0,
				truncate = true,
				text_size = SUB,
				weight = if is_current then "$font.weight.medium" else "$font.weight.regular",
				color = text_color,
			},
			if is_current
				then ui.text {
					id = `panel-bot-info-task-graph-now-{stage}`,
					locale.s("panel.bot_info.task.graph_now"),
					shrink = 0,
					text_size = SUB,
					weight = "$font.weight.medium",
					color = "$accent",
				}
				else nil,
		}
		table.insert(world_props, node)
	end
	local world = ui.div(world_props)

	local viewport = ui.div {
		id = "panel-bot-info-task-graph-viewport",
		w_full = true,
		h = layout.view_h,
		relative = true,
		overflow = "hidden",
		rounded = "$radius.md",
		bg = "$surface.sunken",
		border = 1,
		border_color = "$zeron.settings.edge",
		cursor = function(): string
			if dragging:get() ~= nil then
				return "grabbing"
			end
			return "grab"
		end,
		on_resize = function(size: { w: number, h: number })
			if math.abs(viewport_w:peek() - size.w) > 0.5 then
				viewport_w:set(size.w)
			end
			if math.abs(viewport_h:peek() - size.h) > 0.5 then
				viewport_h:set(size.h)
			end
		end,
		on_press = function(ev: any)
			if gesture ~= nil then
				return
			end
			local v = view_get()
			gesture = { kind = "pan", x = ev.x, y = ev.y, vx = v.x, vy = v.y, scale = v.scale }
			dragging:set("pan")
		end,
		on_pointer_move = function(ev: any)
			if gesture == nil or gesture.kind ~= "pan" then
				return
			end
			view_set({
				scale = gesture.scale,
				x = gesture.vx + (ev.x - gesture.x),
				y = gesture.vy + (ev.y - gesture.y),
			})
		end,
		on_release = function()
			if gesture ~= nil and gesture.kind == "pan" then
				gesture = nil
				dragging:set(nil)
			end
		end,
		on_wheel = function(ev: any): boolean?
			local px = if type(ev.local_x) == "number" then ev.local_x else view_size().w / 2
			local py = if type(ev.local_y) == "number" then ev.local_y else view_size().h / 2
			if ev.cmd or ev.ctrl then
				zoom_to(view_get().scale * math.exp(-(ev.dy or 0) * 0.01), px, py)
			else
				pan_by(-(ev.dx or 0), -(ev.dy or 0))
			end
			return true
		end,
		on_pinch = function(ev: any): boolean?
			local px = if type(ev.local_x) == "number" then ev.local_x else view_size().w / 2
			local py = if type(ev.local_y) == "number" then ev.local_y else view_size().h / 2
			zoom_to(view_get().scale * (1 + (ev.scale or 0)), px, py)
			return true
		end,
		edges_canvas,
		world,
	}

	local zoom_label = ui.text {
		id = "panel-bot-info-task-graph-zoom-label",
		function(): string
			return `{math.floor(view_get().scale * 100 + 0.5)}%`
		end,
		grow = 1,
		justify = "center",
		min_w = 36,
		tabular = true,
		text_size = SUB,
		color = "$text.secondary",
	}

	local controls = ui.row {
		id = "panel-bot-info-task-graph-controls",
		items = "center",
		gap = "$space.1",
		px = "$space.1",
		py = "$space.1",
		rounded = "$radius.md",
		bg = "$surface.raised",
		border = 1,
		border_color = "$border",
		IconButton {
			id = "panel-bot-info-task-graph-zoom-out",
			icon = "minus",
			label = locale.s("panel.bot_info.task.graph_zoom_out"),
			size = "sm",
			tone = "quiet",
			on_click = function()
				local size = view_size()
				zoom_to(view_get().scale / ZOOM_FACTOR, size.w / 2, size.h / 2)
			end,
		},
		zoom_label,
		IconButton {
			id = "panel-bot-info-task-graph-zoom-in",
			icon = "plus",
			label = locale.s("panel.bot_info.task.graph_zoom_in"),
			size = "sm",
			tone = "quiet",
			on_click = function()
				local size = view_size()
				zoom_to(view_get().scale * ZOOM_FACTOR, size.w / 2, size.h / 2)
			end,
		},
		IconButton {
			id = "panel-bot-info-task-graph-fit",
			icon = "expand-arrows",
			label = locale.s("panel.bot_info.task.graph_fit"),
			size = "sm",
			tone = "quiet",
			on_click = fit_view,
		},
		IconButton {
			id = "panel-bot-info-task-graph-reset",
			icon = "refresh",
			label = locale.s("panel.bot_info.task.graph_reset"),
			size = "sm",
			tone = "quiet",
			on_click = reset_view,
		},
	}

	return ui.column {
		id = "panel-bot-info-task-graph",
		w_full = true,
		gap = "$space.1",
		-- A single-stage fallback has nothing to pan or zoom; keeping its canvas
		-- the height of its one node leaves room for the rest of the task detail.
		if #stages > 1 then ui.row { w_full = true, justify = "end", controls } else nil,
		viewport,
	}
end

-- The graph body: a presence keyed by the run's route, stage, template and
-- history, so a moved run rebuilds the nodes while the positions the person
-- chose stay in state.
function M.Graph(props: Props): Node
	return ui.presence(function(): string?
		local task = props.task:get()
		return M.key(task)
	end, function(): Node
		local task = props.task:get()
		if task == nil then
			return ui.div { w_full = true }
		end
		return graph(task)
	end)
end

return M

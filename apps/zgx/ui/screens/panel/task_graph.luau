--!strict
-- A task's workflow as a small graph (the task detail's Workflow graph):
-- every stage the run's route can walk is a node, the template's transitions
-- are arrows, and the stage the run stands in is set apart from the stages it
-- has left and the stages ahead of it. The nodes are dragged by their own
-- bodies; where they were put is kept for this session (the graph is a reading
-- aid, not ledger data), and the arrows follow them as they move.
--
-- The data is the run the task already carries (`ListTasks` →
-- `task_view` → `workflow_view`): `run.template` is the frozen template
-- (stages, paths, transitions), `run.path` the route, `run.stage` where it is
-- and `run.history` the stages it crossed. A run with no frozen template (a
-- fixture, or a row from before templates were data) still draws the one stage
-- it knows.

local locale = require("@ds/locale")

local M = {}

local NODE_W = 140
local NODE_H = 30
local NODE_GAP = 12
local PAD = 12
local DEFAULT_W = 280
local SUB = "$font.size.xs"

-- Where the person put each node, by run and stage. Kept in the UI's own
-- state for the session: it is a display preference, and nothing in the
-- engine's task ledger records view geometry.
local positions = ui.state("panel_bot_info_task_graph_positions", {} :: { [string]: { [string]: { x: number, y: number } } })

export type Props = {
	-- The task detail's computed row (reads the store, `:get()`).
	task: any,
}

-- The stages this run's route walks, in route order. The frozen template's
-- named path decides the set when the run names one; otherwise the template's
-- own stages. The current stage is always included so the graph never hides
-- where the run is.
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

-- The transitions that are candidates on the run's route, filtered the way
-- the engine filters them (`transition_candidates`): a path-specific edge
-- wins over the unqualified fallback for the same from/on/outcome; edges for
-- another path never show. Duplicate from→to pairs are one arrow.
local function edges_of(task: any, stages: { string }): { { from: string, to: string } }
	local run = task.run
	local template = if run then run.template else nil
	local out: { { from: string, to: string } } = {}
	local known: { [string]: boolean } = {}
	for _, stage in stages do
		known[stage] = true
	end
	local raw = if type(template) == "table" and type(template.transitions) == "table" then template.transitions else {}
	local path_name = if run and type(run.path) == "string" and run.path ~= "" then run.path else nil
	local function group_key(step: any): string
		return tostring(step.from) .. "|" .. tostring(step.on or "") .. "|" .. tostring(step.outcome or "")
	end
	local path_groups: { [string]: boolean } = {}
	for _, step in raw do
		if type(step) == "table" and known[step.from] and known[step.to] and step.from ~= step.to then
			local modifier = if type(step.path) == "string" and step.path ~= "" then step.path else nil
			if path_name ~= nil and modifier == path_name then
				path_groups[group_key(step)] = true
			end
		end
	end
	local seen: { [string]: boolean } = {}
	for _, step in raw do
		if type(step) == "table" and known[step.from] and known[step.to] and step.from ~= step.to then
			local modifier = if type(step.path) == "string" and step.path ~= "" then step.path else nil
			local include = if path_name ~= nil
				then (if modifier ~= nil then modifier == path_name else not path_groups[group_key(step)])
				else modifier == nil
			if include then
				local key = step.from .. "\0" .. step.to
				if not seen[key] then
					seen[key] = true
					table.insert(out, { from = step.from, to = step.to })
				end
			end
		end
	end
	-- A template that declares no transitions (the compatibility shape) still
	-- reads as a route: the stages in their declared order, one after another.
	if #out == 0 and #stages > 1 then
		for i = 1, #stages - 1 do
			table.insert(out, { from = stages[i], to = stages[i + 1] })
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

local function arrow(c: any, x: number, y: number, tx: number, ty: number, color: string)
	local len = math.sqrt(tx * tx + ty * ty)
	if len < 0.001 then
		return
	end
	local ux, uy = tx / len, ty / len
	local px, py = -uy, ux
	local bx, by = x - ux * 7, y - uy * 7
	c:fill(
		ui.path()
			:move(x, y)
			:line(bx + px * 3.5, by + py * 3.5)
			:line(bx - px * 3.5, by - py * 3.5)
			:close(),
		color
	)
end

local function graph(now: any): Node
	local stages = stages_of(now)
	local run = now.run
	local template = if run then run.template else nil
	local current = if run and type(run.stage) == "string" and run.stage ~= "" then run.stage else (now.stage or "")
	local history = if run and type(run.history) == "table" then run.history else {}
	local visited: { [string]: boolean } = {}
	local traversed: { [string]: boolean } = {}
	for _, step in history do
		if type(step) == "table" then
			if type(step.from) == "string" and step.from ~= "" then
				visited[step.from] = true
				if type(step.to) == "string" and step.to ~= "" then
					traversed[step.from .. "\0" .. step.to] = true
				end
			end
			if type(step.to) == "string" and step.to ~= "" then
				visited[step.to] = true
			end
		end
	end
	-- A run that left the entry stage has been there even when its history
	-- was not carried (an older row).
	local entry = if type(template) == "table" and type(template.entry) == "string" and template.entry ~= "" then template.entry else nil
	if entry ~= nil and entry ~= current then
		visited[entry] = true
	end
	local index_of: { [string]: number } = {}
	for i, stage in ipairs(stages) do
		index_of[stage] = i
	end
	local edges = edges_of(now, stages)
	local height = PAD * 2 + #stages * NODE_H + math.max(0, #stages - 1) * NODE_GAP
	local graph_key = tostring(if run and run.id then run.id else now.id or "") .. ":" .. tostring(now.workflow or "")
	local root = ui.ref()
	local dragging = ui.use_state(nil :: { stage: string, x: number, y: number, px: number, py: number }?)

	local function width_now(): number
		local w = root.width or 0
		if w <= 0 then
			w = DEFAULT_W
		end
		return w
	end

	local function pos_at(stage: string, index: number, stored: { [string]: { x: number, y: number } }?, w: number): { x: number, y: number }
		local p = if stored then stored[stage] else nil
		local x = if p then p.x else PAD
		local y = if p then p.y else PAD + (index - 1) * (NODE_H + NODE_GAP)
		x = math.clamp(x, 0, math.max(0, w - NODE_W))
		y = math.clamp(y, 0, math.max(0, height - NODE_H))
		return { x = x, y = y }
	end

	local function pos_of(stage: string, index: number): { x: number, y: number }
		return pos_at(stage, index, positions:get()[graph_key], width_now())
	end

	local function move_to(stage: string, x: number, y: number)
		positions:set_key({ graph_key, stage }, { x = x, y = y })
	end

	local children: { Node } = {
		ui.canvas {
			id = "panel-bot-info-task-graph-edges",
			absolute = true,
			left = 0,
			top = 0,
			w_full = true,
			h = height,
			pointer_events = "none",
			draw = function(c: any, w: number, _h: number)
				local stored = positions:get()[graph_key]
				local width = if w > 0 then w else width_now()
				local placed: { [string]: { x: number, y: number } } = {}
				for i, stage in ipairs(stages) do
					placed[stage] = pos_at(stage, i, stored, width)
				end
				local curve_lane = 0
				for _, edge in ipairs(edges) do
					local a = placed[edge.from]
					local b = placed[edge.to]
					local ai = index_of[edge.from] or 0
					local bi = index_of[edge.to] or 0
					if a and b then
						local on_path = traversed[edge.from .. "\0" .. edge.to] == true
						local color = if on_path then "$accent" else "$border.strong"
						local stroke_w = if on_path then 1.8 else 1.2
						local backward = bi <= ai or b.y < a.y + NODE_H / 2
						local straight = (bi == ai + 1) and b.y > a.y + NODE_H / 2
						if straight then
							local sx, sy = a.x + NODE_W / 2, a.y + NODE_H
							local ex, ey = b.x + NODE_W / 2, b.y
							c:line(sx, sy, ex, ey, color, stroke_w)
							arrow(c, ex, ey, ex - sx, ey - sy, color)
						else
							local sx, sy = a.x + NODE_W, a.y + NODE_H / 2
							local ex, ey = b.x + NODE_W, b.y + NODE_H / 2
							local base = math.max(sx, ex)
							local lane_x = math.min(base + 14 + curve_lane * 10, math.max(base, width - 4))
							curve_lane += 1
							local c1x, c1y = lane_x, sy
							local c2x, c2y = lane_x, ey
							local options = if backward then { dash = { 3, 3 } } else nil
							c:stroke(ui.path():move(sx, sy):cubic(c1x, c1y, c2x, c2y, ex, ey), color, stroke_w, options)
							local tx, ty = ex - c2x, ey - c2y
							if math.abs(tx) < 0.001 and math.abs(ty) < 0.001 then
								tx, ty = -1, 0
							end
							arrow(c, ex, ey, tx, ty, color)
						end
					end
				end
			end,
		},
	}

	for i, stage in ipairs(stages) do
		local is_current = stage == current
		local is_visited = not is_current and visited[stage] == true
		local state = if is_current then "current" elseif is_visited then "visited" else "future"
		local bg = if is_current then "$zeron.selected.flat.bg" elseif is_visited then "$zeron.settings.card" else "#00000000"
		local border_color = if is_current then "$accent" elseif is_visited then "$border.strong" else "$border"
		local text_color = if is_current then "$text.primary" elseif is_visited then "$text.secondary" else "$text.tertiary"
		local dot = if is_current then "$accent" elseif is_visited then "$text.secondary" else "$border.strong"
		table.insert(
			children,
			ui.div {
				id = `panel-bot-info-task-graph-node-{stage}`,
				class = `task-graph-node task-graph-node--{state} task-graph-node--{stage}`,
				absolute = true,
				left = function(): number
					return pos_of(stage, i).x
				end,
				top = function(): number
					return pos_of(stage, i).y
				end,
				w = NODE_W,
				h = NODE_H,
				px = "$space.2",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.md",
				bg = bg,
				border = if is_current then 2 else 1,
				border_color = border_color,
				cursor = "grab",
				on_press = function(ev: any)
					local p = pos_of(stage, i)
					dragging:set({ stage = stage, x = p.x, y = p.y, px = ev.x, py = ev.y })
				end,
				on_pointer_move = function(ev: any)
					local d = dragging:peek()
					if d == nil or d.stage ~= stage then
						return
					end
					local w = width_now()
					local nx = math.clamp(d.x + (ev.x - d.px), 0, math.max(0, w - NODE_W))
					local ny = math.clamp(d.y + (ev.y - d.py), 0, math.max(0, height - NODE_H))
					move_to(stage, nx, ny)
				end,
				on_release = function()
					local d = dragging:peek()
					if d ~= nil and d.stage == stage then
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
		)
	end

	return ui.div {
		id = "panel-bot-info-task-graph",
		ref = root,
		w_full = true,
		h = height,
		relative = true,
		overflow = "hidden",
		rounded = "$radius.md",
		bg = "$surface.sunken",
		border = 1,
		border_color = "$zeron.settings.edge",
		table.unpack(children),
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

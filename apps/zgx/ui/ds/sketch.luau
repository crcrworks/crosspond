-- The composer's sketch pad: a toolbar, a white drawing surface and an attach
-- row, filling the pill while Sketch is chosen from +. Strokes live in world
-- coordinates and `ui.canvas`'s `view` pans and zooms them in Rust, without
-- drawing them again; the attached picture is `ui.render_canvas` over the same
-- strokes, framed to their bounds and sent as a PNG.

local Button = require("@self/button")
local control = require("@self/control")
local Icon = require("@self/icon")
local IconButton = require("@self/icon_button").IconButton
local locale = require("@self/locale")

local INK = "#1b1b1d"
local PAPER = ui.raw("#ffffff", "the sketch paper is white in every theme")
local PAD = 16
local SCALE = 2
local ZOOM_MIN, ZOOM_MAX = 0.1, 8

-- The pad's chrome, opaque over the composer's own wash so what it replaces
-- never shows through the toolbar or the attach row.
local function chrome(): string
	return "$zeron.composer.solid"
end

type Tool = "select" | "pen" | "line" | "rect" | "ellipse" | "pan"

type Stroke = {
	id: number,
	kind: Tool,
	color: string,
	width: number,
	points: { { number } }?,
	x1: number,
	y1: number,
	x2: number,
	y2: number,
}

type MoveStart = { index: number, stroke: Stroke }

type Gesture = {
	kind: "draw" | "pan" | "move" | "marquee",
	sx: number,
	sy: number,
	wx: number?,
	wy: number?,
	view: { x: number, y: number, zoom: number },
	starts: { MoveStart }?,
	moved: boolean?,
}

-- Pointer bookkeeping stays out of signals: a gesture is read by handlers,
-- never drawn; the drawing's own state carries what shows. `space` is the
-- held-Space pan, regardless of the tool chosen.
local gesture: Gesture? = nil
local space = false
local next_id = 0
local cursor = ui.state("composer_sketch_cursor", "crosshair" :: Cursor)

local function idle_cursor(tool: Tool): Cursor
	if tool == "pan" then
		return "grab"
	elseif tool == "select" then
		return "default"
	end
	return "crosshair"
end

local function to_world(v: { x: number, y: number, zoom: number }, sx: number, sy: number): (number, number)
	return (sx - v.x) / v.zoom, (sy - v.y) / v.zoom
end

local function to_screen(v: { x: number, y: number, zoom: number }, wx: number, wy: number): (number, number)
	return wx * v.zoom + v.x, wy * v.zoom + v.y
end

local function segment_hit(px: number, py: number, x1: number, y1: number, x2: number, y2: number, r: number): boolean
	local dx, dy = x2 - x1, y2 - y1
	local len2 = dx * dx + dy * dy
	local t = if len2 > 1e-9 then math.clamp(((px - x1) * dx + (py - y1) * dy) / len2, 0, 1) else 0
	local qx, qy = x1 + dx * t, y1 + dy * t
	local ex, ey = px - qx, py - qy
	return ex * ex + ey * ey <= r * r
end

-- Whether world point (`x`, `y`) hits stroke `s`, with `slack` world points
-- around it (a screen-sized grab radius divided by zoom).
local function hit(s: Stroke, x: number, y: number, slack: number): boolean
	local r = math.max(1, s.width) / 2 + slack
	if s.kind == "pen" and s.points then
		local points = s.points
		if #points == 1 then
			local dx, dy = x - points[1][1], y - points[1][2]
			return dx * dx + dy * dy <= r * r
		end
		for i = 2, #points do
			local a, b = points[i - 1], points[i]
			if segment_hit(x, y, a[1], a[2], b[1], b[2], r) then
				return true
			end
		end
		return false
	elseif s.kind == "line" then
		return segment_hit(x, y, s.x1, s.y1, s.x2, s.y2, r)
	end
	local x1 = math.min(s.x1, s.x2) - slack
	local y1 = math.min(s.y1, s.y2) - slack
	local x2 = math.max(s.x1, s.x2) + slack
	local y2 = math.max(s.y1, s.y2) + slack
	if s.kind == "ellipse" then
		local rx, ry = math.max((x2 - x1) / 2, 1), math.max((y2 - y1) / 2, 1)
		local dx, dy = (x - (x1 + x2) / 2) / rx, (y - (y1 + y2) / 2) / ry
		return dx * dx + dy * dy <= 1
	end
	return x >= x1 and x <= x2 and y >= y1 and y <= y2
end

local function shape_at(strokes: { Stroke }, x: number, y: number, slack: number): number?
	for i = #strokes, 1, -1 do
		if hit(strokes[i], x, y, slack) then
			return i
		end
	end
	return nil
end

local function translated(s: Stroke, dx: number, dy: number): Stroke
	local one = table.clone(s)
	one.x1 = s.x1 + dx
	one.y1 = s.y1 + dy
	one.x2 = s.x2 + dx
	one.y2 = s.y2 + dy
	if s.kind == "pen" and s.points then
		local points = table.clone(s.points)
		for i, p in points do
			points[i] = { p[1] + dx, p[2] + dy }
		end
		one.points = points
	end
	return one
end

local function bounds_of(strokes: { Stroke }): { x: number, y: number, w: number, h: number }
	local min_x, min_y, max_x, max_y = math.huge, math.huge, -math.huge, -math.huge
	local function point(x: number, y: number, r: number)
		min_x = math.min(min_x, x - r)
		min_y = math.min(min_y, y - r)
		max_x = math.max(max_x, x + r)
		max_y = math.max(max_y, y + r)
	end
	for _, s in strokes do
		local r = math.max(1, s.width) / 2
		if s.kind == "pen" and s.points then
			for _, p in s.points do
				point(p[1], p[2], r)
			end
		else
			local w = math.abs(s.x2 - s.x1)
			local h = math.abs(s.y2 - s.y1)
			local x = math.min(s.x1, s.x2)
			local y = math.min(s.y1, s.y2)
			point(x, y, r)
			point(x + w, y + h, r)
		end
	end
	if min_x == math.huge then
		return { x = 0, y = 0, w = 1, h = 1 }
	end
	return {
		x = min_x,
		y = min_y,
		w = math.max(1, max_x - min_x),
		h = math.max(1, max_y - min_y),
	}
end

-- Whether world rectangle (`x1`, `y1`)-(`x2`, `y2`) overlaps stroke `s`:
-- its painted bounds, stroke width included, meet the marquee.
local function box_hit(s: Stroke, x1: number, y1: number, x2: number, y2: number): boolean
	local b = bounds_of({ s })
	return b.x <= x2 and b.x + b.w >= x1 and b.y <= y2 and b.y + b.h >= y1
end

local function draw_stroke(c: Canvas, s: Stroke)
	if s.kind == "pen" and s.points then
		local points = s.points
		if #points == 1 then
			c:circle(points[1][1], points[1][2], math.max(0.5, s.width / 2), s.color)
		elseif #points >= 2 then
			local path = ui.path():move(points[1][1], points[1][2])
			for i = 2, #points do
				path:line(points[i][1], points[i][2])
			end
			c:stroke(path, s.color, s.width, { cap = "round", join = "round" })
		end
	elseif s.kind == "line" then
		c:line(s.x1, s.y1, s.x2, s.y2, s.color, s.width, { cap = "round" })
	elseif s.kind == "rect" then
		local x = math.min(s.x1, s.x2)
		local y = math.min(s.y1, s.y2)
		local w = math.abs(s.x2 - s.x1)
		local h = math.abs(s.y2 - s.y1)
		if w > 0.01 or h > 0.01 then
			local radius = math.min(8, w / 2, h / 2)
			c:stroke(ui.path():rect(x, y, math.max(w, 0.01), math.max(h, 0.01), radius), s.color, s.width, { join = "round" })
		end
	elseif s.kind == "ellipse" then
		local x = math.min(s.x1, s.x2)
		local y = math.min(s.y1, s.y2)
		local w = math.abs(s.x2 - s.x1)
		local h = math.abs(s.y2 - s.y1)
		if w > 0.01 or h > 0.01 then
			c:stroke(ui.path():ellipse(x, y, math.max(w, 0.01), math.max(h, 0.01)), s.color, s.width)
		end
	end
end

local M = {}

export type Props = {
	-- The chat whose pad this is: its drawing, history, tool and view are kept
	-- per chat, so switching away and back preserves this session alone.
	chat: string?,
	-- Cancel/Escape: discard the drawing and close the session.
	on_close: () -> (),
	-- Minimize: hide the pad, keeping its drawing, history and view in memory.
	on_minimize: () -> (),
	-- Whether the pad is put away (it stays mounted while minimized).
	minimized: () -> boolean,
	on_attach: (png: string) -> (),
	class: string?,
}

function M.Sketch(props: Props): Node
	-- A chat's drawing outlives this component being put away for another chat
	-- (the composer swaps nodes by chat), so its signals are keyed by chat.
	-- A finished session (Cancel, Escape, Attach) resets them below.
	local chat = props.chat or ""
	local owner = if chat == "" then "new" else "chat:" .. chat
	local function kept<T>(key: string, initial: T): State<T>
		return ui.state(`composer_sketch:{owner}:{key}`, initial)
	end
	local items = kept("items", {} :: { Stroke })
	local past = kept("past", {} :: { { Stroke } })
	local future = kept("future", {} :: { { Stroke } })
	local tool = kept("tool", "pen" :: Tool)
	local selected = kept("selected", {} :: { number })
	local marquee = ui.use_state(nil :: { x: number, y: number, w: number, h: number }?)
	local view = kept("view", { x = 0, y = 0, zoom = 1 })
	local board = ui.use_state({ w = 640, h = 360 })
	local generating = ui.use_state(false)
	local alive = true
	local pan_signal = ui.shared("sketch.pan", nil :: any)
	local panning = false
	local pan_base: { x: number, y: number, zoom: number }? = nil

	local function sync_cursor()
		if panning or (gesture and gesture.kind == "pan") then
			cursor:set("grabbing")
		elseif gesture and gesture.kind == "move" then
			cursor:set("move")
		elseif space then
			cursor:set("grab")
		else
			cursor:set(idle_cursor(tool:peek()))
		end
	end

	-- The host publishes a middle-button drag's cumulative offset in
	-- `sketch.pan` (src/sketch.rs: pan); each move is applied against the
	-- view it started from, so the signal stays a pure delta.
	local function apply_pan(pan: any)
		local active = type(pan) == "table" and pan.active == true
		local dx = if type(pan) == "table" and type(pan.dx) == "number" then pan.dx else 0
		local dy = if type(pan) == "table" and type(pan.dy) == "number" then pan.dy else 0
		local base = pan_base
		if active then
			if not base then
				local v = view:peek()
				base = { x = v.x, y = v.y, zoom = v.zoom }
				pan_base = base
			end
			local current = view:peek()
			local x, y = base.x + dx, base.y + dy
			if current.x ~= x or current.y ~= y or current.zoom ~= base.zoom then
				view:set({ x = x, y = y, zoom = base.zoom })
			end
			if not panning then
				panning = true
				sync_cursor()
			end
		else
			if base then
				local current = view:peek()
				local x, y = base.x + dx, base.y + dy
				if current.x ~= x or current.y ~= y or current.zoom ~= base.zoom then
					view:set({ x = x, y = y, zoom = base.zoom })
				end
				pan_base = nil
			end
			if panning then
				panning = false
				sync_cursor()
			end
		end
	end

	ui.effect(function()
		apply_pan(pan_signal:get())
	end)

	local function reset_session()
		ui.batch(function()
			items:set({})
			past:set({})
			future:set({})
			tool:set("pen")
			selected:set({})
			marquee:set(nil)
			view:set({ x = 0, y = 0, zoom = 1 })
		end)
		gesture = nil
		space = false
		cursor:set(idle_cursor("pen"))
	end

	local function close()
		reset_session()
		props.on_close()
	end

	ui.on_cleanup(function()
		alive = false
		gesture = nil
		space = false
		panning = false
		pan_base = nil
		if pan_signal:peek() ~= nil then
			pan_signal:set(nil)
		end
		-- The cursor state outlives this mount: restore it even when the
		-- board went away mid-pan.
		sync_cursor()
	end)

	local function set_tool(next: Tool)
		tool:set(next)
		gesture = nil
		marquee:set(nil)
		sync_cursor()
	end

	local function is_selected(list: { number }, id: number): boolean
		for _, chosen in list do
			if chosen == id then
				return true
			end
		end
		return false
	end

	local function drop_stale_selection()
		local current = selected:peek()
		if #current == 0 then
			return
		end
		local list = items:peek()
		local kept = {}
		local changed = false
		for _, id in current do
			local found = false
			for _, s in list do
				if s.id == id then
					found = true
					break
				end
			end
			if found then
				table.insert(kept, id)
			else
				changed = true
			end
		end
		if changed then
			selected:set(kept)
		end
	end

	local function remember()
		local stack = table.clone(past:peek())
		table.insert(stack, items:peek())
		if #stack > 60 then
			table.remove(stack, 1)
		end
		past:set(stack)
		future:set({})
	end

	local function undo()
		local stack = past:peek()
		if #stack == 0 then
			return
		end
		local keep = table.clone(stack)
		local prev = table.remove(keep)
		local forward = table.clone(future:peek())
		table.insert(forward, items:peek())
		past:set(keep)
		future:set(forward)
		items:set(prev or {})
		drop_stale_selection()
	end

	local function redo()
		local stack = future:peek()
		if #stack == 0 then
			return
		end
		local keep = table.clone(stack)
		local next_items = table.remove(keep)
		local back = table.clone(past:peek())
		table.insert(back, items:peek())
		future:set(keep)
		past:set(back)
		items:set(next_items or {})
		drop_stale_selection()
	end

	local function clear()
		if #items:peek() == 0 then
			return
		end
		remember()
		items:set({})
		selected:set({})
	end

	local function delete_selected()
		local chosen = selected:peek()
		if #chosen == 0 then
			return false
		end
		local remove = {}
		for _, id in chosen do
			remove[id] = true
		end
		local kept = {}
		local removed = false
		for _, s in items:peek() do
			if remove[s.id] then
				removed = true
			else
				table.insert(kept, s)
			end
		end
		if not removed then
			selected:set({})
			return false
		end
		remember()
		items:set(kept)
		selected:set({})
		return true
	end

	local function zoom_about(factor: number, sx: number, sy: number)
		local v = view:peek()
		local zoom = math.clamp(v.zoom * factor, ZOOM_MIN, ZOOM_MAX)
		local wx, wy = to_world(v, sx, sy)
		view:set({ x = sx - wx * zoom, y = sy - wy * zoom, zoom = zoom })
	end

	local function press(e: PointerEvent)
		local v = view:peek()
		local current = tool:peek()
		-- The Hand tool, or Space held over any tool, drags the view. A
		-- middle-button drag arrives through `sketch.pan` above.
		if current == "pan" or space then
			gesture = { kind = "pan", sx = e.local_x, sy = e.local_y, view = v }
			sync_cursor()
			return
		end
		local wx, wy = to_world(v, e.local_x, e.local_y)
		if current == "select" then
			local list = items:peek()
			local slack = 6 / math.max(v.zoom, 0.01)
			local index = shape_at(list, wx, wy, slack)
			local s = index and list[index]
			if index and s then
				local chosen = selected:peek()
				if not is_selected(chosen, s.id) then
					chosen = { s.id }
					selected:set(chosen)
				end
				local starts: { MoveStart } = {}
				for i, item in list do
					if is_selected(chosen, item.id) then
						table.insert(starts, { index = i, stroke = item })
					end
				end
				gesture = {
					kind = "move",
					sx = e.local_x,
					sy = e.local_y,
					wx = wx,
					wy = wy,
					view = v,
					starts = starts,
					moved = false,
				}
				sync_cursor()
			else
				selected:set({})
				marquee:set(nil)
				gesture = {
					kind = "marquee",
					sx = e.local_x,
					sy = e.local_y,
					wx = wx,
					wy = wy,
					view = v,
					moved = false,
				}
			end
			return
		end
		selected:set({})
		next_id += 1
		local s: Stroke = {
			id = next_id,
			kind = current,
			color = INK,
			width = math.max(1, 3 / math.max(v.zoom, 0.01)),
			x1 = wx,
			y1 = wy,
			x2 = wx,
			y2 = wy,
		}
		if current == "pen" then
			s.points = { { wx, wy } }
		end
		remember()
		items:push(s)
		gesture = { kind = "draw", sx = e.local_x, sy = e.local_y, view = v }
	end

	local function move(e: PointerEvent)
		if gesture == nil then
			return
		end
		if gesture.kind == "pan" then
			local v = gesture.view
			view:set({
				x = v.x + e.local_x - gesture.sx,
				y = v.y + e.local_y - gesture.sy,
				zoom = v.zoom,
			})
			return
		end
		if gesture.kind == "move" then
			local starts = gesture.starts
			if not starts or #starts == 0 then
				return
			end
			if not gesture.moved then
				if math.abs(e.local_x - gesture.sx) + math.abs(e.local_y - gesture.sy) < 2 then
					return
				end
				gesture.moved = true
				remember()
			end
			local v = view:peek()
			local wx, wy = to_world(v, e.local_x, e.local_y)
			local dx, dy = wx - (gesture.wx or 0), wy - (gesture.wy or 0)
			local list = items:peek()
			for _, start in starts do
				local current = list[start.index]
				if current and current.id == start.stroke.id then
					items:set_key(start.index, translated(start.stroke, dx, dy))
				end
			end
			return
		end
		if gesture.kind == "marquee" then
			if not gesture.moved then
				if math.abs(e.local_x - gesture.sx) + math.abs(e.local_y - gesture.sy) < 2 then
					return
				end
				gesture.moved = true
			end
			local v = gesture.view
			local sx2, sy2 = e.local_x, e.local_y
			local x1, x2 = math.min(gesture.sx, sx2), math.max(gesture.sx, sx2)
			local y1, y2 = math.min(gesture.sy, sy2), math.max(gesture.sy, sy2)
			marquee:set({ x = x1, y = y1, w = x2 - x1, h = y2 - y1 })
			local wx, wy = to_world(v, sx2, sy2)
			local wx1, wx2 = math.min(gesture.wx or wx, wx), math.max(gesture.wx or wx, wx)
			local wy1, wy2 = math.min(gesture.wy or wy, wy), math.max(gesture.wy or wy, wy)
			local picked = {}
			for _, s in items:peek() do
				if box_hit(s, wx1, wy1, wx2, wy2) then
					table.insert(picked, s.id)
				end
			end
			selected:set(picked)
			return
		end
		local v = view:peek()
		local wx, wy = to_world(v, e.local_x, e.local_y)
		local list = items:peek()
		local index = #list
		local s = list[index]
		if not s then
			return
		end
		local x2, y2 = wx, wy
		if e.shift and s.kind ~= "line" and s.kind ~= "pen" then
			local dx, dy = wx - s.x1, wy - s.y1
			local side = math.max(math.abs(dx), math.abs(dy))
			x2 = s.x1 + (if dx < 0 then -side else side)
			y2 = s.y1 + (if dy < 0 then -side else side)
		elseif e.shift and s.kind == "line" then
			local dx, dy = wx - s.x1, wy - s.y1
			local length = math.sqrt(dx * dx + dy * dy)
			if length > 0.01 then
				local angle = math.atan2(dy, dx)
				local snapped = math.floor(angle / (math.pi / 4) + 0.5) * (math.pi / 4)
				x2 = s.x1 + math.cos(snapped) * length
				y2 = s.y1 + math.sin(snapped) * length
			end
		elseif s.kind == "pen" then
			local last = s.points and s.points[#s.points]
			if last and math.abs(wx - last[1]) + math.abs(wy - last[2]) < 0.75 / math.max(v.zoom, 0.01) then
				return
			end
		end
		local one = table.clone(s)
		if s.kind == "pen" and s.points then
			local points = table.clone(s.points)
			table.insert(points, { x2, y2 })
			one.points = points
		end
		one.x2, one.y2 = x2, y2
		items:set_key(index, one)
	end

	local function release(e: PointerEvent)
		if gesture == nil then
			return
		end
		if gesture.kind == "pan" then
			gesture = nil
			sync_cursor()
			return
		end
		if gesture.kind == "move" then
			gesture = nil
			sync_cursor()
			return
		end
		if gesture.kind == "marquee" then
			gesture = nil
			marquee:set(nil)
			sync_cursor()
			return
		end
		-- Drop a click that never moved from the shape tools (a pen click is a
		-- dot, a real mark).
		local list = items:peek()
		local s = list[#list]
		if s and s.kind ~= "pen" then
			local dx, dy = math.abs(s.x2 - s.x1), math.abs(s.y2 - s.y1)
			local small = 2 / math.max(view:peek().zoom, 0.01)
			if dx < small and dy < small then
				items:remove(#list)
				-- (Its press's history entry goes with it: a click that drew
				-- nothing leaves undo where it was.)
				local stack = table.clone(past:peek())
				table.remove(stack)
				past:set(stack)
			end
		end
		gesture = nil
	end

	local function key(e: KeyEvent): boolean
		if props.minimized() or e.editing then
			return false
		end
		if e.key == "Escape" then
			close()
			return true
		end
		if e.key == " " then
			if e.shift or e.cmd or e.ctrl or e.alt or e.meta then
				return false
			end
			space = true
			sync_cursor()
			return true
		end
		local lower = string.lower(e.key)
		if (e.cmd or e.ctrl or e.meta) and lower == "z" then
			if e.shift then
				redo()
			else
				undo()
			end
			return true
		end
		if e.cmd or e.ctrl or e.meta or e.alt then
			return false
		end
		if lower == "backspace" or lower == "delete" then
			delete_selected()
			return true
		end
		if lower == "v" then
			set_tool("select")
		elseif lower == "b" or lower == "p" then
			set_tool("pen")
		elseif lower == "l" then
			set_tool("line")
		elseif lower == "r" then
			set_tool("rect")
		elseif lower == "o" or lower == "e" then
			set_tool("ellipse")
		elseif lower == "h" then
			set_tool("pan")
		elseif utf8.len(e.key) == 1 then
			-- A bare printable key over the open pad belongs to the pad, not
			-- to the shell's type-into-the-composer shortcut behind it.
			return true
		else
			return false
		end
		return true
	end

	local function key_up(k: string): boolean
		if props.minimized() then
			return false
		end
		if k == " " and space then
			space = false
			sync_cursor()
			return true
		end
		return false
	end

	local function minimize()
		gesture = nil
		marquee:set(nil)
		space = false
		sync_cursor()
		props.on_minimize()
	end

	local function attach()
		if generating:peek() then
			return
		end
		local snapshot = items:peek()
		if #snapshot == 0 then
			return
		end
		local box = bounds_of(snapshot)
		local natural_w = box.w + PAD * 2
		local natural_h = box.h + PAD * 2
		-- (A large sketch is fitted into a 2400-pixel square rather than
		-- cropped; a usual one renders at 2x.)
		local scale = math.min(SCALE, 2400 / natural_w, 2400 / natural_h)
		local width = math.max(1, math.ceil(natural_w))
		local height = math.max(1, math.ceil(natural_h))
		local left = box.x - PAD
		local top = box.y - PAD
		generating:set(true)
		ui.task(function()
			local ok, result = pcall(function()
				return ui.render_canvas(function(c: Canvas, w: number, h: number)
					for _, s in snapshot do
						draw_stroke(c, s)
					end
				end, {
					width = width,
					height = height,
					scale = scale,
					x = left,
					y = top,
					background = "#ffffff",
					format = "png",
				}):await()
			end)
			if not alive then
				return
			end
			generating:set(false)
			if ok and type(result) == "string" and result ~= "" then
				reset_session()
				props.on_attach(result)
			end
		end)
	end

	local function tool_button(name: Tool, icon: Icon.Name, label_key: string): Node
		return IconButton {
			id = "composer-sketch-tool-" .. name,
			icon = icon,
			label = locale.t(label_key),
			size = "md",
			tone = "quiet",
			lit = function(): boolean
				return tool:get() == name
			end,
			pressed = function(): boolean
				return tool:get() == name
			end,
			on_click = function()
				set_tool(name)
			end,
		}
	end

	local drawing = ui.canvas {
		id = "composer-sketch-drawing",
		w_full = true,
		h_full = true,
		view = view,
		bg = PAPER,
		each = items,
		draw_item = draw_stroke,
	}

	-- The selection's outline, in screen coordinates over the transformed
	-- strokes: it stays a constant size on screen as the view pans and zooms.
	local function selection_rect(): { x: number, y: number, w: number, h: number }?
		if tool:get() ~= "select" then
			return nil
		end
		local chosen = selected:get()
		local picked = {}
		for _, s in items:get() do
			if is_selected(chosen, s.id) then
				table.insert(picked, s)
			end
		end
		if #picked == 0 then
			return nil
		end
		local v = view:get()
		local zoom = math.max(v.zoom, 0.01)
		local b = bounds_of(picked)
		local pad = 4 / zoom
		local x, y = to_screen(v, b.x - pad, b.y - pad)
		return { x = x, y = y, w = (b.w + pad * 2) * zoom, h = (b.h + pad * 2) * zoom }
	end
	local selection = ui.computed(selection_rect)
	local marks = ui.div {
		id = "composer-sketch-selection",
		absolute = true,
		pointer_events = "none",
		hidden = function(): boolean
			return selection:get() == nil
		end,
		left = function(): number?
			local r = selection:get()
			return if r then r.x else nil
		end,
		top = function(): number?
			local r = selection:get()
			return if r then r.y else nil
		end,
		w = function(): number?
			local r = selection:get()
			return if r then r.w else nil
		end,
		h = function(): number?
			local r = selection:get()
			return if r then r.h else nil
		end,
		border = 1.5,
		border_color = "$accent",
		rounded = "$radius.sm",
	}

	local marquee_box = ui.div {
		id = "composer-sketch-marquee",
		absolute = true,
		pointer_events = "none",
		hidden = function(): boolean
			return marquee:get() == nil
		end,
		left = function(): number?
			local r = marquee:get()
			return if r then r.x else nil
		end,
		top = function(): number?
			local r = marquee:get()
			return if r then r.y else nil
		end,
		w = function(): number?
			local r = marquee:get()
			return if r then r.w else nil
		end,
		h = function(): number?
			local r = marquee:get()
			return if r then r.h else nil
		end,
		border = 1.5,
		border_color = "$accent",
		rounded = "$radius.sm",
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			bg = "$accent",
			opacity = 0.12,
			rounded = "$radius.sm",
		},
	}

	local board_el: any = nil
	local board_node = ui.overlay {
		id = "composer-sketch-board",
		grow = 1,
		w_full = true,
		min_w = 0,
		min_h = 0,
		overflow = "hidden",
		bg = PAPER,
		focusable = true,
		cursor = function(): Cursor
			return cursor:get()
		end,
		on_mount = function(el: any)
			board_el = el
			sync_cursor()
			-- (The menu that opened the pad takes focus back as it closes; try
			-- again over the next frames until the board has the keys.)
			if el:focus() then
				return
			end
			local tries = 0
			local function take()
				if not alive then
					return
				end
				tries += 1
				if not el:focus() and tries < 10 then
					ui.after(16, take)
				end
			end
			ui.after(0, take)
		end,
		on_resize = function(size: { w: number, h: number })
			local b = board:peek()
			if math.abs(b.w - size.w) > 0.5 or math.abs(b.h - size.h) > 0.5 then
				board:set({ w = size.w, h = size.h })
			end
		end,
		on_press = press,
		on_pointer_move = move,
		on_release = release,
		on_wheel = function(e: WheelEvent): boolean
			if e.meta or e.ctrl then
				zoom_about(math.exp(-e.dy * 0.01), e.local_x, e.local_y)
			else
				local v = view:peek()
				view:set({ x = v.x - e.dx, y = v.y - e.dy, zoom = v.zoom })
			end
			return true
		end,
		on_pinch = function(e: PinchEvent): boolean
			zoom_about(1 + e.scale, e.local_x, e.local_y)
			return true
		end,
		drawing,
		marks,
		marquee_box,
	}

	-- Restored from its chip: the board takes the keys again.
	ui.effect(function()
		if props.minimized() then
			return
		end
		local el = board_el
		if el then
			ui.after(0, function()
				if alive and not props.minimized() then
					el:focus()
				end
			end)
		end
	end)

	-- The toolbar and attach row sit inside the pill's 1-point edge. Make
	-- each control a full pill/circle whose corner meets the pill's own at
	-- the same centre: its padding is the pill's inner corner less the
	-- control's half height, so the curves nest instead of fighting.
	local shell_corner = control.nest("$zeron.composer.radius", 1)
	local tool_height = (ui.theme.get("zeron.icon_button.md") :: number?) or 24
	local tool_radius = math.min(tool_height / 2, shell_corner)
	local tool_pad = math.max(0, shell_corner - tool_radius)
	local action_radius = math.min(control.H.sm / 2, shell_corner)
	local action_pad = math.max(0, shell_corner - action_radius)
	local function nested_theme(radius: number): { [string]: any }
		return {
			radius = { sm = radius, md = radius, lg = radius, xl = radius },
			zeron = { icon_button = { radius = radius } },
		}
	end

	return ui.column {
		id = "composer-sketch",
		class = props.class,
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		bg = chrome,
		overflow = "hidden",
		hidden = function(): boolean
			return props.minimized()
		end,
		-- Keys bubble here from the board and the toolbar alike: they are the
		-- open pad's only while focus is in it, never the window's behind it.
		on_key = key,
		on_key_up = key_up,
		ui.row {
			id = "composer-sketch-toolbar",
			theme = nested_theme(tool_radius),
			-- Snap the whole toolbar to whole points: the centered row otherwise
			-- lands on a half-point at odd widths, its rounded button boxes and
			-- its rasterized glyphs snap to whole pixels differently and the
			-- glyph drifts ~1 point right of the button's center.
			snap = true,
			w_full = true,
			shrink = 0,
			items = "center",
			gap = "$space.1",
			p = ui.raw(tool_pad, "the pill's inner corner less a 24-point tool's half height"),
			border_sides = { 0, 0, 1, 0 },
			border_color = "$border",
			bg = chrome,
			tool_button("select", "cursor", "ds.composer.sketch.select"),
			tool_button("pen", "pen", "ds.composer.sketch.pen"),
			tool_button("line", "sketch-line", "ds.composer.sketch.line"),
			tool_button("rect", "sketch-rect", "ds.composer.sketch.rect"),
			tool_button("ellipse", "sketch-ellipse", "ds.composer.sketch.ellipse"),
			tool_button("pan", "sketch-hand", "ds.composer.sketch.pan"),
			ui.div {
				w = 1,
				h = 18,
				shrink = 0,
				mx = "$space.1",
				bg = "$border",
			},
			IconButton {
				id = "composer-sketch-undo",
				icon = "sketch-undo",
				label = locale.t("ds.composer.sketch.undo"),
				size = "md",
				tone = "quiet",
				disabled = function(): boolean
					return #past:get() == 0
				end,
				on_click = undo,
			},
			IconButton {
				id = "composer-sketch-redo",
				icon = "sketch-redo",
				label = locale.t("ds.composer.sketch.redo"),
				size = "md",
				tone = "quiet",
				disabled = function(): boolean
					return #future:get() == 0
				end,
				on_click = redo,
			},
			IconButton {
				id = "composer-sketch-clear",
				icon = "trash-bin-minimalistic",
				label = locale.t("ds.composer.sketch.clear"),
				size = "md",
				tone = "danger",
				disabled = function(): boolean
					return #items:get() == 0
				end,
				on_click = clear,
			},
			ui.div { grow = 1, min_w = 0 },
			IconButton {
				id = "composer-sketch-minimize",
				icon = "alt-arrow-down",
				label = locale.t("ds.composer.sketch.minimize"),
				size = "md",
				tone = "quiet",
				on_click = minimize,
			},
		},
		board_node,
		ui.row {
			id = "composer-sketch-actions",
			theme = nested_theme(action_radius),
			w_full = true,
			shrink = 0,
			items = "center",
			gap = "$space.2",
			p = ui.raw(action_pad, "the pill's inner corner less a 28-point action's half height"),
			border_sides = { 1, 0, 0, 0 },
			border_color = "$border",
			bg = chrome,
			ui.div { grow = 1, min_w = 0 },
			Button {
				locale.t("ds.composer.sketch.cancel"),
				tone = "ghost",
				size = "sm",
				on_click = close,
			},
			Button {
				id = "composer-sketch-attach",
				locale.t("ds.composer.sketch.confirm"),
				tone = "primary",
				size = "sm",
				busy = generating,
				disabled = function(): boolean
					return #items:get() == 0
				end,
				on_click = attach,
			},
		},
	}
end

return M

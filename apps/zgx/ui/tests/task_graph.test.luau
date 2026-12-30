-- The workflow graph in one task's detail: the route's stages as nodes on a
-- pannable, zoomable canvas, the current stage set apart from the ones
-- crossed and the ones ahead, the template's transitions as arrows laid out
-- left to right, and nodes that move by drag in graph coordinates without
-- losing their place while the detail is open.

local function bounds(app: any, sel: string): (number, number, number, number)
	local line = (app:tree(sel):match("[^\n]+")) or ""
	local x, y, w, h = line:match(" (%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
	expect(x ~= nil).to_be(true)
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

local function open_task(app: any, title: string)
	app:resize(460, 900)
	app:frames(30)
	app:click(`role:button "Open task {title}"`)
	app:frames(30)
end

local function views_table(app: any): any
	return (app:state("panel_bot_info_task_graph_views") :: any) or {}
end

local function positions_table(app: any): any
	return (app:state("panel_bot_info_task_graph_positions") :: any) or {}
end

test("a workflow graph draws the route's nodes and marks current, visited and future stages", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	expect(app:has("#panel-bot-info-task-graph-section")).to_be(true)
	expect(app:has("#panel-bot-info-task-graph")).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-viewport")).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-controls")).to_be(true)
	-- Every stage of the frozen route is a node.
	for _, stage in { "implement", "review", "fix", "merge-proposal", "merge", "done" } do
		expect(app:has(`#panel-bot-info-task-graph-node-{stage}`)).to_be(true)
	end
	-- The stage the run stands in is current, and says so.
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-now-review >> ~"Now"')).to_be(true)
	-- The stages its history crossed are visited; the ones ahead are future.
	expect(app:has(".task-graph-node--visited.task-graph-node--implement")).to_be(true)
	for _, stage in { "fix", "merge-proposal", "merge", "done" } do
		expect(app:has(`.task-graph-node--future.task-graph-node--{stage}`)).to_be(true)
	end
	-- The existing task detail is still there, below the graph.
	expect(app:has("#panel-bot-info-task-criteria")).to_be(true)
	expect(app:has('#panel-bot-info-task >> ~"Imports the sample file"')).to_be(true)
	expect(app:has("#panel-bot-info-task-threads")).to_be(true)
	expect(app:has("#bot-info-thread-bt1")).to_be(true)
	expect(app:has('#panel-bot-info-task-meta >> ~"ship"')).to_be(true)
	expect(app:has('#panel-bot-info-task-meta >> ~"review"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a workflow graph stays inside the narrow pane with its toolbar and current node in view", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(300, 900)
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local gx, _, gw = bounds(app, "#panel-bot-info-task-graph")
	expect(gx >= 0 and gx + gw <= 300).to_be(true)
	local vx, vy, vw, vh = bounds(app, "#panel-bot-info-task-graph-viewport")
	local cx, cy, cw, ch = bounds(app, "#panel-bot-info-task-graph-controls")
	expect(cx >= gx and cx + cw <= gx + gw + 0.5).to_be(true)
	expect(cy >= 0).to_be(true)
	-- The current stage is centred in the viewport, not off to one side.
	local nx, ny, nw, nh = bounds(app, "#panel-bot-info-task-graph-node-review")
	expect(nx >= vx - 0.5 and nx + nw <= vx + vw + 0.5).to_be(true)
	expect(ny >= vy - 0.5 and ny + nh <= vy + vh + 0.5).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a workflow graph's node moves by drag in graph coordinates and keeps its place on reopen", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	local bx, by, bw, bh = bounds(app, "#panel-bot-info-task-graph-node-fix")
	app:drag("#panel-bot-info-task-graph-node-fix", "#panel-bot-info-task-graph-zoom-out")
	app:frames(30)
	local ax, ay = bounds(app, "#panel-bot-info-task-graph-node-fix")
	expect(math.abs(ax - bx) > 8 or math.abs(ay - by) > 8).to_be(true)
	-- The moved node is kept in graph coordinates, not the view's pan, and the
	-- graph is still drawn (nodes and edges alike).
	local stored = positions_table(app)["workflow-tk1:ship"]
	expect(stored).never.to_be_nil()
	expect(stored.fix ~= nil).to_be(true)
	expect(stored.fix.x >= 0 and stored.fix.y >= 0).to_be(true)
	expect(views_table(app)["workflow-tk1:ship"]).to_be_nil()
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	-- Dragging the current node does not take its current mark away either.
	local rx, ry = bounds(app, "#panel-bot-info-task-graph-node-review")
	app:drag("#panel-bot-info-task-graph-node-review", "#panel-bot-info-task-graph-zoom-out")
	app:frames(30)
	local arx, ary = bounds(app, "#panel-bot-info-task-graph-node-review")
	expect(math.abs(arx - rx) > 8 or math.abs(ary - ry) > 8).to_be(true)
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	expect(positions_table(app)["workflow-tk1:ship"].review ~= nil).to_be(true)
	-- Leave the detail and come back: the positions are kept for the session.
	app:click('role:button "Back to the bot"')
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local kept = positions_table(app)["workflow-tk1:ship"]
	expect(kept ~= nil and kept.fix ~= nil and kept.review ~= nil).to_be(true)
	expect(math.abs(kept.fix.x - stored.fix.x) <= 1 and math.abs(kept.fix.y - stored.fix.y) <= 1).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-node-fix")).to_be(true)
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a workflow graph still draws its current node when no template was frozen", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Publish the release notes")
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#panel-bot-info-task-graph-node-review")
	local nx, ny, nw, nh = bounds(app, "#panel-bot-info-task-graph-now-review")
	expect(nx >= rx and nx + nw <= rx + rw + 0.5).to_be(true)
	expect(ny >= ry and ny + nh <= ry + rh + 0.5).to_be(true)
	expect(app:has("#panel-bot-info-task-criteria-empty")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a workflow graph lays stages out left to right in layers and keeps the current stage's Now label inside its node", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	local gx, gy, gw, gh = bounds(app, "#panel-bot-info-task-graph")
	local _, _, _, node_h = bounds(app, "#panel-bot-info-task-graph-node-implement")
	expect(gh >= node_h * 3).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#panel-bot-info-task-graph-node-review")
	local nx, ny, nw, nh = bounds(app, "#panel-bot-info-task-graph-now-review")
	expect(nx >= rx and nx + nw <= rx + rw + 0.5).to_be(true)
	expect(ny >= ry and ny + nh <= ry + rh + 0.5).to_be(true)
	-- The forward stages read left to right.
	local names = { "implement", "review", "merge-proposal", "merge", "done" }
	local prev_x: number? = nil
	for _, stage in names do
		local x, _, w = bounds(app, `#panel-bot-info-task-graph-node-{stage}`)
		if prev_x ~= nil then
			expect(x >= prev_x + w).to_be(true)
		end
		prev_x = x
	end
	-- The loop-back stage (fix) shares review's next column, in its own lane.
	local fx, fy, fw, fh = bounds(app, "#panel-bot-info-task-graph-node-fix")
	local mx, my, mw, mh = bounds(app, "#panel-bot-info-task-graph-node-merge-proposal")
	expect(math.abs(fx - mx) <= 1).to_be(true)
	expect(math.abs(fy - my) >= fh - 1).to_be(true)
	-- No two nodes overlap.
	local all = { "implement", "review", "fix", "merge-proposal", "merge", "done" }
	for i = 1, #all do
		local ax, ay, aw, ah = bounds(app, `#panel-bot-info-task-graph-node-{all[i]}`)
		for j = i + 1, #all do
			local bx, by, bw, bh = bounds(app, `#panel-bot-info-task-graph-node-{all[j]}`)
			local overlap = ax < bx + bw - 0.5 and bx < ax + aw - 0.5 and ay < by + bh - 0.5 and by < ay + ah - 0.5
			expect(overlap).to_be(false)
		end
	end
	expect(app:error()).to_be(nil)
end)

test("a workflow graph draws every stage of the real development template in a layered layout", function()
	local app = mount("bot_pane_fixture.luau")
	local stages = {
		"implement", "review", "fix", "merge-proposal", "merge", "done",
		"reproduce", "root-cause", "baseline", "change", "measure", "observe",
		"interrogate", "cause", "decide", "characterize", "restructure", "attempt",
		"synthesize", "prototype", "prototype-review", "spec", "spec-review",
		"eval", "eval-review", "parity", "visual-review",
	}
	app:resize(460, 900)
	app:frames(30)
	app:command("test.bot_pane_development_task")
	app:frames(30)
	app:click('role:button "Open task Fix the development workflow graph"')
	app:frames(30)
	local gx, gy, gw, gh = bounds(app, "#panel-bot-info-task-graph")
	local _, _, _, node_h = bounds(app, "#panel-bot-info-task-graph-node-implement")
	local min_x, max_x = nil :: number?, nil :: number?
	for _, stage in stages do
		expect(app:has(`#panel-bot-info-task-graph-node-{stage}`)).to_be(true)
		local x, y, w, h = bounds(app, `#panel-bot-info-task-graph-node-{stage}`)
		expect(h >= node_h).to_be(true)
		min_x = if min_x == nil or x < min_x then x else min_x
		max_x = if max_x == nil or x + w > max_x then x + w else max_x
	end
	-- The graph is wider than the pane (pan/zoom rather than cramming every
	-- stage into one screen), and a sensible height rather than one huge strip.
	expect((max_x or 0) - (min_x or 0) > gw * 2).to_be(true)
	expect(gh >= node_h * 8 and gh <= 520).to_be(true)
	-- No two of the 27 stages overlap.
	for i = 1, #stages do
		local ax, ay, aw, ah = bounds(app, `#panel-bot-info-task-graph-node-{stages[i]}`)
		for j = i + 1, #stages do
			local bx, by, bw, bh = bounds(app, `#panel-bot-info-task-graph-node-{stages[j]}`)
			local overlap = ax < bx + bw - 0.5 and bx < ax + aw - 0.5 and ay < by + bh - 0.5 and by < ay + ah - 0.5
			expect(overlap).to_be(false)
		end
	end
	-- The main forward route reads left to right.
	local path = { "implement", "review", "merge-proposal", "merge", "done" }
	local prev_x: number? = nil
	for _, stage in path do
		local x, _, w = bounds(app, `#panel-bot-info-task-graph-node-{stage}`)
		if prev_x ~= nil then
			expect(x >= prev_x + w).to_be(true)
		end
		prev_x = x
	end
	expect(app:has(".task-graph-node--current.task-graph-node--reproduce")).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-now-reproduce >> ~"Now"')).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#panel-bot-info-task-graph-node-reproduce")
	local nx, ny, nw, nh = bounds(app, "#panel-bot-info-task-graph-now-reproduce")
	expect(nx >= rx and nx + nw <= rx + rw + 0.5).to_be(true)
	expect(ny >= ry and ny + nh <= ry + rh + 0.5).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	expect(app:has(".task-graph-node--visited.task-graph-node--root-cause")).to_be(true)
	-- Every start node (the template's entry and each path's entry) sits
	-- vertically at the left edge; no triage fan-out origin remains.
	local starts = { "implement", "reproduce", "baseline", "observe", "characterize", "attempt", "prototype", "spec", "eval" }
	local start_x: number? = nil
	local prev_start_y: number? = nil
	for _, stage in starts do
		local sx, sy, sw = bounds(app, `#panel-bot-info-task-graph-node-{stage}`)
		if start_x == nil then
			start_x = sx
		else
			expect(math.abs(sx - start_x) <= 1).to_be(true)
		end
		expect(sw > 0).to_be(true)
		if prev_start_y ~= nil then
			expect(sy > prev_start_y).to_be(true)
		end
		prev_start_y = sy
		expect(sx <= min_x + 1).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

test("a workflow graph zooms, pans, fits and resets from its toolbar and wheel", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	local graph = "workflow-tk1:ship"
	expect(views_table(app)[graph]).to_be_nil()
	-- Zoom buttons walk the canvas about its middle and update the label.
	app:click("#panel-bot-info-task-graph-zoom-in")
	app:frames(20)
	local after_in = views_table(app)[graph]
	expect(after_in ~= nil).to_be(true)
	expect(math.abs((after_in.scale or 0) - 1.25) < 0.01).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-zoom-label >> ~"125%"')).to_be(true)
	app:click("#panel-bot-info-task-graph-zoom-out")
	app:frames(20)
	local after_out = views_table(app)[graph]
	expect(math.abs((after_out.scale or 0) - 1) < 0.01).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-zoom-label >> ~"100%"')).to_be(true)
	-- The wheel without a modifier pans the canvas.
	app:wheel("#panel-bot-info-task-graph-viewport", { dx = 24, dy = 30 })
	app:frames(20)
	local after_pan = views_table(app)[graph]
	expect(math.abs((after_pan.x or 0) - (after_out.x or 0) + 24) < 1.5).to_be(true)
	expect(math.abs((after_pan.y or 0) - (after_out.y or 0) + 30) < 1.5).to_be(true)
	-- Fit brings the whole over-wide graph into the pane.
	app:click("#panel-bot-info-task-graph-fit")
	app:frames(20)
	local fitted = views_table(app)[graph]
	expect(fitted.scale < 0.5 and fitted.scale >= 0.12).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-zoom-label >> ~"%"')).to_be(true)
	-- Reset returns to the automatic layout at 1:1.
	app:click("#panel-bot-info-task-graph-reset")
	app:frames(20)
	expect(views_table(app)[graph]).to_be_nil()
	expect(positions_table(app)[graph]).to_be_nil()
	expect(app:has('#panel-bot-info-task-graph-zoom-label >> ~"100%"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- (Issue #1076 — the reproduction.) The graph stands at `review` on the ship
-- route, whose template offers `merge-proposal` next and also `fix` and
-- `merge` from `review`. The run has walked only implement → review.
-- The accent trail must be that move and nothing else: the offered
-- moves are not history and must not be lit.
test("a workflow graph lights only the moves its history crossed, not the ones nextStages offers", function()
	local Trail = require("../screens/panel/task_graph_trail")
	local task = {
		workflow = "ship",
		stage = "review",
		run = {
			id = "workflow-t1076",
			stage = "review",
			nextStages = { "fix", "merge", "merge-proposal" },
			history = {
				{ to = "implement" },
				{ from = "implement", to = "review" },
			},
		},
	}
	local lit = Trail.of(task).crossed
	expect(lit["implement\0review"]).to_be(true)
	expect(lit["review\0fix"]).to_be(nil)
	expect(lit["review\0merge"]).to_be(nil)
	expect(lit["review\0merge-proposal"]).to_be(nil)
	local crossed = 0
	for _ in pairs(lit) do
		crossed += 1
	end
	expect(crossed).to_be(1)

	-- A loop the history really took stays lit, first traversal and return,
	-- while the move still offered from the current stage does not: the
	-- history is the only thing that lights an edge.
	local looped = Trail.of({
		workflow = "ship",
		stage = "review",
		run = {
			id = "workflow-t1076b",
			stage = "review",
			nextStages = { "fix", "merge-proposal" },
			history = {
				{ to = "implement" },
				{ from = "implement", to = "review" },
				{ from = "review", to = "fix" },
				{ from = "fix", to = "review" },
			},
		},
	}).crossed
	expect(looped["review\0fix"]).to_be(true)
	expect(looped["fix\0review"]).to_be(true)
	expect(looped["review\0merge-proposal"]).to_be(nil)
	expect(looped["review\0merge"]).to_be(nil)

	-- A row with no history and no run lights nothing at all, rather than
	-- reading `nextStages` (or anything else) as a trail.
	expect(Trail.of({ workflow = "ship", stage = "implement" }).crossed["implement\0review"]).to_be(nil)
	local none = Trail.of({ workflow = "ship", stage = "implement", run = { id = "r", stage = "implement" } }).crossed
	expect(next(none)).to_be(nil)

	-- Through the mounted task detail too: the graph still draws on the real
	-- task whose run offers merge-proposal from review, and the trail the
	-- module names is exactly that row's history.
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	expect(app:error()).to_be(nil)
end)

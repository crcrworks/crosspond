-- The workflow graph in one task's detail: the route's stages as nodes, the
-- current stage set apart from the ones crossed and the ones ahead, the
-- template's transitions as arrows, and nodes that move by drag without
-- leaving the graph or losing their place while the detail is open.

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

test("a workflow graph draws the route's nodes and marks current, visited and future stages", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	expect(app:has("#panel-bot-info-task-graph-section")).to_be(true)
	expect(app:has("#panel-bot-info-task-graph")).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	-- Every stage of the frozen route is a node.
	for _, stage in { "triage", "implement", "review", "fix", "merge-proposal", "merge", "done" } do
		expect(app:has(`#panel-bot-info-task-graph-node-{stage}`)).to_be(true)
	end
	-- The stage the run stands in is current, and says so.
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-now-review >> ~"Now"')).to_be(true)
	-- The stages its history crossed are visited; the ones ahead are future.
	expect(app:has(".task-graph-node--visited.task-graph-node--triage")).to_be(true)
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

test("a workflow graph stays inside the narrow pane, nodes and all", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(300, 900)
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local gx, _, gw = bounds(app, "#panel-bot-info-task-graph")
	expect(gx >= 0 and gx + gw <= 300).to_be(true)
	local nx, _, nw = bounds(app, "#panel-bot-info-task-graph-node-review")
	expect(nx >= gx and nx + nw <= gx + gw).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a workflow graph's node moves by drag, stays in the graph, and keeps its place on reopen", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	local gx, gy, gw, gh = bounds(app, "#panel-bot-info-task-graph")
	local bx, by, bw, bh = bounds(app, "#panel-bot-info-task-graph-node-fix")
	app:drag("#panel-bot-info-task-graph-node-fix", "#panel-bot-info-task-graph")
	app:frames(30)
	local ax, ay, aw, ah = bounds(app, "#panel-bot-info-task-graph-node-fix")
	expect(math.abs(ax - bx) > 8 or math.abs(ay - by) > 8).to_be(true)
	-- The moved node is still wholly inside the graph, and the graph is still
	-- drawn (nodes and edges alike).
	expect(ax >= gx - 1 and ax + aw <= gx + gw + 1).to_be(true)
	expect(ay >= gy - 1 and ay + ah <= gy + gh + 1).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	-- Dragging the current node does not take its current mark away either.
	local rx, ry = bounds(app, "#panel-bot-info-task-graph-node-review")
	app:drag("#panel-bot-info-task-graph-node-review", "#panel-bot-info-task-graph-node-done")
	app:frames(30)
	local arx, ary = bounds(app, "#panel-bot-info-task-graph-node-review")
	expect(math.abs(arx - rx) > 8 or math.abs(ary - ry) > 8).to_be(true)
	expect(app:has(".task-graph-node--current.task-graph-node--review")).to_be(true)
	-- Leave the detail and come back: the positions are kept for the session.
	app:click('role:button "Back to the bot"')
	app:frames(30)
	app:click('role:button "Open task Fix the invoice import"')
	app:frames(30)
	local px, py = bounds(app, "#panel-bot-info-task-graph-node-fix")
	expect(math.abs(px - ax) <= 1 and math.abs(py - ay) <= 1).to_be(true)
	local prx, pry = bounds(app, "#panel-bot-info-task-graph-node-review")
	expect(math.abs(prx - arx) <= 1 and math.abs(pry - ary) <= 1).to_be(true)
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

test("a workflow graph leaves room for every node and keeps the current stage's Now label inside its node", function()
	local app = mount("bot_pane_fixture.luau")
	open_task(app, "Fix the invoice import")
	local gx, gy, gw, gh = bounds(app, "#panel-bot-info-task-graph")
	local _, _, _, node_h = bounds(app, "#panel-bot-info-task-graph-node-triage")
	expect(gh >= node_h * 3).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#panel-bot-info-task-graph-node-review")
	local nx, ny, nw, nh = bounds(app, "#panel-bot-info-task-graph-now-review")
	expect(nx >= rx and nx + nw <= rx + rw + 0.5).to_be(true)
	expect(ny >= ry and ny + nh <= ry + rh + 0.5).to_be(true)
	-- Every node stands wholly inside the graph with clear space around it.
	for _, stage in { "triage", "implement", "review", "fix", "merge-proposal", "merge", "done" } do
		local x, y, w, h = bounds(app, `#panel-bot-info-task-graph-node-{stage}`)
		expect(x >= gx and x + w <= gx + gw + 0.5).to_be(true)
		expect(y >= gy and y + h <= gy + gh + 0.5).to_be(true)
		expect(x > gx and y > gy and x + w < gx + gw and y + h < gy + gh).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

test("a workflow graph draws every stage of the real development template, not only the run's path stages", function()
	local app = mount("bot_pane_fixture.luau")
	local stages = {
		"triage", "implement", "review", "fix", "merge-proposal", "merge", "done",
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
	local _, _, _, node_h = bounds(app, "#panel-bot-info-task-graph-node-triage")
	for _, stage in stages do
		expect(app:has(`#panel-bot-info-task-graph-node-{stage}`)).to_be(true)
		local x, y, w, h = bounds(app, `#panel-bot-info-task-graph-node-{stage}`)
		expect(x >= gx and x + w <= gx + gw + 0.5).to_be(true)
		expect(y >= gy and y + h <= gy + gh + 0.5).to_be(true)
		expect(h >= node_h).to_be(true)
	end
	-- 28 stages in two columns give 14 rows, not one extremely tall strip.
	expect(gh >= node_h * 14 and gh < node_h * 24).to_be(true)
	expect(app:has(".task-graph-node--current.task-graph-node--reproduce")).to_be(true)
	expect(app:has('#panel-bot-info-task-graph-now-reproduce >> ~"Now"')).to_be(true)
	local rx, ry, rw, rh = bounds(app, "#panel-bot-info-task-graph-node-reproduce")
	local nx, ny, nw, nh = bounds(app, "#panel-bot-info-task-graph-now-reproduce")
	expect(nx >= rx and nx + nw <= rx + rw + 0.5).to_be(true)
	expect(ny >= ry and ny + nh <= ry + rh + 0.5).to_be(true)
	expect(app:has("#panel-bot-info-task-graph-edges")).to_be(true)
	expect(app:has(".task-graph-node--visited.task-graph-node--triage")).to_be(true)
	expect(app:error()).to_be(nil)
end)

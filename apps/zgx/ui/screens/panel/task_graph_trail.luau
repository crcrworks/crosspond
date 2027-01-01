--!strict
-- Which of a workflow graph's transitions the accent trail paints, and which
-- stages it marks visited.
--
-- The trail is what the run has actually walked: `run.history` records every
-- stage it entered and the `from → to` move that took it there ({ to = "implement" }
-- for the entry). `run.nextStages` is a different thing — the moves the
-- template *offers* from where the run stands, none of them taken yet — so it
-- never lights an edge (issue #1076).
--
-- Pure over the task row the detail already holds, so a test can require this
-- module alone (`ui/tests/task_graph.test.luau`) and read the same trail the
-- graph paints, instead of comparing pixels.

local M = {}

-- `crossed`: `from .. "\0" .. to` for every move the history records;
-- `visited`: the stages it entered.
export type Trail = { crossed: { [string]: boolean }, visited: { [string]: boolean } }

function M.of(task: any): Trail
	local run = if type(task) == "table" then task.run else nil
	local history = if type(run) == "table" and type(run.history) == "table" then run.history else {}
	local crossed: { [string]: boolean } = {}
	local visited: { [string]: boolean } = {}
	for _, step in history do
		if type(step) == "table" then
			if type(step.from) == "string" and step.from ~= "" then
				visited[step.from] = true
				if type(step.to) == "string" and step.to ~= "" then
					crossed[step.from .. "\0" .. step.to] = true
				end
			end
			if type(step.to) == "string" and step.to ~= "" then
				visited[step.to] = true
			end
		end
	end
	return { crossed = crossed, visited = visited }
end

return M

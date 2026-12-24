--!strict
-- The trail a workflow run's history records: only the transitions it has
-- actually crossed, keyed `from .. "\0" .. to`. `run.nextStages` names the
-- moves offered from wherever the run stands now, not moves already taken,
-- so it never belongs here; the graph lights an edge only when this trail
-- holds it. Pure functions over the task row, so a test can require this
-- module alone without `ui`.

local M = {}

function M.active_edges(task: any): { [string]: boolean }
	local run = if type(task) == "table" then task.run else nil
	local history = if type(run) == "table" and type(run.history) == "table" then run.history else {}
	local crossed: { [string]: boolean } = {}
	for _, step in history do
		if
			type(step) == "table"
			and type(step.from) == "string"
			and step.from ~= ""
			and type(step.to) == "string"
			and step.to ~= ""
		then
			crossed[step.from .. "\0" .. step.to] = true
		end
	end
	return crossed
end

return M

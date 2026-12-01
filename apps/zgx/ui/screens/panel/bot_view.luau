--!strict
-- Which view a bot's pane shows (ADR 0016, issue #117): "ops" (the bot at
-- work), "settings" (its own settings, behind the gear), "archive" (every
-- thread it started, entered from the All threads row and left by its back
-- row — issue #164), or "task:<id>" — one unit of work's detail, opened by a
-- click on its chip over the composer or on its row in the pane's Tasks
-- section, and left by the same back arrow the settings view has.
--
-- Kept outside the pane, per conversation, so a reload, a template swapped in,
-- or the pane built again finds it where it was — and so the composer's chips
-- can turn the pane to a task without the pane being the one to ask.

local M = {}

local view = ui.state("panel_bot_info_view", {} :: { [string]: string })

M.OPS = "ops"
M.SETTINGS = "settings"
-- The pane's nested archive of every thread it started (issue #164): the same
-- list the panel's `bot_threads` tab draws, shown inside the pane rather than
-- as a dead-end view of its own.
M.ARCHIVE = "archive"

-- The view `chat`'s pane shows, "ops" until one is asked for.
function M.of(chat: string?): string
	if chat == nil or chat == "" then
		return M.OPS
	end
	return view:get()[chat] or M.OPS
end

function M.show(chat: string?, which: string)
	if chat == nil or chat == "" then
		return
	end
	view:set_key({ chat }, which)
end

-- The view one task's detail is shown as.
function M.task(id: string): string
	return `task:{id}`
end

-- The task a view names, nil for the pane's other views.
function M.task_id(which: string?): string?
	if which == nil then
		return nil
	end
	local id = which:match("^task:(.+)$")
	if id == nil or id == "" then
		return nil
	end
	return id
end

return M

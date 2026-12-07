--!strict
-- Where a bot's Dashboard stands (issue #425): the pane it shows at the
-- window's main side, kept outside the pane's view so the sidebar's row, a
-- link inside the Dashboard and a reload all read the same place.
--
-- The Dashboard is a route of its own (`/bot/:id`, screens/shell/route), so
-- "which pane" is the route's, not this module's. What this keeps is the
-- Dashboard's own state, per bot, that outlives a pane made again:
--
--   state.of(bot)             the Dashboard's view: "home", "settings",
--                             "archive", or "task:<id>"
--   state.show(bot, view)     turn it there
--   state.board               whether tasks show as a Kanban board (one
--                             choice for every bot, kept across launches)
--
-- The views are the pane's own words (`screens/panel/bot_view`), so a bot
-- turned to its settings in the Dashboard and then opened in the sidebar
-- finds the same view, and a reload of the scripts keeps it.

local M = {}

local view = ui.state("bot_dashboard_view", {} :: { [string]: string })

M.HOME = "home"
M.SETTINGS = "settings"
M.ARCHIVE = "archive"

function M.of(bot: string?): string
	if bot == nil or bot == "" then
		return M.HOME
	end
	return view:get()[bot] or M.HOME
end

function M.show(bot: string?, which: string)
	if bot == nil or bot == "" then
		return
	end
	view:set_key({ bot }, which)
end

-- The task a view names, nil for the Dashboard's other views.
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

function M.task(id: string): string
	return `task:{id}`
end

-- The tasks' shape: a Kanban board grouped by status, or the list (a card
-- like the rest of the Dashboard's). Kept for every bot, across launches.
M.board = ui.persist("bot_dashboard_board", false)

return M

-- Each browser tab's page title as its page reports it, by tab id (for the
-- strip and for a chat's `@` list of the tabs the panel holds). Kept apart
-- from the browser screen so the chat's completions read it without loading
-- the browser's views.

local M = {}

local titles = ui.state("panel_browser_titles", {} :: { [string]: string })

function M.of(id: string): string?
	local title = titles:get()[id]
	return if type(title) == "string" and title ~= "" then title else nil
end

function M.peek(id: string): string?
	local title = titles:peek()[id]
	return if type(title) == "string" and title ~= "" then title else nil
end

function M.set(id: string, title: string?)
	if title and title ~= "" then
		titles:set_key(id, title)
	else
		titles:set_key(id, nil)
	end
end

return M

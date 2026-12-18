-- The sidebar's Bots / Chats tabs around a reload: the tab chosen and the
-- chat selected are kept (as the shell keeps its states across a reload),
-- while the sidebar itself is built again when `test_tabs_generation` moves.
-- `test_tabs_tab` starts on Chats with a bot's chat selected, so the first
-- build checks a reload does not overwrite the saved tab.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local tab = ui.state("test_tabs_tab", "chats")
local selected = ui.state("test_tabs_selected", "bot-1")
local generation = ui.state("test_tabs_generation", 1)
local compact = ui.state("test_tabs_compact", true)
local collapsed = ui.state("test_tabs_collapsed", false)
local places = ui.state("test_tabs_places", { pinned = {}, sections = {} } :: any)
local organize = ui.state("test_tabs_organize", { "project" } :: any)

local bots = {
	{
		id = "ada",
		name = "Ada",
		handle = "ada",
		here = true,
		chats = {
			{ id = "bot-1", title = "Ada's conversation", status = "working", updated = 10 },
		},
	},
}

local projects = {
	{
		id = "atlas",
		name = "Atlas",
		hue = "violet",
		sessions = {
			{ id = "a1", title = "Fix the build", status = "working", time = "5m", device = "Mac" },
			{ id = "a2", title = "Write the docs", time = "1h", device = "Mac" },
		},
	},
}

return ui.column {
	w_full = true,
	h_full = true,
	ui.presence(function(): string
		return tostring(generation:get())
	end, function(): Node
		return ds.Sidebar {
			compact = compact,
			collapsed = collapsed,
			selected = selected,
			tab = tab,
			places = places,
			organize = organize,
			projects = projects :: any,
			bots = bots,
			on_bot_chat = function(c: any)
				selected:set(c.id)
			end,
			on_bot = function() end,
			here = "Mac",
		}
	end, { w_full = true, h_full = true, grow = 1, min_h = 0 }),
}

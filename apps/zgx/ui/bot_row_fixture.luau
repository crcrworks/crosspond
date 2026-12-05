-- A bot's row on its own (ds/bot_row), regular and compact, over a bot made
-- up here: what tests/bot_rows.rs reads its two shapes on. The shell's
-- sidebar shows the regular one; a compact row is the design system's own
-- (its name alone, one line). Neither says the bot's `@handle` (issue #349).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local BotRow = require("@ds/bot_row")

local sora = {
	id = "sora",
	name = "Sora",
	handle = "sora",
	here = true,
	conversation = "bot-sora",
	status = "working",
}

local function bot(): any
	return sora
end

local function click(): ()
end

-- (A component: the row keeps its hover as component state, as it does in
-- the sidebar's list.)
local Fixture = ui.component(function(): Node
	return ui.column {
		w = 300,
		gap = "$space.2",
		ui.column { id = "bot-row-full", w_full = true, BotRow.BotRow { bot = bot, on_click = click } },
		ui.column { id = "bot-row-compact", w_full = true, BotRow.BotRow { bot = bot, on_click = click, compact = true } },
	}
end)

return Fixture {}

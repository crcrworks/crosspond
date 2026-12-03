-- Text of one or two characters, in the language's own writing: a bot's row
-- (ds/bot_row, regular and compact) and a plain line, each at a width it
-- overflows, so every one is laid out truncated or clamped. What
-- tests/short_text.test.luau reads: none of it may panic (issue #272, "end
-- byte index 5 is out of bounds for string of length 3").
local ds = require("@ds")
ds.setup()
local BotRow = require("@ds/bot_row")

local names = { "あ", "あい", "漢", "…", "ツ" }

local function bot(name: string): any
	return {
		id = "short",
		name = name,
		handle = name,
		here = true,
		conversation = "short",
		status = "working",
	}
end

local function click(): ()
end

local Fixture = ui.component(function(): Node
	local rows = {}
	local lines = {}
	for _, name in names do
		local aimed = function(): any
			return bot(name)
		end
		table.insert(
			rows,
			ui.column {
				w = 44,
				ui.column { w_full = true, BotRow.BotRow { bot = aimed, on_click = click } },
				ui.column { w_full = true, BotRow.BotRow { bot = aimed, on_click = click, compact = true } },
			}
		)
		table.insert(
			lines,
			ui.column {
				w = 12,
				ui.text { name, truncate = true },
				ui.text { name, lines = 1 },
				ui.text { name, lines = 2, w = 6 },
				ui.text { "x" .. name .. "y", truncate = true, w = 8 },
			}
		)
	end
	return ui.column {
		id = "short-text",
		w = 320,
		ui.column(rows),
		ui.column(lines),
	}
end)

return Fixture {}

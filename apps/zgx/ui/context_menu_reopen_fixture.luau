-- A ContextMenu box beside a ds/menu_at source, for the second right-click
-- tests: one box menu open, then a click on a target with no box of its own.

local ContextMenu = require("@ds/context_menu")
local MenuAt = require("@ds/menu_at")

return ui.column {
	w_full = true,
	h_full = true,
	p = "$space.4",
	gap = "$space.4",
	MenuAt.Host {},
	ContextMenu {
		id = "probe-left",
		label = "Left actions",
		width = 140,
		items = function(): { ContextMenu.Entry }
			return {
				{ label = "Left item" },
			}
		end,
		ui.div {
			id = "probe-left-row",
			w = 140,
			h = 40,
			ui.text { "Left" },
		},
	},
	ui.div {
		id = "probe-menuat",
		w = 140,
		h = 40,
		context_menu = function(e: PointerEvent): { Node }?
			return MenuAt.show(e, {
				{ label = "MenuAt item" },
			})
		end,
		ui.text { "MenuAt" },
	},
}

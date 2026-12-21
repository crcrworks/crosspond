--!strict
-- The bot directory (issue #917): the sidebar's Bots entry lands here, not on
-- a tree of bots owning chats. Every live bot is a row with its face, name,
-- @handle, where it runs and how many rooms it is in; a row opens that bot's
-- home (`/bot/:id`).

local ds = require("@ds")
local control = require("@ds/control")
local Icon = require("@ds/icon")
local locale = require("@ds/locale")
local material = require("@ds/material")
local route = require("@app/screens/shell/route")
local sessions = require("@account/sessions")
local rooms = require("@account/rooms")

local PAD = "$space.3"
local GAP = "$space.2"

local function row(b: sessions.Bot): Node
	return ui.button {
		id = `bot-directory-row-{b.id}`,
		class = "bot-directory-row",
		w_full = true,
		h = 64,
		px = PAD,
		gap = "$space.2",
		items = "center",
		bg = "#00000000",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		cursor = "pointer",
		label = b.name,
		on_click = function()
			route.open_bot(b.id)
		end,
		ds.Avatar { seed = b.id, size = 34, label = b.name },
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			ui.text {
				b.name,
				w_full = true,
				truncate = true,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				function(): string
					local description = (b :: any).description
					if type(description) == "string" and description ~= "" then
						return description
					end
					local parts = { `@{b.handle}` }
					for _, d in sessions.devices:get() do
						if d.id == b.device then
							table.insert(parts, d.name)
						end
					end
					return table.concat(parts, " · ")
				end,
				w_full = true,
				truncate = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
		ui.row {
			shrink = 0,
			items = "center",
			gap = "$zeron.space.tight",
			ui.text {
				function(): string
					local n = #rooms.of_bot(b.id)
					return locale.s("bot_directory.rooms", { n = n })
				end,
				shrink = 0,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				tabular = true,
			},
			ui.div {
				color = "$text.tertiary",
				Icon { name = "alt-arrow-right", size = 12 },
			},
		},
	}
end

return function(): Node
	local listed = sessions.bots
	return ui.column {
		id = "bot-directory",
		class = "bot-directory",
		w_full = true,
		h_full = true,
		bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
		overflow = "hidden",
		ui.column {
			id = "bot-directory-head",
			w_full = true,
			shrink = 0,
			gap = "$zeron.space.hair",
			px = PAD,
			pt = "$space.3",
			pb = "$space.2",
			ui.text {
				locale.t("bot_directory.title"),
				text_size = "$font.size.xl",
				weight = "$font.weight.semibold",
				color = "$text.primary",
			},
			ui.text {
				locale.t("bot_directory.subtitle"),
				w_full = true,
				wrap = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
		ui.scroll {
			id = "bot-directory-body",
			w_full = true,
			grow = 1,
			min_h = 0,
			fade = { 8, 8 },
			fade_overflow = true,
			ui.column {
				w_full = true,
				gap = GAP,
				px = "$space.2",
				pb = "$space.4",
				ui.show(function(): boolean
					return #listed:get() == 0
				end, ds.EmptyState {
					icon = "bot",
					size = "sm",
					title = locale.t("bot_directory.empty"),
					body = locale.t("bot_directory.empty_body"),
				}),
				ui.each(listed, row, {
					key = function(b: sessions.Bot): string
						return b.id
					end,
					w_full = true,
					gap = "$zeron.list.gap",
				}),
			},
		},
	}
end

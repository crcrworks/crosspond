--!strict
-- A thread's pull request, compact: just its number, as a plain neutral
-- chip (ds/badge's Tag look: a quiet secondary fill, its ink lifting under
-- the pointer). It carries no state of its own — not the pull request's
-- state colour, and no checks indicator inside it: how the pull request
-- and its checks stand is said where there is room for it (the panel
-- home's row, the sidebar badge, the pull request viewer). A click opens
-- the pull request in the chat's panel, as the sidebar badge and the
-- panel row do.

local control = require("@ds/control")

return ui.component(function(props: { pr: () -> any, on_open: () -> (), words: any }): Node
	local hovered = ui.use_state(false)
	local function now(): any
		return props.pr()
	end
	local function label(): string
		local n = now()
		if not n then
			return ""
		end
		return props.words.s("chip.open", { number = n.number, title = n.title or "" })
	end
	return ui.show(function(): boolean
		return now() ~= nil
	end, ui.row {
		class = "github-pr-chip",
		relative = true,
		shrink = 0,
		-- (ds/badge's sm height: inside a thread chip's pill it keeps air
		-- above and below instead of crowding its borders, issue #884.)
		h = 16,
		min_w = 16,
		px = "$zeron.space.tight",
		items = "center",
		justify = "center",
		rounded = "$radius.sm",
		bg = function(): string
			return if hovered:get() then "$zeron.secondary.hover" else "$zeron.secondary.bg"
		end,
		color = function(): string
			return if hovered:get() then "$text.primary" else "$text.secondary"
		end,
		cursor = "pointer",
		role = "link",
		label = label,
		focus = control.ring,
		on_hover = function(inside: boolean)
			hovered:set(inside)
		end,
		on_click = props.on_open,
		ui.text {
			function(): string
				local n = now()
				return if n then `#{n.number}` else ""
			end,
			literal = true,
			shrink = 0,
			tabular = true,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
		},
	})
end)

--!strict
-- A thread's pull request, compact: its number in its state's colour with the
-- checks' state inside the chip at its end — a running ring while checks are
-- queued or running, a check or cross once they settle. A click opens the pull
-- request in the chat's panel, as the sidebar badge and the panel row do.

local Icon = require("@ds/icon")
local status = require("@ds/status")
local control = require("@ds/control")

local STATES: { [string]: boolean } = { open = true, merged = true, closed = true, draft = true }
-- GitHub's/engine's check words as the design system's checks badge names them.
local CHECKS: { [string]: string } = {
	pending = "running",
	passed = "passing",
	skipped = "passing",
	failed = "failing",
}
local CHECK_ICON: { [string]: any } = {
	running = "clock-circle",
	passing = "check-circle",
	failing = "close-circle",
}
local CHECK_WORD: { [string]: string } = {
	running = "panel_row.checks_said.running",
	passing = "panel_row.checks_said.passing",
	failing = "panel_row.checks_said.failing",
}

return ui.component(function(props: { pr: () -> any, on_open: () -> (), words: any }): Node
	local hovered = ui.use_state(false)
	local function now(): any
		return props.pr()
	end
	local function state(): string
		local s = now() and now().state
		return if type(s) == "string" and STATES[s] then s else "open"
	end
	local function check(): string?
		local ci = now() and now().ci
		return if type(ci) == "string" then CHECKS[ci] else nil
	end
	local function ci_key(): string
		local ci = now() and now().ci
		return if type(ci) == "string" then ci else ""
	end
	local function label(): string
		local n = now()
		if not n then
			return ""
		end
		local said = props.words.s("chip.open", { number = n.number, title = n.title or "" })
		local ck = check()
		if ck then
			said = `{said} · {props.words.s(CHECK_WORD[ck])}`
		end
		return said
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
		gap = "$zeron.space.hair",
		items = "center",
		justify = "center",
		rounded = "$radius.sm",
		color = function(): string
			return `$zeron.pr.{state()}`
		end,
		opacity = "$zeron.badge.ink",
		cursor = "pointer",
		role = "link",
		label = label,
		focus = control.ring,
		on_hover = function(inside: boolean)
			hovered:set(inside)
		end,
		on_click = props.on_open,
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			rounded = "$radius.sm",
			bg = function(): string
				return `$zeron.pr.{state()}`
			end,
			opacity = function(): string
				return if hovered:get() then "$zeron.badge.lit.wash" else "$zeron.badge.wash"
			end,
			pointer_events = "none",
		},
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
		ui.presence(ci_key, function(ci: string): Node
			local ck = CHECKS[ci]
			if not ck then
				return ui.div {}
			end
			if ck == "running" then
				return ui.div {
					class = "github-pr-chip-indicator github-pr-chip-running",
					w = 10,
					h = 10,
					shrink = 0,
					items = "center",
					justify = "center",
					status.Spinner { size = 10, ink = "$zeron.checks.running" },
				}
			end
			return ui.div {
				class = `github-pr-chip-indicator github-pr-chip-{ck}`,
				w = 10,
				h = 10,
				shrink = 0,
				items = "center",
				justify = "center",
				color = `$zeron.checks.{ck}`,
				Icon { name = CHECK_ICON[ck], size = 10 },
			}
		end, { shrink = 0 }),
	})
end)

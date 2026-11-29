--!strict
-- A bot's automations, as the right sidebar keeps them (ADR 0009, ADR 0017):
-- what the bot will wake itself for, when it fires next, what state it is in
-- (active, paused, held while the person is away, blocked by a restart) and
-- what its last run came to. A row pauses, resumes and deletes from here; the
-- same row is also on the card in the conversation, because they are one row in
-- the engine.
--
--   Automations { bot = fn, session = fn }
--
-- The rows are read again as the conversation moves (`account/automations`),
-- never on a timer.

local ds = require("@ds")
local badge = require("@ds/badge")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local AutomationStore = require("@account/automations")

local M = {}

local ROW = 56

local function state_kind(row: AutomationStore.Row): status.Kind
	if row.status == "paused" then
		return "waiting"
	elseif row.status == "held" then
		return "waiting"
	elseif row.status == "blocked" then
		return "failed"
	elseif row.lastStatus == "failed" then
		return "failed"
	elseif row.lastStatus == "completed" then
		return "done"
	end
	return "working"
end

local function state_word(row: AutomationStore.Row): string
	if row.status == "paused" then
		return locale.s("automations.paused")
	elseif row.status == "held" then
		return locale.s("automations.held")
	elseif row.status == "blocked" then
		return locale.s("automations.blocked")
	end
	return locale.s("automations.active")
end

local function tone(row: AutomationStore.Row): badge.Tone
	if row.status == "blocked" or row.lastStatus == "failed" then
		return "danger"
	elseif row.status == "held" or row.status == "paused" then
		return "warning"
	end
	return "neutral"
end

-- When it fires next ("in 2h", "in 3d"); a one-shot that has run has no next
-- slot and says what came of it instead.
local function when(row: AutomationStore.Row): string
	if row.next > 0 then
		local now = math.max(os.time(), 0)
		local ahead = math.max(0, row.next - now)
		return locale.s("automations.in", { age = status.ago(ahead) })
	end
	if row.lastStatus == "completed" then
		return locale.s("automations.ran")
	end
	return locale.s("automations.waiting")
end

export type Props = {
	bot: () -> string?,
	session: () -> string?,
}

function M.Automations(props: Props): Node
	local rows = ui.computed(function(): { AutomationStore.Row }
		return AutomationStore.of(props.bot())
	end)
	local function row(r: AutomationStore.Row): Node
		return ui.column {
			id = `automation-{r.id}`,
			class = "automation-row",
			w_full = true,
			px = "$space.2",
			py = "$space.1",
			gap = "$zeron.space.hair",
			rounded = "$radius.md",
			bg = "#00000000",
			hover = { bg = "$hover" },
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.div {
					y = 2,
					status.StatusIcon { kind = state_kind(r), size = 14 },
				},
				ui.text {
					function(): string
						return r.name
					end,
					grow = 1,
					min_w = 0,
					truncate = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				badge.Badge {
					function(): string
						return state_word(r)
					end,
					tone = tone(r),
					size = "sm",
					shape = "pill",
				},
			},
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.text {
					function(): string
						return r.trigger
					end,
					grow = 1,
					min_w = 0,
					truncate = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
				ui.text { "·", text_size = "$font.size.xs", color = "$text.tertiary" },
				ui.text {
					function(): string
						return when(r)
					end,
					truncate = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			},
			-- (The two things a person does from the list: pause or resume, and
			-- delete. Each is the row in the engine, not a copy of it.)
			ui.row {
				gap = "$space.1",
				items = "center",
				py = ui.raw(2, "the row's two buttons sit on its own hairline"),
				ui.button {
					id = `automation-{r.id}-pause`,
					rounded = "$radius.sm",
					px = "$space.2",
					py = ui.raw(1, "a compact row action beside the row's text"),
					bg = "#00000000",
					hover = { bg = "$hover" },
					focus = control.ring,
					cursor = "pointer",
					on_click = function()
						AutomationStore.pause(r, not r.paused)
					end,
					ui.row {
						items = "center",
						gap = "$zeron.space.tight",
						Icon { name = if r.paused then "action-play" else "stop", size = 12 },
						ui.text {
							function(): string
								return if r.paused
									then locale.s("automations.resume")
									else locale.s("automations.pause")
							end,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						},
					},
				},
				ui.button {
					id = `automation-{r.id}-delete`,
					rounded = "$radius.sm",
					px = "$space.2",
					py = ui.raw(1, "a compact row action beside the row's text"),
					bg = "#00000000",
					hover = { bg = "$hover" },
					focus = control.ring,
					cursor = "pointer",
					on_click = function()
						AutomationStore.delete(r)
					end,
					ui.row {
						items = "center",
						gap = "$zeron.space.tight",
						Icon { name = "trash-bin-minimalistic", size = 12 },
						ui.text {
							function(): string
								return locale.s("automations.delete")
							end,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						},
					},
				},
			},
		}
	end
	return ui.column {
		id = "panel-automations",
		w_full = true,
		gap = "$zeron.list.gap",
		py = "$space.1",
		ui.show(function(): boolean
			return #rows:get() == 0
		end, ds.EmptyState {
			icon = "clock-circle",
			size = "sm",
			fill = true,
			title = locale.t("automations.empty_title"),
			body = locale.t("automations.empty_body"),
		}),
		ui.each(rows, row, {
			key = function(r: AutomationStore.Row): string
				return r.id
			end,
			w_full = true,
			gap = "$zeron.list.gap",
		}),
	}
end

return M

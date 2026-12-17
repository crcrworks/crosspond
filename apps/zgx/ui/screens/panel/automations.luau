--!strict
-- A bot's automations, as the right sidebar keeps them (ADR 0009, ADR 0017):
-- what the bot will wake itself for, when it fires next, what state it is in
-- (active, paused, held while the person is away, blocked by a restart) and
-- what its last run came to. A row pauses, resumes and deletes from here; the
-- same row is also on the card in the conversation, because they are one row in
-- the engine.
--
-- A row also opens onto the rest of its definition (issue #250), read-only:
-- the prompt it is asked to do, the trigger in words, the moment it next
-- fires, the thread its work happens in, and what a slot it was not awake for
-- does. Everything that defines an automation is checkable here instead of
-- asking the bot; editing stays where it was.
--
--   Automations { bot = fn }
--
-- The rows are read again as the bot's own chats move (`account/automations`),
-- never on a timer; no chat is required — the pane reads them by the bot.

local ds = require("@ds")
local badge = require("@ds/badge")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local AutomationStore = require("@account/automations")

local M = {}

local ROW = 56

-- Which rows are open onto their detail, by row id. Kept for the pane, as the
-- settings groups are, so a row left open stays open as the list is read
-- again.
local unfurled = ui.state("panel_automations_open", {} :: { [string]: boolean })

local function open(row: AutomationStore.Row): boolean
	return unfurled:get()[row.id] == true
end

-- When it next fires, exactly and in short: "Dec 3, 2026 at 07:00 (in 2h)".
-- A row with no slot ahead (an event, or a one-shot that has run) says so
-- rather than showing a stale moment. A slot under a minute away (or overdue)
-- reads "due now" rather than the age's "in now".
local function next_word(row: AutomationStore.Row): string
	if row.next <= 0 then
		return locale.s("automations.detail.no_next")
	end
	local ahead = row.next - math.max(os.time(), 0)
	if ahead < 60 then
		return locale.s("automations.detail.next_due_now", { at = locale.exact(row.next) })
	end
	return locale.s("automations.detail.next_at", {
		at = locale.exact(row.next),
		age = status.ago(ahead),
	})
end

-- Where a run's work happens: a thread of its own, or the bot's conversation.
local function thread_word(row: AutomationStore.Row): string
	if row.thread == "main" then
		return locale.s("automations.detail.thread_main")
	end
	return locale.s("automations.detail.thread_child")
end

-- What a slot the engine was not awake for does.
local function missed_word(row: AutomationStore.Row): string
	if row.whenMissed == "catchUp" then
		return locale.s("automations.detail.missed_catch_up")
	end
	return locale.s("automations.detail.missed_skip")
end

-- What its last run came to, and when — or that it has not run yet.
local function last_word(row: AutomationStore.Row): string
	if row.lastStatus == nil or row.lastStatus == "" then
		return locale.s("automations.detail.no_runs")
	end
	local said = if row.lastStatus == "completed"
		then locale.s("automations.detail.run_ran")
		else locale.s("automations.detail.run_failed")
	if row.lastAt <= 0 then
		return said
	end
	local when = locale.s("automations.ago", { age = status.ago(math.max(0, os.time() - row.lastAt)) })
	return `{said} · {when}`
end

-- One fact of the detail: its name, then what it is, wrapped so a long prompt
-- crosses no edge of a narrow pane.
local function fact(id: string, label: string, value: string): Node
	return ui.row {
		id = id,
		w_full = true,
		gap = "$space.2",
		items = "start",
		ui.text {
			label,
			w = 58,
			shrink = 0,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
		ui.text {
			value,
			grow = 1,
			min_w = 0,
			wrap = true,
			text_size = "$font.size.xs",
			color = "$text.secondary",
		},
	}
end

-- A row opened: what it is asked to do, when, where, and what a missed slot
-- does — all read-only (a row is edited by asking the bot, as it is made).
local function detail(row: AutomationStore.Row): Node
	local prompt = row.prompt or ""
	return ui.column {
		id = `automation-{row.id}-detail`,
		class = "automation-detail",
		w_full = true,
		gap = "$zeron.space.hair",
		pt = "$space.1",
		pb = ui.raw(2, "the detail sits a little above the row's own actions"),
		fact(`automation-{row.id}-prompt`, locale.s("automations.detail.prompt"), if prompt ~= "" then prompt else locale.s("automations.detail.no_prompt")),
		fact(`automation-{row.id}-fires`, locale.s("automations.detail.fires"), row.trigger),
		fact(`automation-{row.id}-next`, locale.s("automations.detail.next"), next_word(row)),
		fact(`automation-{row.id}-last`, locale.s("automations.detail.last_run"), last_word(row)),
		fact(`automation-{row.id}-thread`, locale.s("automations.detail.thread"), thread_word(row)),
		fact(`automation-{row.id}-missed`, locale.s("automations.detail.missed"), missed_word(row)),
	}
end

-- What the row's headline says: the state the row itself is in (paused, held
-- while the person is away, blocked by a restart's settle, or active). What its
-- last run came to is never folded into this word — it is said on its own line
-- under the trigger, so a red glyph and the word "Active" never stand for two
-- different facts (issue #268).
local function state_kind(row: AutomationStore.Row): status.Kind
	if row.status == "paused" then
		return "waiting"
	elseif row.status == "held" then
		return "waiting"
	elseif row.status == "blocked" then
		return "failed"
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
	if row.status == "blocked" then
		return "danger"
	elseif row.status == "held" or row.status == "paused" then
		return "warning"
	end
	return "neutral"
end

-- What the row is in and why, in words under it, whenever the state or the last
-- run is not simply "active and nothing wrong": a failure says when, and a
-- blocked or held row says what is holding it. nil when there is nothing to
-- explain.
local function note(row: AutomationStore.Row): { text: string, tone: badge.Tone }?
	if row.status == "blocked" then
		return { text = locale.s("automations.blocked_why"), tone = "danger" }
	elseif row.status == "held" then
		return { text = locale.s("automations.held_why"), tone = "warning" }
	elseif row.lastStatus == "failed" and row.lastAt > 0 then
		local when = locale.s("automations.ago", { age = status.ago(math.max(0, os.time() - row.lastAt)) })
		return { text = locale.s("automations.last_failed", { when = when }), tone = "danger" }
	end
	return nil
end

-- A failed pause, resume or delete: what the engine refused, where the person
-- pressed it (issue #268: silence is not an answer).
local function problem(row: AutomationStore.Row): Node?
	local text = AutomationStore.problem(row)
	if text == nil then
		return nil
	end
	return ui.text {
		id = `automation-{row.id}-problem`,
		locale.s("automations.action_failed", { reason = text }),
		w_full = true,
		wrap = true,
		text_size = "$font.size.xs",
		color = "$zeron.status.failed",
	}
end

-- When it fires next ("in 2h", "in 3d", "due now"); a one-shot that has run
-- has no next slot and says what came of it instead.
local function when(row: AutomationStore.Row): string
	if row.next > 0 then
		local now = math.max(os.time(), 0)
		local ahead = row.next - now
		if ahead < 60 then
			return locale.s("automations.due_now")
		end
		return locale.s("automations.in", { age = status.ago(ahead) })
	end
	if row.lastStatus == "completed" then
		return locale.s("automations.ran")
	end
	return locale.s("automations.waiting")
end

export type Props = {
	bot: () -> string?,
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
			-- (The row's summary, and the way into its detail: one button, so a
			-- click anywhere on the name or the trigger opens the read-only
			-- definition under it. The two actions stay below it, never inside.)
			ui.button {
				id = `automation-{r.id}-toggle`,
				class = "automation-summary",
				w_full = true,
				direction = "column",
				gap = "$zeron.space.hair",
				bg = "#00000000",
				cursor = "pointer",
				focus = control.ring,
				expanded = function(): boolean
					return open(r)
				end,
				label = function(): string
					return locale.s(
						if open(r) then "automations.detail.collapse" else "automations.detail.expand",
						{ name = r.name }
					)
				end,
				on_click = function()
					unfurled:set_key({ r.id }, not open(r))
				end,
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
					ui.div {
						w = 12,
						shrink = 0,
						items = "center",
						color = "$text.tertiary",
						Icon {
							name = function(): Icon.Name
								return if open(r) then "alt-arrow-down" else "alt-arrow-right"
							end,
							size = 11,
						},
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
			},
			ui.show(function(): boolean
				return note(r) ~= nil
			end, ui.text {
				id = `automation-{r.id}-note`,
				function(): string
					local n = note(r)
					return if n then n.text else ""
				end,
				w_full = true,
				wrap = true,
				px = "$space.2",
				text_size = "$font.size.xs",
				color = function(): string
					local n = note(r)
					if n and n.tone == "danger" then
						return "$zeron.status.failed"
					end
					return "$text.secondary"
				end,
			}),
			ui.show(function(): boolean
				return open(r)
			end, detail(r)),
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
						Icon { name = if r.paused then "action-play" else "pause", size = 12 },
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
			ui.show(function(): boolean
				return AutomationStore.problem(r) ~= nil
			end, function(): Node
				return problem(r) or ui.row {}
			end),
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

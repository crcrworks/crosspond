-- An automation, said in the conversation it was made from (issue #31,
-- `MessagePart::Automation`): what fires when, for which bot, and — when the
-- person has acted on it — that it is paused or has run.
--
-- Not a bubble: nobody in this conversation wrote it, so the row is a quiet
-- bordered card of its own (an icon, the name, the trigger in words) with the
-- two things the person does from here: pause/resume and delete. Both act on
-- the engine's row (the card carries its id), so the card in the conversation
-- and the row in the right sidebar are one thing, never two copies.
--
-- `AutomationCard { m }`, where `m` is the transcript row this draws (`role =
-- "automation"`, `m.automation = { id, bot, name, trigger, card }`, and
-- `m.bot` the bot it wakes).

local Icon = require("@self/icon")
local locale = require("@self/locale")
local control = require("@self/control")
local AutomationStore = require("@account/automations")

export type Automation = {
	id: string?,
	bot: string?,
	name: string?,
	trigger: string?,
	card: string?,
}

export type Message = {
	id: string,
	text: string,
	automation: Automation?,
	bot_name: string?,
}

return ui.component(function(props: { m: Message, now: (() -> Message)?, time: (() -> string?)?, hovered: (() -> boolean)? }): Node
	-- (The live row when the transcript keeps it as state: the card follows a
	-- pause, delete or run the engine patches onto its part in place.)
	local function message(): Message
		local live = if props.now then props.now() else nil
		return live or props.m
	end
	local function time(): string?
		if not props.time then
			return nil
		end
		local at = props.time()
		return if at and at ~= "" then at else nil
	end
	local function row(): Automation
		return message().automation or {}
	end
	local function bot(): string
		local name = message().bot_name
		return if name and name ~= "" then name else "your bot"
	end
	-- Whether the card is the one made, one the person paused, or a one-shot's
	-- "it ran".
	local function state(): string
		return row().card or "automation"
	end
	local function paused(): boolean
		return state() == "paused"
	end
	-- The row a store call acts on (`AutomationStore.pause`/`delete`), and the
	-- one its last failure is read from.
	local function actionable_row()
		local r = row()
		return {
			id = r.id or "",
			bot = r.bot or "",
			name = r.name or "",
			trigger = r.trigger or "",
			paused = state() == "paused",
		}
	end
	-- The two things the person does from here, on the row the card carries
	-- (its id). A one-shot that ran offers neither: there is no row left to
	-- pause or delete.
	local function actions(): Node
		local id = row().id or ""
		local function actionable(): any
			return actionable_row()
		end
		return ui.row {
			w_full = true,
			gap = "$space.1",
			items = "center",
			ui.button {
				id = `automation-card-{id}-pause`,
				rounded = "$radius.sm",
				px = "$space.2",
				py = ui.raw(1, "a compact card action beside the card's text"),
				bg = "#00000000",
				color = "$text.secondary",
				hover = { bg = "$hover", color = "$text.primary" },
				focus = control.ring,
				cursor = "pointer",
				on_click = function()
					AutomationStore.pause(actionable(), not paused())
				end,
				ui.row {
					items = "center",
					gap = "$zeron.space.tight",
					Icon {
						name = function(): Icon.Name
							return if paused() then "action-play" else "pause"
						end,
						size = 12,
					},
					ui.text {
						function(): string
							return if paused()
								then locale.s("automations.resume")
								else locale.s("automations.pause")
						end,
						text_size = "$font.size.xs",
						color = "$text.secondary",
					},
				},
			},
			ui.button {
				id = `automation-card-{id}-delete`,
				rounded = "$radius.sm",
				px = "$space.2",
				py = ui.raw(1, "a compact card action beside the card's text"),
				bg = "#00000000",
				color = "$text.secondary",
				hover = { bg = "$hover", color = "$text.primary" },
				focus = control.ring,
				cursor = "pointer",
				on_click = function()
					AutomationStore.delete(actionable())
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
		}
	end
	return ui.column {
		role = "article",
		label = locale.t("automations.card.label", {
			name = if (row().name or "") ~= "" then row().name else "an automation",
		}),
		hook = "chat.message.automation",
		class = "message message-automation",
		provide = { message = props.m.id },
		w_full = true,
		items = "start",
		gap = "$space.2",
		px = "$space.4",
		py = "$space.3",
		rounded = "$radius.lg",
		bg = "$surface.base",
		border = 1,
		border_color = "$border.subtle",
		ui.row {
			w_full = true,
			min_w = 0,
			selectable = false,
			items = "center",
			gap = "$space.2",
			Icon { name = "clock-circle", size = 16 },
			ui.text {
				function(): string
					return row().name or "automation"
				end,
				literal = true,
				grow = 1,
				min_w = 0,
				truncate = true,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.show(function(): boolean
				return time() ~= nil and (props.hovered == nil or props.hovered())
			end, ui.text {
				function(): string
					return time() or ""
				end,
				literal = true,
				shrink = 0,
				text_size = "$font.size.xs",
				color = "$text.secondary",
				opacity = ui.raw(0.55, "Crosspond's timestamp: the muted ink at 55%"),
			}),
			ui.text {
				function(): string
					local state = state()
					if state == "paused" then
						return locale.s("automations.paused")
					elseif state == "ran" then
						return locale.s("automations.ran")
					elseif state == "deleted" then
						return locale.s("automations.deleted")
					end
					return locale.s("automations.active")
				end,
				shrink = 0,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
			ui.row { class = "message-actions", hook = "chat.message.actions", gap = "$space.2", items = "center", selectable = false },
		},
		-- What fires when, in the trigger's own words, and who it wakes.
		ui.text {
			function(): string
				local trigger = row().trigger or ""
				local wakes = locale.s("automations.card.wakes", { bot = bot() })
				return if trigger == "" then wakes else `{trigger} · {wakes}`
			end,
			literal = true,
			w_full = true,
			wrap = true,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
		ui.show(function(): boolean
			local state = state()
			return state ~= "ran" and state ~= "deleted" and (row().id or "") ~= ""
		end, actions()),
		-- (A pause or a delete the engine refused says so here, where it was
		-- pressed — a card that answered with nothing is the bug of issue #268.)
		ui.show(function(): boolean
			return AutomationStore.problem(actionable_row()) ~= nil
		end, ui.text {
			id = `automation-card-{(row().id or "")}-problem`,
			function(): string
				local text = AutomationStore.problem(actionable_row())
				return if text then locale.s("automations.action_failed", { reason = text }) else ""
			end,
			w_full = true,
			wrap = true,
			text_size = "$font.size.xs",
			color = "$zeron.status.failed",
		}),
	}
end)

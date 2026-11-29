-- An automation, said in the conversation it was made from (issue #31,
-- `MessagePart::Automation`): what fires when, for which bot, and — when the
-- person has acted on it — that it is paused or has run.
--
-- Not a bubble: nobody in this conversation wrote it, so the row is set like an
-- automation's own line (an icon, the name, the trigger in words) with the two
-- things the person does from here: pause/resume and delete. Both act on the
-- engine's row (the card carries its id), so the card in the conversation and
-- the row in the right sidebar are one thing, never two copies.
--
-- `AutomationCard { m }`, where `m` is the transcript row this draws (`role =
-- "automation"`, `m.automation = { id, bot, name, trigger, card }`, and
-- `m.bot` the bot it wakes).

local Icon = require("@self/icon")
local locale = require("@self/locale")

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

return ui.component(function(props: { m: Message }): Node
	local function row(): Automation
		return props.m.automation or {}
	end
	local function bot(): string
		local name = props.m.bot_name
		return if name and name ~= "" then name else "your bot"
	end
	-- Whether the card is the one made, one the person paused, or a one-shot's
	-- "it ran".
	local function state(): string
		return row().card or "automation"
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
		gap = "$space.2",
		py = "$space.2",
		ui.row {
			selectable = false,
			items = "center",
			gap = "$space.2",
			Icon { name = "clock", size = 16 },
			ui.text {
				function(): string
					return row().name or "automation"
				end,
				literal = true,
				truncate = true,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				function(): string
					if state() == "paused" then
						return locale.s("automations.paused")
					elseif state() == "ran" then
						return locale.s("automations.ran")
					end
					return locale.s("automations.active")
				end,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
		-- What fires when, in the trigger's own words.
		ui.text {
			function(): string
				return row().trigger or ""
			end,
			literal = true,
			w_full = true,
			wrap = true,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
	}
end)

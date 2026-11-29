--!strict
-- A bot's row in the sidebar: who it is, how it stands, and how full its
-- conversation's context is. The bots sit at the top of the sidebar, above
-- the person's sessions (ADR 0009): one row each, drawn as a session's row
-- is — its avatar placeholder in the leading slot, its name, its corner —
-- with its state badge and, when the engine reports one, the context ring
-- standing where a session's time stands.
--
-- One line tall, as an activity row is (issue #22): its `@handle` rides
-- beside its name rather than under it, and its content sits across the
-- row's middle rather than at its top.
--
--   BotRow { bot = fn, selected = fn?, on_click = fn?, compact = bool? }
--
-- `bot`: `{ id, name, handle, conversation?, device?, here?, status?,
-- context?, subagents? }`. `status` is the conversation's own state as the
-- sidebar already knows it ("working", "waiting", "input", "approval", "failed",
-- "done": the engine's own reading, never a clock of this row's), `context`
-- is `{ tokens, window }` once that conversation's host has reported one, and
-- `subagents` is how many threads of its conversation run now (its subagents
-- and its working side chats, the count an activity row's pill carries:
-- issue #24). A bot with no conversation, or one on a device that is not
-- here, shows what it knows and nothing more.

local Avatar = require("@self/avatar")
local badge = require("@self/badge")
local FadeText = require("@self/fade_text")
local Icon = require("@self/icon")
local SessionRow = require("@self/session_row")
local context_usage = require("@self/context_usage")
local locale = require("@self/locale")
local status = require("@self/status")

local M = {}

export type Bot = {
	id: string,
	name: string,
	handle: string,
	conversation: string?,
	device: string?,
	here: boolean?,
	status: status.Kind?,
	context: { tokens: number?, window: number? }?,
	-- (Its conversation's threads running now: its subagents and its working
	-- side chats. Its row's pill says so, as an activity row's does.)
	subagents: number?,
}

export type Props = {
	bot: () -> Bot,
	selected: (() -> boolean)?,
	on_click: (() -> ())?,
	compact: boolean?,
}

-- A state's tone: what needs the person first, an agent at work after it.
local function tone(kind: string): badge.Tone
	if kind == "failed" then
		return "danger"
	elseif kind == "input" or kind == "approval" then
		return "warning"
	elseif kind == "working" or kind == "waiting" then
		return "accent"
	elseif kind == "done" then
		return "success"
	end
	return "neutral"
end

-- The badge of the state it is in, none while it is idle. (Built again as
-- the kind moves: a badge's tone is fixed as it is made.)
local function state_badge(bot: () -> Bot): Node
	return ui.presence(function(): string
		return bot().status or "idle"
	end, function(kind: string): Node
		if kind == "idle" then
			return ui.div { w = 0, h = 0 }
		end
		return badge.Badge {
			function(): string
				return locale.s(`ds.status.{bot().status or kind}`)
			end,
			tone = tone(kind),
			size = "sm",
			shape = "pill",
		}
	end)
end

-- What stands in its corner: the context ring while the conversation has
-- reported one (a number the session row already carries, so it costs no
-- call of its own), else the state's glyph.
local function corner(bot: () -> Bot): Node
	local function corner_build(kind: string): Node
		if kind == "context" then
			return ui.row {
				h = SessionRow.SLOT,
				px = "$zeron.space.tight",
				items = "center",
				label = locale.t("ds.bot_row.context"),
				tooltip = context_usage.Card { usage = function(): context_usage.Usage?
					return bot().context
				end },
				context_usage.Ring { fraction = function(): number
					return context_usage.fraction(bot().context) or 0
				end },
			}
		elseif kind == "state" then
			local now = bot().status or "working"
			return ui.row { h = SessionRow.SLOT, items = "center", status.StatusIcon { kind = now, size = 14 } }
		end
		return ui.div { w = 0, h = SessionRow.SLOT }
	end
	return ui.presence(function(): string
		local b = bot()
		if b.context and context_usage.fraction(b.context) then
			return "context"
		elseif b.status == nil then
			return "none"
		end
		return "state"
	end, corner_build)
end

-- Its avatar: the placeholder every bot starts with, a wash drawn from its
-- id as a person's is.
function M.avatar(id: string, name: string, size: number?): Node
	return Avatar { seed = id, size = size or 22, label = name }
end

function M.BotRow(props: Props): Node
	local bot = props.bot
	local compact = props.compact == true
	local function name(): string
		return bot().name
	end
	local function strong(): boolean
		return props.selected ~= nil and props.selected()
	end
	local words = ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$zeron.space.tight",
			ui.div { grow = 1, min_w = 0, SessionRow.label(name, strong) },
			if compact
				then nil
				-- (Its handle beside its name rather than under it: the
				-- second line was mostly the name again, lowercased, and
				-- cost the row a whole line of height.)
				else FadeText {
					function(): string
						return `@{bot().handle}`
					end,
					shrink = 1,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			-- (Where it runs, when it isn't here: the row says so rather
			-- than offering a conversation it cannot open.)
			if compact
				then nil
				else ui.show(function(): boolean
					return bot().here == false
				end, Icon { name = "monitor", size = 12, color = "$text.tertiary" }),
			if compact then nil else state_badge(bot),
			-- (How many of its conversation's threads run now, where an
			-- activity row's pill stands: what a bot's row could not say
			-- while its conversation was the only row carrying it, issue
			-- #24.)
			SessionRow.subagents(function(): number
				return bot().subagents or 0
			end),
			corner(bot),
		},
	}
	return SessionRow.Frame {
		name = name,
		leads = function(): boolean
			return true
		end,
		lead = M.avatar(bot().id, bot().name),
		words = words,
		-- (One line, as an activity row: the handle rides beside the name
		-- instead of under it, so the row no longer needs a second line.)
		h = function(): number
			return SessionRow.SLOT
		end,
		-- (Across the row's middle, not hugging its top: what the row holds
		-- is no taller than its leading slot.)
		center = true,
		selected = props.selected,
		on_click = props.on_click,
		class = "bot-row",
	}
end

return M

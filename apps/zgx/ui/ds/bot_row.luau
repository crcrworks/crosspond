--!strict
-- A bot's row in the sidebar: who it is, how it stands, and how many of
-- its threads run. The bots sit at the top of the sidebar, above the
-- person's sessions (ADR 0009): one row each, drawn as a session's row
-- is — its avatar placeholder in the leading slot, its name, its corner —
-- with its state badge, how many of its messages wait unread, and the ring
-- of its running threads.
--
-- One line tall, as an activity row is (issue #22): its `@handle` rides
-- beside its name rather than under it, and its content sits across the
-- row's middle rather than at its top.
--
-- Its name and its handle are one unit (issue #104): the handle sits
-- directly after the name, with the row's small gap and nothing else, and
-- only then does the row's free width open toward the trailing indicators
-- (where it runs, its state, its running threads, its corner). The unit
-- gives up its width before they do — the name fades as it overflows, then
-- the handle is clipped rather than laid under them — so nothing trailing
-- ever moves the handle away from the name or draws over it.
--
--   BotRow { bot = fn, selected = fn?, on_click = fn?, compact = bool? }
--
-- `bot`: `{ id, name, handle, conversation?, device?, here?, status?,
-- unread?, subagents? }`. `status` is the conversation's own state as the
-- sidebar already knows it ("working", "waiting", "input", "approval",
-- "failed", "done": the engine's own reading, never a clock of this row's),
-- `unread` is how many of its conversation's messages the person has not
-- read, and `subagents` is how many threads of its conversation run now (its
-- subagents and its working side chats, the count an activity row's ring
-- carries: issue #24). A bot with no conversation, or one on a device that
-- is not here, shows what it knows and nothing more.

local Avatar = require("@self/avatar")
local badge = require("@self/badge")
local FadeText = require("@self/fade_text")
local Icon = require("@self/icon")
local SessionRow = require("@self/session_row")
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
	-- (How many of its conversation's messages the person has not read: the
	-- numeral its row says beside its state.)
	unread: number?,
	-- (Its conversation's threads running now: its subagents and its working
	-- side chats. Its row's ring says so, as an activity row's does.)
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

-- What stands in its corner: the state's glyph, and nothing while it has
-- no state. The glyph follows the state in place (the kind is read when it
-- is drawn, not fixed as the corner is built: a row built while working
-- showed the ring forever, issue #161). Not its context: the ring read as
-- noise in a row already dense with the bot's name, handle, state and
-- running threads (issue #59), so the bot's context shows only where context
-- has a surface of its own.
local function corner(bot: () -> Bot): Node
	local function corner_build(kind: string): Node
		if kind == "state" then
			return ui.row { h = SessionRow.SLOT, items = "center", status.StatusIcon {
				kind = function(): status.Kind
					return bot().status or "working"
				end,
				size = 14,
			} }
		end
		return ui.div { w = 0, h = SessionRow.SLOT }
	end
	return ui.presence(function(): string
		if bot().status == nil then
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
			-- (Its identity, as one unit: its name and, directly beside it,
			-- its handle (issue #104). It is what gives way as the row
			-- narrows — its name fades first, then the handle is clipped at
			-- this box's edge — and what the trailing indicators never
			-- touch: the row's free width opens after it, in the spacer
			-- below, not between the name and the handle.)
			ui.row {
				shrink = 1,
				min_w = 0,
				overflow = "hidden",
				items = "center",
				gap = "$zeron.space.tight",
				-- (Its name, faded where it is cut: the width it can take is
				-- what the handle leaves, and no more.)
				SessionRow.label(name, strong),
				if compact
					then nil
					-- (Its handle beside its name rather than under it: the
					-- second line was mostly the name again, lowercased, and
					-- cost the row a whole line of height. It keeps its own
					-- width: the name is what fades.)
					else FadeText {
						function(): string
							return `@{bot().handle}`
						end,
						shrink = 0,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
			},
			-- (The row's free width, between the identity and what trails
			-- it: the state badge and the running threads keep the row's
			-- far edge, so where they are never moves the handle.)
			ui.div { grow = 1, min_w = 0 },
			-- (What trails its identity, held at its own width: the row
			-- narrows the name and the handle before it takes any of
			-- these, so none of them is drawn over the words.)
			ui.row {
				shrink = 0,
				items = "center",
				gap = "$zeron.space.tight",
				-- (Where it runs, when it isn't here: the row says so rather
				-- than offering a conversation it cannot open.)
				if compact
					then nil
					else ui.show(function(): boolean
						return bot().here == false
					end, Icon { name = "monitor", size = 12, color = "$text.tertiary" }),
				if compact then nil else state_badge(bot),
				-- (How many of its conversation's messages wait unread: the
				-- engine counts them for every device, and reading the chat
				-- anywhere clears them.)
				SessionRow.unread(function(): number
					return bot().unread or 0
				end),
				-- (How many of its conversation's threads run now, where an
				-- activity row's ring stands: what a bot's row could not say
				-- while its conversation was the only row carrying it, issue
				-- #24.)
				SessionRow.subagents(function(): number
					return bot().subagents or 0
				end),
				corner(bot),
			},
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

--!strict
-- A conversation's running children, as a strip above its composer
-- (ADR 0009): one chip per open bot child thread, its title and how it
-- stands. Folded (the default) the chips are one line; opened, the strip
-- shows what each thread is about — the head of its brief, one line each,
-- never its transcript, which is a click away: a chip opens the child's
-- chat.
--
--   ChildStrip {
--     chat = fn, opening = fn(child id, title),
--     folds = State<boolean>?,      -- kept by the caller (the chat page)
--   }
--
-- Only what is still open shows: a thread whose turn settled leaves the
-- strip the moment it does (its result has already gone back into this
-- conversation, ADR 0006), and the right sidebar's archived threads are
-- where the history is. Nothing here asks the engine on a timer: the
-- threads are read again as this conversation's own rows move
-- (`account/bot_threads`).

local badge = require("@ds/badge")
local control = require("@ds/control")
local Icon = require("@ds/icon")
local locale = require("@ds/locale")
local motion = require("@ds/motion")
local status = require("@ds/status")
local BotThreads = require("@account/bot_threads")

local M = {}

-- The chip's height: the composer dock's footer line, where the chips under
-- the pill stand (screens/chat/dock `FOOTER`), so the strip reads as one
-- more line of it.
local CHIP_H = 24
local CHIP_RADIUS = "$radius.md"
local GAP = "$zeron.space.tight"

-- A thread's state, in the sidebar's words where it has them.
local function state_kind(t: BotThreads.Thread): status.Kind
	if t.status == "running" then
		return "working"
	elseif t.status == "awaitingInput" then
		return "input"
	elseif t.status == "failed" then
		return "failed"
	elseif t.status == "completed" then
		return "done"
	end
	return "waiting"
end

local function state_word(t: BotThreads.Thread): string
	if t.status == "running" then
		return locale.s("ds.status.working")
	elseif t.status == "awaitingInput" then
		return locale.s("ds.status.input_long")
	elseif t.status == "failed" then
		return locale.s("ds.status.failed")
	end
	return locale.s("chat.child_strip.queued")
end

-- A thread's brief as one line: its first sentence's worth, so a short
-- brief stands whole and a long one says what it is about.
local function gist(brief: string): string
	local line = (string.gsub(brief, "%s+", " "))
	if #line > 110 then
		line = string.sub(line, 1, 110) .. "…"
	end
	return line
end

-- One chip: how it stands, its title, and — opened — what it is about.
local function chip(t: BotThreads.Thread, folded: () -> boolean, open: () -> ()): Node
	local tone: badge.Tone = if t.status == "failed" then "danger" elseif t.status == "awaitingInput" then "warning" else "neutral"
	return ui.button {
		id = `child-chip-{t.id}`,
		class = "child-strip-chip",
		h = if folded() then CHIP_H else nil,
		py = if folded() then nil else "$space.1",
		pl = "$space.1",
		pr = "$space.2",
		gap = GAP,
		items = "start",
		rounded = CHIP_RADIUS,
		-- (No fill at rest: the row is words over the conversation, as the
		-- chips under the pill are, and takes its wash only under the pointer.)
		bg = "#00000000",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		border = true,
		focus = control.ring,
		cursor = "pointer",
		label = function(): string
			return locale.s("chat.child_strip.open", { title = t.title })
		end,
		on_click = open,
		ui.row {
			w_full = true,
			items = "center",
			gap = GAP,
			status.StatusIcon { kind = state_kind(t), size = 12 },
			ui.text {
				function(): string
					return t.title
				end,
				grow = 1,
				min_w = 0,
				shrink = 0,
				text_size = "$font.size.xs",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.show(function(): boolean
				return folded()
			end, badge.Badge { function(): string
				return state_word(t)
			end, tone = tone, size = "sm", shape = "pill" }),
		},
		ui.show(function(): boolean
			return not folded()
		end, ui.text {
			function(): string
				return gist(t.brief)
			end,
			w_full = true,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
			wrap = true,
		}),
	}
end

-- How many threads `chat` has open right now (the strip shows only then).
function M.open(chat: string?): { BotThreads.Thread }
	return BotThreads.active(chat)
end

export type Props = {
	chat: () -> string?,
	opening: (child: string, title: string) -> (),
	folds: State<boolean>?,
	-- Its own height as it lays out (the page keeps the transcript clear of
	-- it: the dock's foot moves up by it).
	height: State<number>?,
}

function M.ChildStrip(props: Props): Node
	local folds = props.folds or ui.use_state(false)
	local function folded(): boolean
		return not folds:get()
	end
	-- (Read through a computed: the list follows the store in place.)
	local threads = ui.computed(function(): { BotThreads.Thread }
		return BotThreads.active(props.chat())
	end)
	local function count(): number
		return #threads:get()
	end
	-- (None open: no strip at all — no line, no room taken above the pill.)
	return ui.show(function(): boolean
		return count() > 0
	end, ui.column {
		id = "chat-child-strip",
		w_full = true,
		gap = GAP,
		shrink = 0,
		pb = GAP,
		pointer_events = "auto",
		-- (Its own height as it lays out: the page keeps the conversation
		-- clear of it by it, the dock's foot moving up by as much.)
		on_resize = if props.height
			then function(size: { w: number, h: number })
				local told = props.height :: State<number>
				if math.abs(told:peek() - size.h) > 0.01 then
					told:set(size.h)
				end
			end
			else nil,
		ui.row {
			id = "chat-child-strip-bar",
			w_full = true,
			items = "center",
			gap = GAP,
			ui.button {
				id = "chat-child-strip-fold",
				h = CHIP_H,
				px = "$space.1",
				gap = GAP,
				items = "center",
				rounded = CHIP_RADIUS,
				bg = "#00000000",
				hover = { bg = "$hover" },
				focus = control.ring,
				cursor = "pointer",
				label = function(): string
					return locale.s(if folded() then "chat.child_strip.open_all" else "chat.child_strip.fold", { n = count() })
				end,
				on_click = function()
					folds:set(folded())
				end,
				Icon { name = if folded() then "arrow-right" else "arrow-down", size = 12, color = "$text.tertiary" },
				ui.text {
					function(): string
						return locale.s("chat.child_strip.threads", { n = count() })
					end,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
			},
		},
		-- (A chip each, keyed by the thread: one settling goes, the rest keep
		-- their own nodes as they move.)
		ui.each(threads, function(t: BotThreads.Thread): Node
			return chip(t, folded, function()
				props.opening(t.chat, t.title)
			end)
		end, {
			key = function(t: BotThreads.Thread): string
				return t.id
			end,
			animate = motion.layout({ duration = 200, ease = "out(3)" }),
			w_full = true,
			gap = GAP,
		}),
	})
end

return M

--!strict
-- The threads a bot's turn started (issue #234, #256): a chip each, at the
-- foot of the bot's own message — the one whose turn handed the work out,
-- never the prompt it answered — that names the thread, says how it stands in
-- ds/status's language, and opens its child chat.
--
-- A chip stays once its thread settles (completed, failed, cancelled): it is
-- the transcript's record of what was handed out, not a running indicator —
-- the composer's tray and the sidebar's archive are the running views. A
-- thread whose spawning turn has no reply in the transcript (a bot's message
-- the page doesn't hold) has no chip; only the turns `threads_of` answers for
-- are drawn.
--
-- `ThreadChips { threads = fn, open = fn(chat, title) }`: `threads` answers a
-- turn's chips as the store (`account/bot_threads`) has them now, so a thread
-- starting, asking or settling moves its chip in place. Working is the ring's
-- own word (as the pane's rows and the task strip read it); every other state
-- says its word beside the name.

local control = require("@self/control")
local locale = require("@self/locale")
local status = require("@self/status")
local subbots = require("@account/subbots")
local sessions = require("@account/sessions")

local M = {}

export type Chip = {
	id: string,
	chat: string,
	title: string,
	brief: string?,
	status: string,
	bot: string?,
	subbot: string?,
}

-- The thread's state as ds/status draws a chat's: working while it works,
-- input while it asks, done/failed once settled, waiting while queued or
-- stopped. A status this build does not know (or an empty one) has no state to
-- draw: it is not `Queued` — that word would claim a thread the engine never
-- said was waiting (issue #408).
local function kind(t: Chip): status.Kind?
	if t.status == "running" then
		return "working"
	elseif t.status == "awaitingInput" then
		return "input"
	elseif t.status == "failed" then
		return "failed"
	elseif t.status == "completed" then
		return "done"
	elseif t.status == "cancelled" then
		return "waiting"
	elseif t.status == "queued" then
		return "queued"
	end
	return nil
end

-- The state's words, where the glyph isn't enough (the pane's rows' words).
-- An unknown status says nothing rather than borrowing `Queued`'s word.
local function word(t: Chip): string?
	if t.status == "running" then
		return nil
	elseif t.status == "awaitingInput" then
		return locale.s("ds.status.input_long")
	elseif t.status == "failed" then
		return locale.s("ds.status.failed")
	elseif t.status == "completed" then
		return locale.s("ds.status.done")
	elseif t.status == "cancelled" then
		return locale.s("chat.child_strip.cancelled")
	elseif t.status == "queued" then
		return locale.s("chat.child_strip.queued")
	end
	return nil
end

-- The identity the chip names (issue #717): the subbot the thread runs as,
-- or its parent bot when it names no subbot (issue #639). Empty before a bot
-- or subbot is known (the text then draws nothing).
local function bot_name(t: Chip): string
	local said = sessions.chat_speaker(t.bot, t.subbot)
	return sessions.speaker_name(said, "")
end

-- What it is called: its title, the brief's first line when the row has none,
-- else a plain name (a chip never reads as nothing).
local function title(t: Chip): string
	if t.title ~= "" then
		return t.title
	end
	local first = string.match(t.brief or "", "^%s*(.-)%s*[\r\n]")
	if first ~= nil and first ~= "" then
		return first
	end
	return locale.s("ds.task_chip.a_thread")
end

local function chip(t: Chip, live: () -> Chip, open: ((chat: string, title: string) -> ())?): Node
	local function now(): Chip
		return live()
	end
	return ui.button {
		id = `thread-chip-{t.id}`,
		class = "message-thread-chip",
		provide = { thread = t.chat },
		h = 24,
		px = ui.raw(8, "a chip's inside air"),
		gap = ui.raw(6, "its glyph's air from its name"),
		items = "center",
		min_w = 0,
		max_w = 300,
		rounded = "$radius.full",
		bg = "#00000000",
		border = 1,
		border_color = "$border",
		hover = { bg = "$zeron.secondary.hover", border_color = "$border.strong" },
		active = { bg = "$zeron.secondary.active" },
		focus = control.ring,
		cursor = "pointer",
		selectable = false,
		-- (The name it opens, as the archive's rows say it.)
		label = function(): string
			return locale.s("ds.thread_chip.open", { title = title(now()) })
		end,
		on_click = function()
			if open then
				local at = now()
				open(at.chat, title(at))
			end
		end,
		-- (Its state alone: working is the ring, and moves as the thread does. A
		-- status this build does not know draws no state at all.)
		ui.show(function(): boolean
			return kind(now()) ~= nil
		end, status.StatusIcon {
			kind = function(): status.Kind
				return kind(now()) or "waiting"
			end,
			size = 13,
		}),
		ui.text {
			function(): string
				return title(now())
			end,
			literal = true,
			truncate = true,
			min_w = 0,
			grow = 1,
			shrink = 1,
			text_size = "$font.size.sm",
			weight = "$font.weight.medium",
			color = "$text.primary",
		},
		-- (A row around the slot: the slot region's own box inside a button
		-- is only line-height tall in zgx, so its contributed PR chip hangs
		-- past the chip's bottom border; the row sizes to the chip and centres
		-- it. Issue #857.)
		ui.row {
			shrink = 0,
			items = "center",
			ui.slot("zeron.thread.pr", { shrink = 0 }),
		},
		-- (Whose thread it is: its subbot's name, or the parent bot's when it
		-- names no subbot. Issue #717.)
		ui.show(function(): boolean
			return bot_name(now()) ~= ""
		end, ui.text {
			function(): string
				return bot_name(now())
			end,
			literal = true,
			shrink = 0,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		}),
		ui.show(function(): boolean
			return word(now()) ~= nil
		end, ui.text {
			function(): string
				return word(now()) or ""
			end,
			shrink = 0,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		}),
	}
end

export type Props = {
	-- A turn's chips, as the store has them now.
	threads: () -> { Chip },
	-- What a chip's click does: opens the thread's child chat (a lane, as the
	-- tray's and the archive's rows do).
	open: ((chat: string, title: string) -> ())?,
}

function M.ThreadChips(props: Props): Node
	pcall(subbots.ensure)
	local list = ui.computed(function(): { Chip }
		return props.threads()
	end)
	-- (Nothing to show: no row at all — a prompt whose turn started no
	-- thread keeps its bubble's own foot, not an empty line.)
	return ui.show(function(): boolean
		return #list:get() > 0
	end, ui.row {
		class = "message-threads",
		-- (Its own line: hugging its chips as a bubble hugs its words, capped by
		-- the box it stands in and wrapping inside it.)
		self = "start",
		max_w = "100%",
		mt = "$space.2",
		gap = "$space.1",
		items = "center",
		justify = "start",
		flex_wrap = true,
		selectable = false,
		ui.each(list, function(t: Chip, i: number): Node
			-- (The row keeps what the chip showed when it was made: what says
			-- its state is read from the list, as the store moves it.)
			local function live(): Chip
				return list:get()[i] or t
			end
			return chip(t, live, props.open)
		end, {
			key = function(t: Chip): string
				return t.id
			end,
			gap = "$space.1",
			items = "center",
		}),
	})
end

return M

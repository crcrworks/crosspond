--!strict
-- A conversation's child threads, as the right sidebar keeps them: every
-- thread a bot started from this conversation, still running or long
-- settled, newest first (ADR 0009). It is the archive of what the tray
-- above the composer shows while a thread runs (ADR 0015): the tray lists
-- only the open ones, while this lists what came back too, each thread's
-- state and when it last moved. A row opens the child's chat.
--
--   BotThreads { session = fn, opening = fn(child id, title) }
--
-- The threads are read again as the conversation moves
-- (`account/bot_threads`), never on a timer.

local ds = require("@ds")
local badge = require("@ds/badge")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local locale = require("@ds/locale")
local status = require("@ds/status")
local BotThreadsStore = require("@account/bot_threads")
local TasksStore = require("@account/tasks")
local subbots = require("@account/subbots")
local sessions = require("@account/sessions")

local M = {}

local ROW = 44

local function state_kind(t: BotThreadsStore.Thread): status.Kind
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

local function state_word(t: BotThreadsStore.Thread): string
	if t.status == "running" then
		return locale.s("ds.status.working")
	elseif t.status == "awaitingInput" then
		return locale.s("ds.status.input_long")
	elseif t.status == "failed" then
		return locale.s("ds.status.failed")
	elseif t.status == "completed" then
		return locale.s("ds.status.done")
	elseif t.status == "cancelled" then
		return locale.s("chat.child_strip.cancelled")
	elseif t.status == "open" then
		return locale.s("ds.status.open")
	end
	return locale.s("chat.child_strip.queued")
end

local function tone(t: BotThreadsStore.Thread): badge.Tone
	if t.status == "failed" then
		return "danger"
	elseif t.status == "awaitingInput" then
		return "warning"
	elseif t.status == "completed" then
		return "success"
	end
	return "neutral"
end

-- When a thread last moved, as the locale says a time.
local function when(t: BotThreadsStore.Thread): string
	local at = if t.settled > 0 then t.settled else t.updated
	return status.ago(status.since(at))
end

-- How many bots are in a collaboration, as its row says it (issue #253).
local function members_word(t: BotThreadsStore.Thread): string
	return locale.s("ds.chat.collaboration_members", { n = t.members or 0 })
end

-- The identity a thread's row names (issue #717): the subbot it runs as, or
-- its parent bot when it names no subbot (issue #639). Read inside the row's
-- text function, so a subbot catalog that lands later names it in place.
local function bot_name(t: BotThreadsStore.Thread): string
	local said = sessions.chat_speaker(t.bot, t.subbot)
	return sessions.speaker_name(said, locale.s("ds.bot_row.a_bot"))
end

export type Props = {
	session: () -> string?,
	opening: (child: string, title: string) -> (),
}

function M.BotThreads(props: Props): Node
	-- (The subbot identities these rows name, read once as the panel mounts.)
	pcall(subbots.ensure)
	local threads = ui.computed(function(): { BotThreadsStore.Thread }
		return BotThreadsStore.all(props.session())
	end)
	local function row(t: BotThreadsStore.Thread): Node
		return ui.button {
			id = `bot-thread-{t.id}`,
			class = "bot-thread-row",
			provide = { thread = t.chat },
			w_full = true,
			h = ROW,
			px = "$space.2",
			py = "$space.1",
			gap = "$zeron.space.tight",
			items = "start",
			rounded = "$radius.md",
			bg = "#00000000",
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = control.ring,
			cursor = "pointer",
			label = function(): string
				return locale.s("chat.child_strip.open", { title = t.title })
			end,
			on_click = function()
				props.opening(t.chat, t.title)
			end,
			ui.div {
				y = 2,
				status.StatusIcon { kind = state_kind(t), size = 14 },
			},
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.text {
					function(): string
						return t.title
					end,
					w_full = true,
					truncate = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.row {
					gap = "$zeron.space.tight",
					items = "center",
					-- (A collaboration is marked as one: its bots' glyph and how
					-- many there are, where a thread names the bot that started
					-- it. Issue #253.)
					if t.kind == "collaboration"
						then ui.row {
							gap = "$zeron.space.hair",
							items = "center",
							ui.div { color = "$text.tertiary", Icon { name = "users-group-rounded", size = 11 } },
							ui.text {
								function(): string
									return members_word(t)
								end,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							},
						}
						else ui.text {
							function(): string
								return bot_name(t)
							end,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
					ui.text { "·", text_size = "$font.size.xs", color = "$text.tertiary" },
					ui.text {
						function(): string
							return when(t)
						end,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				},
			},
			ui.show(function(): boolean
				return not TasksStore.holds_thread(t.chat)
			end, ui.slot("zeron.thread.pr", { shrink = 0 })),
			badge.Badge {
				function(): string
					return state_word(t)
				end,
				tone = tone(t),
				size = "sm",
				shape = "pill",
			},
		}
	end
	return ui.column {
		id = "panel-bot-threads",
		w_full = true,
		h_full = true,
		min_h = 0,
		gap = "$zeron.list.gap",
		py = "$space.1",
		ui.show(function(): boolean
			return #threads:get() == 0
		end, ds.EmptyState {
			icon = "side-chat",
			size = "sm",
			fill = true,
			title = locale.t("chat.child_strip.archive_empty_title"),
			body = locale.t("chat.child_strip.archive_empty_body"),
		}),
		-- (A row each, keyed by the thread: one arriving moves the rest
		-- aside, never makes them again.)
		ui.each(threads, row, {
			key = function(t: BotThreadsStore.Thread): string
				return t.id
			end,
			w_full = true,
			gap = "$zeron.list.gap",
		}),
	}
end

return M

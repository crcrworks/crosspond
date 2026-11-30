-- What a bot's own conversation is still waiting on (issue #79), for
-- tests/bot_reply_wait.test.luau and the audit shot: Ada asked Pond for the
-- fixture's new name and has no answer yet, so the conversation carries one
-- `waiting` backstage row above the transcript (ADR 0026) — who, how long, what
-- was asked, and the question itself under it when opened.
--
-- `test_reply_wait_open`: the wait is on (else it is answered, and the row is
-- gone). `test_reply_wait_declined`: Pond declined to answer, which lands as a
-- backstage row of its own at the end of the transcript (`[declined by …]`).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local T = require("@ds/transcript")
local ReplyWait = require("@ds/reply_wait")

local open_wait = ui.state("test_reply_wait_open", true)
local declined = ui.state("test_reply_wait_declined", false)

local QUESTION = "Ada — the fixture needs the new name, and the notes are stale.\nCan you send it before the demo?"

local messages = ui.computed(function(): { any }
	return {
		{
			id = "p1",
			role = "user",
			text = "Morning, Ada. Can you get the new name from Pond before the demo?",
			at = "9:14 AM",
			copy = "Morning, Ada. Can you get the new name from Pond before the demo?",
			speaker = { kind = "person" },
			turn = "p1",
		},
		{
			id = "a1",
			role = "assistant",
			text = "Asked Pond. I'll keep going on the parts that don't need it.",
			at = "9:15 AM",
			copy = "Asked Pond. I'll keep going on the parts that don't need it.",
			speaker = { kind = "bot", id = "Ada" },
			turn = "p1",
		},
		if declined:get()
			then {
				id = "n1",
				role = "notice",
				text = "",
				notice = { kind = "declined", from = "Pond" },
				detail = "Not before the demo — ask me again on Thursday.",
				group = "declined:pond",
				speaker = { kind = "system" },
				turn = "n1",
				at = "9:26 AM",
			}
			else nil,
	}
end)

return ui.column {
	w_full = true,
	h_full = true,
	p = "$space.5",
	ReplyWait.Strip {
		measure = 760,
		side = 20,
		waits = function(): { ReplyWait.Wait }
			if not open_wait:get() then
				return {}
			end
			return {
				{
					id = "reply-expectation-1",
					to = "Pond",
					waiting = "12m",
					subject = "the demo fixture's new name",
					body = QUESTION,
				},
			}
		end,
	},
	ui.column {
		w_full = true,
		grow = 1,
		min_h = 0,
		relative = true,
		-- (Made as a component, as a mounted screen would be: a transcript
		-- keeps component state.)
		ui.presence(function(): string
			return "one"
		end, function(): Node
			return T.Transcript {
				messages = messages,
				measure = 760,
				speaker = function(): T.Speaker?
					return { kind = "bot", id = "Ada", name = "Ada", handle = "ada" }
				end,
				bot_conversation = function(): boolean
					return true
				end,
			}
		end),
	},
}

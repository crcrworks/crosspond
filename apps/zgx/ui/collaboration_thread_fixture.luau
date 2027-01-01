-- A collaboration thread (issue #159), as the host's shared chat draws it:
-- the invitation a member reads, an addressed turn from the host, the guest's
-- answer — each the speaking bot's own card, labelled as the collaboration's —
-- the three backstage rows a thread can produce: a member declining, the turn
-- budget running out without the person, and the close that hands the outcome
-- back to the host's own conversation (issue #185).
--
-- The rows are the engine's own: `chat.rs` `message_in` / `notice_row`.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local T = require("@ds/transcript")

local rows = {
	{
		-- (The invitation is the host's speech: it arrived as a turn here.)
		id = "i1",
		role = "user",
		text = "Bo — I'm opening a thread for the pond parser: the fixture and the notes both need you.",
		at = "9:01 AM",
		copy = "Bo — I'm opening a thread for the pond parser: the fixture and the notes both need you.",
		speaker = { kind = "bot", name = "Ada" },
		mail = "invitation",
		turn = "i1",
	},
	{
		id = "a1",
		role = "assistant",
		text = "",
		blocks = { { id = "b1", kind = "text", text = "In. I'll take the fixture, and leave the notes to you." } },
		at = "9:02 AM",
		copy = "In. I'll take the fixture, and leave the notes to you.",
		speaker = { kind = "bot", id = "Bo" },
		turn = "i1",
	},
	{
		-- (An addressed turn: Ada's card, and the thread's name on it.)
		id = "c1",
		role = "user",
		text = "Bo — the fixture at `crates/proto/fixtures/labels.json` has the two cases that broke. Rename it as you go?",
		at = "9:04 AM",
		copy = "Bo — the fixture at `crates/proto/fixtures/labels.json` has the two cases that broke. Rename it as you go?",
		speaker = { kind = "bot", name = "Ada" },
		mail = "collaboration",
		turn = "c1",
	},
	{
		id = "a2",
		role = "assistant",
		text = "",
		blocks = { { id = "b2", kind = "text", text = "Renamed, and the notes quote the new path." } },
		at = "9:06 AM",
		copy = "Renamed, and the notes quote the new path.",
		speaker = { kind = "bot", id = "Bo" },
		turn = "c1",
	},
	{
		-- (What the machinery did is backstage: no one speaks a decline.)
		id = "n1",
		role = "notice",
		text = "",
		notice = { kind = "invite_declined", from = "Cy" },
		group = "",
		speaker = { kind = "system" },
		turn = "n1",
		at = "9:07 AM",
	},
	{
		-- (The breaker fired: this one needs the person, so it arrives open.)
		id = "n2",
		role = "notice",
		text = "",
		notice = { kind = "over_budget", thread = "Fix the pond parser" },
		group = "over-budget:Fix the pond parser",
		attention = true,
		speaker = { kind = "system" },
		turn = "n2",
		at = "9:20 AM",
	},
	{
		-- (The thread closed, and its outcome came back to the host's own
		-- conversation — issue #185. The report under it is the host's speech.)
		id = "n3",
		role = "notice",
		text = "",
		notice = { kind = "collab_closed", thread = "Fix the pond parser" },
		group = "",
		speaker = { kind = "system" },
		turn = "n3",
		at = "9:24 AM",
	},
	{
		id = "a3",
		role = "assistant",
		text = "",
		blocks = { { id = "b3", kind = "text", text = "The pond parser thread is closed: Bo renamed the fixture, the notes quote the new path, and the fuzz target is green." } },
		at = "9:25 AM",
		copy = "The pond parser thread is closed: Bo renamed the fixture, the notes quote the new path, and the fuzz target is green.",
		speaker = { kind = "bot", id = "Ada" },
		turn = "n3",
	},
}

return ui.column {
	w_full = true,
	h_full = true,
	ui.presence(function(): string
		return "one"
	end, function(): Node
		return T.Transcript {
			messages = ui.computed(function(): { any }
				return rows
			end),
			measure = 760,
			speaker = function(): T.Speaker?
				return { kind = "bot", id = "Ada", name = "Ada", handle = "ada" }
			end,
			-- (The chat's own host bot: a member's stamp is not the host, so it
			-- stays the row's speaker — issue #159.)
			host = function(): string?
				return "Ada"
			end,
			-- (The rows name their own speaker: the screen names it from the
			-- bot rows it holds, as screens/chat/session does.)
			speaker_of = function(id: string): T.Speaker?
				return { kind = "bot", id = id, name = id, handle = string.lower(id) }
			end,
		}
	end),
}

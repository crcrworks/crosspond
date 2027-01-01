-- An automation's card in the bot conversation that made it
-- (ds/transcript -> ds/automation_card), for tests/automations.test.luau: the
-- trigger it was posted with, the bot it wakes, and its place in the cards'
-- rhythm (ADR 0024: 8 above a card inside a turn, 16 when it opens one).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local T = require("@ds/transcript")
local Automations = require("@account/automations")

Automations.pause = function() end
Automations.delete = function() end

local messages = ui.computed(function(): { any }
	return {
		{
			id = "p1",
			role = "user",
			text = "Make an automation that reminds me on New Year's Day.",
			at = "1:45 PM",
			copy = "Make an automation that reminds me on New Year's Day.",
			speaker = { kind = "person" },
			turn = "p1",
		},
		{
			id = "a1",
			role = "assistant",
			text = "Made it: a one-shot for January 1 at 13:45.",
			at = "1:45 PM",
			copy = "Made it: a one-shot for January 1 at 13:45.",
			speaker = { kind = "bot", id = "ada" },
			turn = "p1",
		},
		{
			id = "automation-card-automation-1",
			role = "automation",
			text = "テスト用Automation（表示確認）",
			automation = {
				id = "automation-1",
				bot = "ada",
				name = "テスト用Automation（表示確認）",
				trigger = "once on 2027-01-01 13:45 (Asia/Tokyo)",
				card = "automation",
			},
			bot_name = "Ada",
			at = "1:45 PM",
			turn = "p1",
		},
		{
			id = "a2",
			role = "assistant",
			text = "Done — it wakes me then.",
			at = "1:45 PM",
			copy = "Done — it wakes me then.",
			speaker = { kind = "bot", id = "ada" },
			turn = "p1",
		},
		{
			id = "automation-card-automation-2",
			role = "automation",
			text = "Morning report",
			automation = {
				id = "automation-2",
				bot = "ada",
				name = "Morning report",
				trigger = "every day at 07:00 (Asia/Tokyo)",
				card = "automation",
			},
			bot_name = "Ada",
			at = "1:46 PM",
			turn = "p2",
		},
		{
			-- (An older card with no trigger in words still says who it wakes,
			-- never a warning glyph shown in place of the computed text.)
			id = "automation-card-automation-3",
			role = "automation",
			text = "On demand",
			automation = {
				id = "automation-3",
				bot = "ada",
				name = "On demand",
				trigger = "",
				card = "automation",
			},
			bot_name = "Ada",
			at = "1:47 PM",
			turn = "p3",
		},
	}
end)

return ui.column {
	w_full = true,
	h_full = true,
	ui.presence(function(): string
		return "one"
	end, function(): Node
		return T.Transcript {
			messages = messages,
			measure = 760,
			on_reply = function() end,
			speaker = function(): T.Speaker?
				return { kind = "bot", id = "ada", name = "Ada", handle = "ada" }
			end,
		}
	end),
}

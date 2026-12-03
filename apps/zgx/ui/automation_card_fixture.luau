-- An automation's card, said in the conversation it was made from
-- (ds/automation_card), for tests/automations.test.luau: the card as it stands
-- when it was made and as a one-shot's "it ran", with the store's pause and
-- delete noted in `calls` (the engine call the store would make).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local AutomationCard = require("@ds/automation_card")
local Automations = require("@account/automations")

local calls = ui.state("calls", {} :: { string })
local function call(what: string)
	local list = table.clone(calls:peek())
	table.insert(list, what)
	calls:set(list)
end

-- The store the card acts on: a click asks the engine, which this page has
-- none of (the row's id is what it would name).
Automations.pause = function(row: any, paused: boolean)
	call(`pause:{row.id}:{if paused then "on" else "off"}`)
end
Automations.delete = function(row: any)
	call(`delete:{row.id}`)
end
-- A pause the engine refused, on the card that asked: the card says why
-- instead of answering with nothing (issue #268).
Automations.note_problem("au2", "the automation's bot is archived")

local function card(id: string, name: string, trigger: string, state: string): Node
	return AutomationCard {
		m = {
			id = `entry-{id}`,
			text = name,
			automation = {
				id = id,
				bot = "ada",
				name = name,
				trigger = trigger,
				card = state,
			},
			bot_name = "Ada",
		},
	}
end

return ui.column {
	w = 480,
	p = "$space.4",
	gap = "$space.3",
	card("au1", "Morning report", "every day at 07:00 (Asia/Tokyo)", "automation"),
	card("au2", "Dentist reminder", "once on 2026-12-01 08:00 (Asia/Tokyo)", "paused"),
	card("au3", "Release notes", "once on 2026-11-02 09:00 (Asia/Tokyo)", "ran"),
}

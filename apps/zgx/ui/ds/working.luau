-- That an agent is working on a reply, as Crosspond's transcript says it under
-- the turn: the working loader, a word for it ("Noodling…") that rolls to
-- another every seven seconds, and how long it has been at it.
--
-- `Working { since = seconds }`: `since` in `ui.now() / 1000` seconds, when
-- the turn began (or a function of it); `seed` picks where the words start
-- (a chat's own). `sending`: the message is on its way, its turn not yet
-- begun: "Sending…" and no clock, as Crosspond's trailer bridges that gap
-- (transcript.rs `sending_bridge`); the word and the clock start with the
-- turn.

local RollText = require("@self/roll_text")
local status = require("@self/status")
local locale = require("@self/locale")

-- `compact`: a line for a message's own header band (its time/action row),
-- the height of the small text there, while a turn is still working.
export type Props = { since: number | () -> number, seed: number?, sending: (() -> boolean)?, compact: boolean? }

-- Crosspond's words (transcript.rs, `FLAVOUR_WORDS`, their keys), each held
-- this long.
local WORDS = {
	"ds.working.words.crossponding",
	"ds.working.words.thinking",
	"ds.working.words.pondering",
	"ds.working.words.scheming",
	"ds.working.words.brewing",
	"ds.working.words.weaving",
	"ds.working.words.tinkering",
	"ds.working.words.musing",
	"ds.working.words.composing",
	"ds.working.words.sifting",
	"ds.working.words.untangling",
	"ds.working.words.distilling",
	"ds.working.words.sketching",
	"ds.working.words.plotting",
	"ds.working.words.riffing",
	"ds.working.words.combobulating",
	"ds.working.words.percolating",
	"ds.working.words.marinating",
	"ds.working.words.noodling",
	"ds.working.words.puzzling",
	"ds.working.words.conjuring",
}
local ROTATE = 7

return ui.component(function(props: Props): Node
	local now = ui.use_state(ui.now() / 1000)
	-- Once a second: the clock shows whole seconds, and the word turns on
	-- one of them.
	ui.every(1000, function()
		now:set(ui.now() / 1000)
	end)
	local seed = props.seed or 0
	local function since(): number
		local given: any = props.since
		if type(given) == "function" then
			local call: () -> number = given
			return call()
		end
		return given
	end
	local function sending(): boolean
		return props.sending ~= nil and props.sending()
	end
	local function seconds(): number
		return math.max(0, math.floor(now:get() - since()))
	end
	local compact = props.compact == true
	local text_size = if compact then "$font.size.xs" else "$font.size.md"
	return ui.row {
		h = if compact then 16 else 26,
		gap = if compact then "$space.1" else "$space.2",
		items = "center",
		selectable = false,
		label = locale.t("ds.working.label"),
		status.StatusIcon { kind = "working", size = if compact then 14 else 16 },
		RollText {
			function(): string
				if sending() then
					return locale.s("ds.working.sending")
				end
				local word = WORDS[(seed + seconds() // ROTATE) % #WORDS + 1]
				return locale.s("ds.working.word", { word = locale.s(word) })
			end,
			text_size = text_size,
			color = "$text.secondary",
		},
		ui.text {
			function(): string
				return if sending() then "" else status.elapsed(seconds())
			end,
			tabular = true,
			text_size = text_size,
			color = "$text.tertiary",
		},
	}
end)

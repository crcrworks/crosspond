-- The coordination state of a bot's own conversation (issue #79): a strip
-- above the transcript saying what its bot asked another bot and is still
-- waiting on.
--
--   ReplyWait.Strip { waits = function() return { { id, to, waiting, subject } } end }
--
-- One row per wait — a dot, "Waiting for Pond's reply", the age ("· 12m"),
-- and after them the question in one line (the subject the engine stored when
-- the message was sent). It is not a spinner: nothing is running, and a wait
-- that ends leaves the strip. Silence is not a decline, so the row says the
-- wait is on purpose and how long it has been; a bot that answers or declines,
-- or the sender itself (`cancel_reply`), closes it.
--
-- Drawn from what `account/reply_waits` keeps (and a fixture seeds): the
-- component only words it, so what it shows is testable without an engine.

local Badge = require("@self/badge")

export type Wait = {
	id: string,
	-- The bot awaited, by name as the conversation knows it.
	to: string,
	-- Its age as one word ("12m", "3h", "2d").
	waiting: string,
	-- The question, in one line.
	subject: string?,
}

export type Props = {
	waits: (() -> { Wait })?,
	-- A class for what finds it (a test, another plugin).
	class: string?,
}

local M = {}

-- The row's own words: "Waiting for Pond's reply · 12m".
function M.words(wait: Wait): string
	return `Waiting for {wait.to}'s reply · {wait.waiting}`
end

function M.Strip(props: Props): Node
	local read = props.waits
	local function list(): { Wait }
		if read == nil then
			return {}
		end
		return read()
	end
	-- What the strip is showing, as one key: a wait opening (a new id), an
	-- age moving, one closing (gone from the list) makes it again.
	local function key(): string
		local parts: { string } = {}
		for _, wait in list() do
			table.insert(parts, `{wait.id}:{wait.waiting}`)
		end
		return table.concat(parts, ",")
	end
	return ui.presence(key, function(): Node
		local rows: { Node } = {}
		for _, wait in list() do
			table.insert(rows, ui.row {
				class = "reply-wait-row",
				shrink = 0,
				gap = "$space.2",
				items = "center",
				rounded = "$radius.md",
				bg = "$zeron.secondary.bg",
				px = "$space.3",
				py = "$space.1",
				label = M.words(wait),
				Badge.Dot { tone = "info", size = 6 },
				ui.text {
					`Waiting for {wait.to}'s reply`,
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
				ui.text { "·", text_size = "$font.size.sm", color = "$text.tertiary" },
				ui.text {
					wait.waiting,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
					tabular = true,
				},
				if wait.subject and wait.subject ~= ""
					then ui.text {
						wait.subject,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
						shrink = 1,
					}
					else nil,
			})
		end
		if #rows == 0 then
			return ui.div { w_full = true, h = 0 }
		end
		return ui.column {
			class = props.class or "reply-wait",
			w_full = true,
			shrink = 0,
			items = "center",
			gap = "$space.1",
			table.unpack(rows),
		}
	end)
end

return M

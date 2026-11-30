-- The coordination state of a bot's own conversation (issue #79): the questions
-- its bot asked another bot and has no answer to yet, drawn as backstage rows
-- (ADR 0026) above the transcript.
--
--   ReplyWait.Strip { waits = function() return { { id, to, waiting, subject, body } } end }
--
-- One row per wait, in the conversation's own rhythm and anatomy: a glyph, who
-- it is waiting on ("Waiting for Pond's reply"), the question in one line, and
-- how long it has waited ("12m") where a backstage row keeps its time. Opened,
-- the row shows the question itself, so the exchange can be read without
-- hunting the tool call that sent it.
--
-- It is not a spinner: nothing is running, and a wait that ends leaves the
-- strip. Silence is not a decline, so the row says the wait is on purpose and
-- how long it has been; a bot that answers or declines, or the sender itself
-- (`cancel_reply`), closes it — and the answer, the decline, the undelivered
-- message and the `[owed]` wake all arrive as backstage rows of their own in
-- the transcript below, which is where a wait's ending is read.
--
-- Drawn from what `account/reply_waits` keeps (and a fixture seeds): the
-- component only words it, so what it shows is testable without an engine.

local Backstage = require("@self/backstage")

export type Wait = {
	id: string,
	-- The bot awaited, by name as the conversation knows it.
	to: string,
	-- Its age as one word ("12m", "3h", "2d").
	waiting: string,
	-- The question, in one line.
	subject: string?,
	-- The question itself, for the row opened.
	body: string?,
}

export type Props = {
	waits: (() -> { Wait })?,
	-- A class for what finds it (a test, another plugin).
	class: string?,
	-- The conversation's own column, so a wait sits where the transcript's
	-- backstage rows sit: its measure (followed as a setting moves), and the
	-- inset each side.
	measure: (number | (() -> number))?,
	side: number?,
}

local M = {}

-- The row's own words: "Waiting for Pond's reply".
function M.words(wait: Wait): string
	return `Waiting for {wait.to}'s reply`
end

-- The wait as a backstage row (ds/backstage draws it, ADR 0026): a `waiting`
-- notice carrying who, the question and its age; its own id, so opening one
-- wait doesn't open another; and the words it opens to.
function M.row(wait: Wait): Backstage.Message
	local body = if (wait.body or "") ~= "" then wait.body else nil
	return {
		id = `reply-wait:{wait.id}`,
		role = "notice",
		text = "",
		notice = {
			kind = "waiting",
			to = wait.to,
			subject = wait.subject,
			waiting = wait.waiting,
		},
		detail = body,
	}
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
			table.insert(parts, `{wait.id}:{wait.waiting}:{wait.subject or ""}`)
		end
		return table.concat(parts, ",")
	end
	return ui.presence(key, function(): Node
		local rows: { Node } = {}
		for _, wait in list() do
			table.insert(rows, Backstage { m = M.row(wait) })
		end
		if #rows == 0 then
			return ui.div { w_full = true, h = 0 }
		end
		return ui.column {
			w_full = true,
			shrink = 0,
			items = "center",
			px = if props.side then ui.raw(props.side, "the transcript's own inset") else nil,
			ui.column {
				class = props.class or "reply-wait",
				w_full = true,
				max_w = function(): number
					local given: any = props.measure
					if type(given) == "function" then
						return given()
					elseif type(given) == "number" then
						return given
					end
					return ui.theme.get("zeron.prose.measure") :: number
				end,
				gap = "$space.1",
				table.unpack(rows),
			},
		}
	end)
end

return M

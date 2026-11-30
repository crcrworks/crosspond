-- A conversation's reply expectations, as the engine has them
-- (`ListReplyExpectations`: crates/engine/src/rpc/reply_expectations.rs,
-- issue #79), kept here for what shows them: the strip above a bot's own
-- conversation (`ds/reply_wait`), which says who it is waiting on and for how
-- long.
--
--   reply_waits.of(chat)             a chat's open waits, oldest first
--   reply_waits.follow(chat, stamp)  read them once now, and again whenever
--                                    `stamp` changes (a chat's own row moving:
--                                    a turn starting, ending, mail arriving).
--                                    There is no stream for expectations, and
--                                    a timer would be the polling this UI
--                                    doesn't do; a quiet wait still raises the
--                                    sender's own `[owed]` turn, which moves
--                                    the row and so reads this again.
--   reply_waits.seed(chat, list)     waits a fixture (or a gallery page) has
--                                    no engine for.
--
-- A wait is `{ id, toBot, toChat, subject, body, status, asked, minutes,
-- waiting, wakes }`: `toBot` is the id the row names (the strip resolves its
-- name from the bots it already has), `body` the question as it was sent (what
-- the row opens to), `waiting` the age as one word ("12m", "3h"), computed
-- when the row was read.

local sessions = require("@account/sessions")

local M = {}

export type Wait = {
	id: string,
	toBot: string,
	toChat: string,
	subject: string,
	body: string,
	status: string,
	asked: number,
	minutes: number,
	waiting: string,
	wakes: number,
}

local waits = ui.state("reply_waits", {} :: { [string]: { Wait } })
-- The stamp each chat's waits were last read (or asked for) at: a plain
-- table, since nothing drawn reads it (the rows published do).
local asked: { [string]: string } = {}

function M.of(chat: string?): { Wait }
	if chat == nil then
		return {}
	end
	return waits:get()[chat] or {}
end

-- The waits a chat holds, written as the engine would list them: for a
-- fixture (or a gallery page) that has no engine behind it.
function M.seed(chat: string, list: { Wait })
	local stamped: { Wait } = {}
	for _, wait in ipairs(list) do
		table.insert(stamped, wait)
	end
	table.sort(stamped, function(a: Wait, b: Wait): boolean
		return a.asked < b.asked
	end)
	waits:set_key(chat, stamped)
	asked[chat] = M.stamp(chat)
end

-- Read `chat`'s waits (once per `stamp`), and keep what comes back.
function M.follow(chat: string?, stamp: string)
	if chat == nil or chat == "" then
		return
	end
	if asked[chat] == stamp then
		return
	end
	asked[chat] = stamp
	-- (A host without the action — a fixture's, a test's — reads nothing:
	-- the strip stays away rather than the page failing.)
	local ok, promise = pcall(ui.call, "sessions.reply_waits", { chat = chat })
	if not ok then
		return
	end
	promise:after(function(answer: any)
		local list: { Wait } = {}
		if type(answer) == "table" and type(answer.waits) == "table" then
			for _, wait in answer.waits do
				table.insert(list, wait)
			end
		end
		table.sort(list, function(a: Wait, b: Wait): boolean
			return a.asked < b.asked
		end)
		waits:set_key(chat, list)
	end, function()
		-- (A read that failed reads again when the chat moves next: what the
		-- strip already showed is not lost.)
		if asked[chat] == stamp then
			asked[chat] = ""
		end
	end)
end

-- The stamp a chat's waits are read at: its own row as the sidebar shows it
-- (a turn moving, mail arriving, a reply landing). There is no clock term: an
-- idle chat is not re-read, so a quiet wait shows the age it had when the chat
-- last moved — the same stillness the transcript beside it has.
function M.stamp(chat: string?): string
	if chat == nil then
		return ""
	end
	local now = sessions.now:get()
	local parts: { string } = {}
	for _, c in now.chats or {} do
		if c.id == chat then
			table.insert(parts, `{c.updated}:{c.status or ""}`)
		end
	end
	return table.concat(parts, "|")
end

return M

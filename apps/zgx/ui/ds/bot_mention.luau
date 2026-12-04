-- How a draft names a bot (`@ada`), for the composer that offers the bots and
-- the send that hands the message over. Pure: no app modules, so a test can
-- load it on its own (`ui/tests/bot_mentions.test.luau`).
--
-- The engine's own reading is the authority (`crates/proto/src/bot_mention.rs`
-- `mentions_in` + `matches`); this keeps to its answers where a draft is
-- ordinary prose, and is deliberately the *offering* half: what it lists is
-- what the send asks about, and the engine says what was reached.

local M = {}

-- A name as a token's word (`@Long-chat`): the characters a token takes,
-- the rest a dash. (Also what `@`'s other chats and files insert.)
function M.word(name: string): string
	local w = string.gsub(string.gsub(name, "[^%w%._:%-]+", "-"), "^%-+", "")
	w = string.gsub(w, "%-+$", "")
	return if w ~= "" then w else "item"
end

-- Where in `draft` the bot whose handle is `handle` is first named: the start
-- of that `@token` at a word's start whose letters, once `-`, `_` and case
-- are set aside, are the handle's. The engine's own reading (bot_mention.rs
-- `matches`) is the authority; this is the composer's, for what it offers and
-- hands over.
local function first_named(draft: string, handle: string): number?
	local flat = string.gsub(string.lower(handle), "[-_]", "")
	if flat == "" then
		return nil
	end
	local at = 1
	while true do
		local start = string.find(draft, "[^%s]+", at)
		if not start then
			return nil
		end
		local word = string.gsub(string.match(draft, "[^%s]+", start), "^[%(%[{\"']+", "")
		-- (A `.` or `:` right after the name is the sentence's, not the
		-- handle's: `@pond: what do you think?` names Pond.)
		local typed = string.gsub(string.match(word, "^@([%w%._:%-]+)") or "", "[%.:]+$", "")
		if typed ~= "" and string.gsub(string.lower(typed), "[-_]", "") == flat then
			return start
		end
		at = start + 1
	end
end

-- The bots `draft` names, out of `bots` as the shell lists them
-- (`sessions.bots`: `{ id, name, handle, device, here, conversation }`): as
-- `{ id, handle, label }`, in the draft's order, once each. Only the bots this
-- device runs: the engine refuses a mention of one another device holds.
function M.mentionable(draft: string, bots: { any }): { any }
	local named = {}
	for _, b in bots do
		local at = if b.here then first_named(draft, b.handle) else nil
		if at then
			table.insert(named, { at = at, item = { id = b.id, handle = b.handle, label = "@" .. b.handle } })
		end
	end
	table.sort(named, function(a, b)
		return a.at < b.at
	end)
	local out = {}
	for _, n in named do
		table.insert(out, n.item)
	end
	return out
end

-- The bots `@` offers, as sections' rows: each by the handle the engine derives
-- from its name, so what the list offers is what a send resolves against. A bot
-- on another device is listed too and says where, because only a mention of a
-- bot whose home is here can be handed over.
function M.section(bots: { any }, device_name: (string?) -> string): { any }
	local rows = {}
	for _, b in bots do
		table.insert(rows, {
			section = "bots",
			value = b.handle,
			label = "@" .. b.handle,
			detail = if b.here then b.name else `{b.name} · {device_name(b.device)}`,
			icon = "bot",
			bot = b.id,
		})
	end
	return rows
end

return M

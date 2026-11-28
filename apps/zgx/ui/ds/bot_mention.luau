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

-- Whether `draft` names the bot whose handle is `handle`: a `@token` at a
-- word's start whose letters, once `-`, `_` and case are set aside, are the
-- handle's. The engine's own reading (bot_mention.rs `matches`) is the
-- authority; this is the composer's, for what it offers and hands over.
local function names(draft: string, handle: string): boolean
	local flat = string.gsub(string.lower(handle), "[-_]", "")
	if flat == "" then
		return false
	end
	for token in string.gmatch(draft, "[^%s]+") do
		local word = string.gsub(token, "^[%(%[{\"']+", "")
		local typed = string.match(word, "^@([%w%._:%-]+)")
		if typed and string.gsub(string.lower(typed), "[-_]", "") == flat then
			return true
		end
	end
	return false
end

-- The bots `draft` names, out of `bots` as the shell lists them
-- (`sessions.bots`: `{ id, name, handle, device, here, conversation }`): as
-- `{ id, handle, label }`, in the list's order, once each. Only the bots this
-- device runs: the engine refuses a mention of one another device holds.
function M.mentionable(draft: string, bots: { any }): { any }
	local out = {}
	for _, b in bots do
		if b.here and names(draft, b.handle) then
			table.insert(out, { id = b.id, handle = b.handle, label = "@" .. b.handle })
		end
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

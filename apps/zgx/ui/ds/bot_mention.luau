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
		local start, stop = string.find(draft, "[^%s]+", at)
		if not start then
			return nil
		end
		local word = string.gsub(string.sub(draft, start, stop), "^[%(%[{\"']+", "")
		-- (A `.` or `:` right after the name is the sentence's, not the
		-- handle's: `@pond: what do you think?` names Pond.)
		local typed = string.gsub(string.match(word, "^@([%w%._:%-]+)") or "", "[%.:]+$", "")
		if typed ~= "" and string.gsub(string.lower(typed), "[-_]", "") == flat then
			return start
		end
		at = stop + 1
	end
end

-- The handle a subbot is named by: its parent bot's handle, `:`, and the
-- subbot's own name as one token (`@ada:implementer`). The parent is part of
-- the handle because a shared subbot answers for several bots; the engine's
-- resolver composes the same string (`bot_mention::subbot_handle_of`).
function M.subbot_handle(bot: any, subbot: any): string
	-- (Lower-case, as the engine's `handle_of` derives its half: `@ada:Implementer`
	-- still resolves, but the token the composer inserts is the canonical one.)
	return `{bot.handle}:{string.lower(M.word(subbot.name))}`
end

-- The subbots one bot may run, out of the caller's table keyed by bot id
-- (`@account/subbots`' `of_bot`, already leaving out the worker and retired
-- rows). A missing table is a composer that has not read the listing: no
-- subbot rows, and the bots behave as they always did.
local function subbots_of(bot: any, subbots: { [string]: { any } }?): { any }
	if type(subbots) ~= "table" then
		return {}
	end
	return subbots[bot.id] or {}
end

-- The bots and subbots `draft` names, out of `bots` as the shell lists them
-- (`sessions.bots`: `{ id, name, handle, device, here, conversation }`) and
-- `subbots` keyed by bot id: as `{ id, subbot?, handle, label }`, in the
-- draft's order, once each. Only identities this device runs: the engine
-- refuses a mention of one another device holds.
function M.mentionable(draft: string, bots: { any }, subbots: { [string]: { any } }?): { any }
	local named = {}
	for _, b in bots do
		if b.here then
			local at = first_named(draft, b.handle)
			if at then
				table.insert(named, { at = at, item = { id = b.id, handle = b.handle, label = "@" .. b.handle } })
			end
			for _, s in subbots_of(b, subbots) do
				-- (The worker is the bot's ordinary thread, and a retired row
				-- starts no run: neither is a separate identity to address.)
				if not s.worker and not s.done then
					local handle = M.subbot_handle(b, s)
					local at = first_named(draft, handle)
					if at then
						table.insert(named, {
							at = at,
							item = { id = b.id, subbot = s.id, handle = handle, label = "@" .. handle },
						})
					end
				end
			end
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

-- The bots and subbots `@` offers, as sections' rows: each by the handle the
-- engine derives from its name, so what the list offers is what a send resolves
-- against. Only the chat's own bot offers its subbots (the other bots' are
-- never listed here), and a subbot's row shows its own name while its value
-- keeps the full `bot:subbot` handle a mention resolves through. A bot on
-- another device is listed too and says where, because only a mention of an
-- identity whose home is here can be handed over.
function M.section(
	bots: { any },
	device_name: (string?) -> string,
	subbots: { [string]: { any } }?,
	current_bot: string?
): { any }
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
		if current_bot ~= nil and b.id == current_bot then
			for _, s in subbots_of(b, subbots) do
				if not s.worker and not s.done then
					local handle = M.subbot_handle(b, s)
					table.insert(rows, {
						section = "bots",
						value = handle,
						label = "@" .. s.name,
						detail = if b.here then b.name else `{b.name} · {device_name(b.device)}`,
						icon = "bot",
						bot = b.id,
						subbot = s.id,
					})
				end
			end
		end
	end
	return rows
end

return M

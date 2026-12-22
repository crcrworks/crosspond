-- Which bots a message names: `ds/bot_mention`, the composer's half of the
-- engine's `bot_mention` resolution (crates/proto/src/bot_mention.rs
-- `mentions_in` + `matches`). Run with `zgx test ui`.
--
-- What the composer offers under `@` is what the send hands over, and what the
-- send hands over is what the engine's `MentionBots` resolves — so this file
-- pins the composer to the engine's own readings: a `@` at a word's start,
-- separators and case set aside, a bot only where it runs, nothing for a
-- handle that names no bot.

local BotMention = require("@ds/bot_mention")

local ADA = { id = "ada", name = "Ada Lovelace", handle = "ada-lovelace", device = "here", here = true }
local POND = { id = "pond", name = "Pond", handle = "pond", device = "here", here = true }
local AWAY = { id = "away", name = "Away", handle = "away", device = "other", here = false }
local BOTS = { ADA, POND, AWAY }
local IMPLEMENTER = { id = "implementer", name = "Implementer", worker = false, done = false }
local WORKER = { id = "ada:worker", name = "worker", worker = true, done = false }
local RETIRED = { id = "old", name = "Old", worker = false, done = true }
local PLANNER = { id = "planner", name = "Planner", worker = false, done = false }
local SUBBOTS = { ada = { IMPLEMENTER, WORKER, RETIRED }, pond = { PLANNER } }

local function handles(draft: string): { string }
	local out = {}
	for _, m in BotMention.mentionable(draft, BOTS, SUBBOTS) do
		table.insert(out, m.handle)
	end
	return out
end

test("a name finds its bot however it is spaced or cased", function()
	expect(handles("@ada-lovelace have a look")).to_equal({ "ada-lovelace" })
	expect(handles("@AdaLovelace have a look")).to_equal({ "ada-lovelace" })
	expect(handles("@ada_lovelace have a look")).to_equal({ "ada-lovelace" })
	expect(handles("look at @pond")).to_equal({ "pond" })
end)

test("several names reach each bot once, in the draft's reading", function()
	expect(handles("@ada-lovelace and @pond: what do you think?")).to_equal({ "ada-lovelace", "pond" })
	-- (One bot named twice is one mention.)
	expect(handles("@pond and @Pond")).to_equal({ "pond" })
end)

test("a handle that names no bot hands nothing over", function()
	expect(handles("@nobody have a look")).to_equal({})
	expect(handles("no mentions here")).to_equal({})
	-- (A file mention is the files' list, not a bot's.)
	expect(handles("@src/main.rs")).to_equal({})
end)

test("a bot another device runs is not handed over here", function()
	-- (The engine refuses a mention of it: the queue is device-local.)
	expect(handles("@away are you there?")).to_equal({})
end)

test("what is not a mention", function()
	expect(handles("mail me at user@pond")).to_equal({})
	expect(handles("@ pond")).to_equal({})
end)

test("a subbot is named through its parent, and only while it can run", function()
	expect(handles("@ada-lovelace:implementer have a look")).to_equal({ "ada-lovelace:implementer" })
	expect(handles("@AdaLovelace:Implementer have a look")).to_equal({ "ada-lovelace:implementer" })
	-- (The worker is the bot's ordinary thread; a retired row starts no run.)
	expect(handles("@ada-lovelace:worker look")).to_equal({})
	expect(handles("@ada-lovelace:old look")).to_equal({})
	-- (No parent named: not a subbot handle.)
	expect(handles("@implementer look")).to_equal({})
	-- (The parent alone still names the bot.)
	expect(handles("@ada-lovelace look")).to_equal({ "ada-lovelace" })
end)

local function subbot_rows(current_bot: string?): { { any } }
	local rows = BotMention.section(BOTS, function(device: string?): string
		return device or ""
	end, SUBBOTS, current_bot)
	local found = {}
	for _, row in rows do
		if row.subbot then
			table.insert(found, { row.value, row.label, row.detail, row.bot, row.subbot })
		end
	end
	return found
end

test("the composer offers only this bot's subbots, by the subbot's own name", function()
	local found = subbot_rows("ada")
	expect(#found).to_be(1)
	-- (The value stays the full handle the engine resolves; the label is the
	-- subbot's own name, not its parent's handle in front.)
	expect(found[1][1]).to_be("ada-lovelace:implementer")
	expect(found[1][2]).to_be("@Implementer")
	expect(found[1][3]).to_be("Ada Lovelace")
	expect(found[1][4]).to_be("ada")
	expect(found[1][5]).to_be("implementer")
end)

test("another bot's subbots are never offered, and an ordinary chat offers none", function()
	expect(subbot_rows("pond")).to_equal({ { "pond:planner", "@Planner", "Pond", "pond", "planner" } })
	expect(subbot_rows(nil)).to_equal({})
	expect(subbot_rows("nobody")).to_equal({})
	-- (The bots themselves are still listed for every chat.)
	local rows = BotMention.section(BOTS, function(device: string?): string
		return device or ""
	end, SUBBOTS, "pond")
	local bots = {}
	for _, row in rows do
		if not row.subbot then
			table.insert(bots, row.value)
		end
	end
	expect(bots).to_equal({ "ada-lovelace", "pond", "away" })
end)

test("an offered subbot's value is inserted and named as a mention", function()
	local found = subbot_rows("ada")
	expect(handles("@" .. found[1][1] .. " have a look")).to_equal({ "ada-lovelace:implementer" })
end)

test("a name at a word's start, after punctuation, is a mention", function()
	expect(handles("please, (@pond) look")).to_equal({ "pond" })
	expect(handles("\"@pond\" look")).to_equal({ "pond" })
	expect(handles("@pond\n@ada-lovelace")).to_equal({ "pond", "ada-lovelace" })
end)


-- Which bots a message names: `M.completions.mentionable`, the composer's
-- half of the engine's `bot_mention` resolution (bot_mention.rs `mentions_in`
-- + `matches`). Run with `zgx test ui`.
--
-- What the composer offers under `@` is what the send hands over, and what the
-- send hands over is what the engine's `MentionBots` resolves — so this file
-- pins the composer to the engine's own readings: a `@` at a word's start,
-- separators and case set aside, a bot only where it runs, nothing for a
-- handle that names no bot.

local Completions = require("@app/screens/chat/completions")

local ADA = { id = "ada", name = "Ada Lovelace", handle = "ada-lovelace", device = "here", here = true }
local POND = { id = "pond", name = "Pond", handle = "pond", device = "here", here = true }
local AWAY = { id = "away", name = "Away", handle = "away", device = "other", here = false }
local BOTS = { ADA, POND, AWAY }

local function handles(draft: string): { string }
	local out = {}
	for _, m in Completions.mentionable(draft, BOTS) do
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

test("a name at a word's start, after punctuation, is a mention", function()
	expect(handles("please, (@pond) look")).to_equal({ "pond" })
	expect(handles("\"@pond\" look")).to_equal({ "pond" })
	expect(handles("@pond\n@ada-lovelace")).to_equal({ "pond", "ada-lovelace" })
end)

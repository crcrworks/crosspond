-- The read a conversation page makes as it opens (account/automations'
-- `follow_chat`), for tests/automations.test.luau: the call is recorded here
-- instead of asked, since this page has no engine behind it.
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local Automations = require("@account/automations")
local sessions = require("@account/sessions")

local calls = ui.state("calls", {} :: { string })
local function call(what: string)
	local list = table.clone(calls:peek())
	table.insert(list, what)
	calls:set(list)
end

-- A bot whose conversation is s2, and a person's chat that no bot's is.
sessions.now:set(({
	state = "ready",
	here = "mac",
	devices = { { id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true } },
	projects = {},
	chats = {
		{ id = "s2", title = "The bot's conversation", device = "mac", updated = 10, created = 1 },
		{ id = "chat-7", title = "A person's chat", device = "mac", updated = 9, created = 2 },
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
	bots = { { id = "ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "s2" } },
}) :: any)

-- The read itself, recorded: what the page asks for, and for which bot.
Automations.follow = function(bot: string?, _stamp: string)
	call(`follow:{bot or "?"}`)
end

-- The page opening on the bot's conversation, then on a person's chat.
Automations.follow_chat("s2")
Automations.follow_chat("chat-7")

return ui.column {
	p = "$space.4",
	ui.text("reads"),
}

-- Chained and multi-fork lane layouts on the shell fixture (issue #1171):
-- a fork of a right-hand fork, and 3rd/4th forks when both sides of the
-- source are already occupied. The host keeps fork rows flat under the root
-- (the source chat is named by each fork's own seam), so the nested fork is
-- a sibling row with `source_chat_id = "fa"` and a copied prefix containing
-- `fa`'s seam before its own.

local node = require("./shell_fixture")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")

local NOW = 1735000000
local BOT = "e58bfd24-ce78-4d7a-984d-8c1f3f8481bf"

local PREFIX = {
	{ id = "m1", role = "user", text = "Let's test chat forks", at = "11:41 AM", copy = "Let's test chat forks", ms = NOW * 1000 },
	{
		id = "m2",
		role = "assistant",
		text = "Sure — fork any message you like. Ask me if you need anything else.",
		model = "Opus",
		at = "11:41 AM",
		copy = "Sure — fork any message you like.",
		ms = NOW * 1000 + 60000,
		answers = "m1",
		blocks = { { id = "m2:t", kind = "text", text = "Sure — fork any message you like. Ask me if you need anything else." } },
	},
}

local FA_NEW = {
	{ id = "fa-new-user", role = "user", text = "Follow up on the right fork", at = "11:42 AM", copy = "Follow up on the right fork", ms = NOW * 1000 + 120000 },
	{
		id = "fa-new-reply", role = "assistant", text = "This reply lives only in the right fork.",
		model = "gemini-helium", at = "11:42 AM", copy = "This reply lives only in the right fork.",
		ms = NOW * 1000 + 180000, answers = "fa-new-user",
		blocks = { { id = "fa-new-reply:t", kind = "text", text = "This reply lives only in the right fork." } },
	},
}

local FC_NEW = {
	{ id = "fc-new-user", role = "user", text = "Nested fork question", at = "11:43 AM", copy = "Nested fork question", ms = NOW * 1000 + 240000 },
	{
		id = "fc-new-reply", role = "assistant", text = "This reply lives only in the nested fork.",
		model = "gemini-helium", at = "11:43 AM", copy = "This reply lives only in the nested fork.",
		ms = NOW * 1000 + 300000, answers = "fc-new-user",
		blocks = { { id = "fc-new-reply:t", kind = "text", text = "This reply lives only in the nested fork." } },
	},
}

local function clone_messages(list: { any }): { any }
	local out = {}
	for _, m in list do
		table.insert(out, table.clone(m))
	end
	return out
end

local function seam(id: string, source: string, source_title: string, entry: string): any
	return {
		id = `{id}-fork`, role = "fork", source_chat_id = source, source_title = source_title,
		fork_point_entry_id = entry, fork = { chat = source, title = source_title, entry = entry },
	}
end

local function chat(id: string, title: string, messages: { any }, unread: number?): any
	return {
		session = {
			id = id, state = "ready", title = title, project = "atlas",
			device = "mac", harness = "antigravity", agent = "antigravity", model = "gemini-helium",
			effort = "medium", access = "workspace-write", bot = BOT, bot_kind = "chat",
		},
		messages = messages,
		unread = unread,
	}
end

local function put(chats: { [string]: any }, id: string, value: any)
	chats[id] = value
end

local function seed(chats: { [string]: any }, child_specs: { any })
	put(chats, "a2", chat("a2", "Write the docs", clone_messages(PREFIX)))
	ui.shared("fixture.chats", {} :: any):set(chats)
	local now = table.clone(sessions.now:peek() :: any)
	local bots = table.clone(now.bots or {})
	local has_bot = false
	for _, b in bots do
		if b.id == BOT then
			has_bot = true
		end
	end
	if not has_bot then
		table.insert(bots, {
			id = BOT, name = "Tester", handle = "tester", device = "mac",
			here = true, backend = "antigravity",
		})
	end
	now.bots = bots
	local children = table.clone(now.children or {})
	children.a2 = {}
	for _, spec in child_specs do
		put(chats, spec.id, chat(spec.id, spec.title, spec.messages, 0))
		table.insert(children.a2, {
			id = spec.id, parent = "a2", title = spec.title, device = "mac",
			created = spec.created, updated = spec.created + 10, unread = 0,
		})
	end
	now.children = children
	ui.shared("fixture.chats", {} :: any):set(chats)
	sessions.now:set(now)
end

local function direct_messages(id: string, text: string, extra: { any }?): { any }
	local out = clone_messages(PREFIX)
	table.insert(out, seam(id, "a2", "Write the docs", "m2"))
	for _, m in extra or {} do
		table.insert(out, table.clone(m))
	end
	return out
end

local function empty_fork_new(id: string, created: number)
	return {
		id = id, title = `Fork {id}`, parent = "a2", created = created,
		messages = direct_messages(id, ""),
	}
end

ui.command {
	id = "forks_lanes_nested.setup_chain",
	title = "Fixture: root -> right fork -> fork of the right fork",
	run = function()
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		local fa_messages = direct_messages("fa", "", FA_NEW)
		local fc_messages = clone_messages(fa_messages)
		table.insert(fc_messages, seam("fc", "fa", "Fork right", "fa-new-reply"))
		for _, m in FC_NEW do
			table.insert(fc_messages, table.clone(m))
		end
		seed(chats, {
			{ id = "fa", title = "Fork right", created = 100, messages = fa_messages },
			{ id = "fc", title = "Fork of right", created = 200, messages = fc_messages },
		})
	end,
}

ui.command {
	id = "forks_lanes_nested.setup_chain_sides",
	title = "Fixture: nested fork of the right fork with both sides occupied",
	run = function()
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		local fa_messages = direct_messages("fa", "", FA_NEW)
		local fb_messages = direct_messages("fb", "")
		local fc_messages = clone_messages(fa_messages)
		table.insert(fc_messages, seam("fc", "fa", "Fork right", "fa-new-reply"))
		for _, m in FC_NEW do
			table.insert(fc_messages, table.clone(m))
		end
		seed(chats, {
			{ id = "fa", title = "Fork right", created = 100, messages = fa_messages },
			{ id = "fb", title = "Fork left", created = 200, messages = fb_messages },
			{ id = "fc", title = "Fork of right", created = 300, messages = fc_messages },
		})
	end,
}

ui.command {
	id = "forks_lanes_nested.setup_many3",
	title = "Fixture: three forks of the same message (both sides occupied)",
	run = function()
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		seed(chats, {
			empty_fork_new("fa", 100),
			empty_fork_new("fb", 200),
			empty_fork_new("fc", 300),
		})
	end,
}

ui.command {
	id = "forks_lanes_nested.setup_many4",
	title = "Fixture: four forks of the same message (both sides occupied)",
	run = function()
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		seed(chats, {
			empty_fork_new("fa", 100),
			empty_fork_new("fb", 200),
			empty_fork_new("fc", 300),
			empty_fork_new("fd", 400),
		})
	end,
}

for _, spec in {
	{ "open_root", "a2" },
	{ "open_right", "fa" },
	{ "open_left", "fb" },
	{ "open_nested", "fc" },
	{ "open_third", "fc" },
	{ "open_fourth", "fd" },
} do
	local name, id = spec[1], spec[2]
	ui.command {
		id = `forks_lanes_nested.{name}`,
		title = `Fixture: open {id}`,
		run = function()
			route.open_session(id)
		end,
	}
end

return node

-- Fork lanes beside a real-engine-shaped fork (copied prefix followed by the
-- fork seam, no new fork reply yet), on the shell fixture, for audit_shots and
-- the fork-lane layout regression tests.

local node = require("./shell_fixture")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")

local NOW = 1735000000

local MESSAGES = {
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
local SEAM = {
	id = "fa-fork", role = "fork", source_chat_id = "a2", source_title = "Write the docs",
	fork_point_entry_id = "m2", fork = { chat = "a2", title = "Write the docs", entry = "m2" },
}

local function clone_messages(list: { any }): { any }
	local out = {}
	for _, m in list do
		table.insert(out, table.clone(m))
	end
	return out
end

local function seed(messages: { any }, fork_title: string, extra: { any }?)
	local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
	chats.a2 = {
		session = {
			id = "a2", state = "ready", title = "Write the docs", project = "atlas",
			device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
		},
		messages = clone_messages(messages),
	}
	local fork_messages = clone_messages(messages)
	table.insert(fork_messages, SEAM)
	for _, m in extra or {} do
		table.insert(fork_messages, table.clone(m))
	end
	chats.fa = {
		session = {
			id = "fa", state = "ready", title = fork_title, project = "atlas",
			device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
		},
		messages = fork_messages,
	}
	ui.shared("fixture.chats", {} :: any):set(chats)
	local now = table.clone(sessions.now:peek() :: any)
	local children = table.clone(now.children or {})
	children.a2 = {
		{ id = "fa", parent = "a2", title = fork_title, device = "mac", created = 100, updated = 200, unread = 1 },
	}
	now.children = children
	sessions.now:set(now)
end

ui.command {
	id = "forks_lanes.setup",
	title = "Fixture: Write the docs with a seam-only fork beside it",
	run = function()
		seed(MESSAGES, "Sure — fork any message you like")
	end,
}

local LONG_TEXT = "了解、いつでもどうぞ！必要なら好きなメッセージからフォークしてみてください。何か確認してほしいことがあれば言ってください。"
local LONG_MESSAGES = {
	MESSAGES[1],
	{
		id = "m2",
		role = "assistant",
		text = LONG_TEXT,
		model = "Opus",
		at = "11:41 AM",
		copy = LONG_TEXT,
		ms = NOW * 1000 + 60000,
		answers = "m1",
		blocks = { { id = "m2:t", kind = "text", text = LONG_TEXT } },
	},
}

ui.command {
	id = "forks_lanes.setup_long",
	title = "Fixture: Write the docs with a longer seam-only fork reply beside it",
	run = function()
		seed(LONG_MESSAGES, "了解、いつでもどうぞ")
	end,
}

local FORK_NEW = {
	{
		id = "fa-new-user",
		role = "user",
		text = "Follow up on the fork",
		at = "11:42 AM",
		copy = "Follow up on the fork",
		ms = NOW * 1000 + 120000,
	},
	{
		id = "fa-new-reply",
		role = "assistant",
		text = "This new reply lives only in the fork branch.",
		model = "Opus",
		at = "11:42 AM",
		copy = "This new reply lives only in the fork branch.",
		ms = NOW * 1000 + 180000,
		answers = "fa-new-user",
		blocks = { { id = "fa-new-reply:t", kind = "text", text = "This new reply lives only in the fork branch." } },
	},
}

ui.command {
	id = "forks_lanes.setup_populated",
	title = "Fixture: Write the docs with a fork that has new messages after the seam",
	run = function()
		seed(MESSAGES, "Follow up on the fork", FORK_NEW)
	end,
}

ui.command {
	id = "forks_lanes.open_root",
	title = "Fixture: open the source chat",
	run = function()
		route.open_session("a2")
	end,
}

ui.command {
	id = "forks_lanes.open_fork",
	title = "Fixture: open the fork",
	run = function()
		route.open_session("fa")
	end,
}

return node

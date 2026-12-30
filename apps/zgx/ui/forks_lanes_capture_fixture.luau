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

ui.command {
	id = "forks_lanes.setup",
	title = "Fixture: Write the docs with a seam-only fork beside it",
	run = function()
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		chats.a2 = {
			session = {
				id = "a2", state = "ready", title = "Write the docs", project = "atlas",
				device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
			},
			messages = clone_messages(MESSAGES),
		}
		local fork_messages = clone_messages(MESSAGES)
		table.insert(fork_messages, SEAM)
		chats.fa = {
			session = {
				id = "fa", state = "ready", title = "Sure — fork any message you like", project = "atlas",
				device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
			},
			messages = fork_messages,
		}
		ui.shared("fixture.chats", {} :: any):set(chats)
		local now = table.clone(sessions.now:peek() :: any)
		local children = table.clone(now.children or {})
		children.a2 = {
			{ id = "fa", parent = "a2", title = "Sure — fork any message you like", device = "mac", created = 100, updated = 200, unread = 1 },
		}
		now.children = children
		sessions.now:set(now)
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

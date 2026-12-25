-- Two freshly empty fork lanes (one left, one right) on the shell fixture,
-- with a send that appends the prompt and its reply to the fork's transcript
-- as the host would. Used for fork-lane navigation, sending and screenshot
-- regressions (issue #1155).

local node = require("./shell_fixture")
local sessions = require("@account/sessions")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")

local NOW = 1735000000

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

local function clone_messages(list: { any }): { any }
	local out = {}
	for _, m in list do
		table.insert(out, table.clone(m))
	end
	return out
end

local FORK_NEW = {
	{ id = "fb-new-user", role = "user", text = "hi", at = "11:42 AM", copy = "hi", ms = NOW * 1000 + 120000 },
	{
		id = "fb-new-reply", role = "assistant", text = "はーい！問題なく返せます。続きのテストどうぞ！",
		model = "Opus", at = "11:42 AM", copy = "はーい！問題なく返せます。続きのテストどうぞ！",
		ms = NOW * 1000 + 180000, answers = "fb-new-user",
		blocks = { { id = "fb-new-reply:t", kind = "text", text = "はーい！問題なく返せます。続きのテストどうぞ！" } },
	},
}

local function fork_messages(id: string, extra: { any }?): { any }
	local out = clone_messages(PREFIX)
	table.insert(out, {
		id = `{id}-fork`, role = "fork", source_chat_id = "a2", source_title = "Write the docs",
		fork_point_entry_id = "m2", fork = { chat = "a2", title = "Write the docs", entry = "m2" },
	})
	for _, m in extra or {} do
		table.insert(out, table.clone(m))
	end
	return out
end

local function seed(left_extra: { any }?)
	local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
	chats.a2 = {
		session = {
			id = "a2", state = "ready", title = "Write the docs", project = "atlas",
			device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
		},
		messages = clone_messages(PREFIX),
	}
	chats.fa = {
		session = {
			id = "fa", state = "ready", title = "Fork right", project = "atlas",
			device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
		},
		messages = fork_messages("fa"),
	}
	chats.fb = {
		session = {
			id = "fb", state = "ready", title = "Fork left", project = "atlas",
			device = "mac", harness = "codex", model = "codex/opus", effort = "high", access = "full",
		},
		messages = fork_messages("fb", left_extra),
	}
	ui.shared("fixture.chats", {} :: any):set(chats)
	local now = table.clone(sessions.now:peek() :: any)
	local children = table.clone(now.children or {})
	children.a2 = {
		{ id = "fa", parent = "a2", title = "Fork right", device = "mac", created = 100, updated = 200, unread = 0 },
		{ id = "fb", parent = "a2", title = "Fork left", device = "mac", created = 200, updated = 210, unread = 0 },
	}
	now.children = children
	sessions.now:set(now)
end

ui.command {
	id = "forks_lanes_nav.setup",
	title = "Fixture: Write the docs with two empty fork lanes",
	run = function()
		seed(nil)
	end,
}

ui.command {
	id = "forks_lanes_nav.setup_tall",
	title = "Fixture: Write the docs with a tall transcript and two fork lanes",
	run = function()
		seed(nil)
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		local root = table.clone(chats.a2)
		local msgs = clone_messages(PREFIX)
		for i = 1, 24 do
			local prompt = `tall-{i}-user`
			local reply = `tall-{i}-reply`
			local text = `Vertical scrolling stays in the transcript, row {i}. This reply is long enough to give the conversation plenty of height to scroll through.`
			table.insert(msgs, {
				id = prompt, role = "user", text = `Prompt {i}: scroll this conversation vertically.`, at = "11:43 AM",
				copy = `Prompt {i}: scroll this conversation vertically.`, ms = NOW * 1000 + i * 1000,
			})
			table.insert(msgs, {
				id = reply, role = "assistant", text = text, model = "Opus", at = "11:43 AM", copy = text,
				ms = NOW * 1000 + i * 1000 + 1, answers = prompt,
				blocks = { { id = `{reply}:t`, kind = "text", text = text } },
			})
		end
		root.messages = msgs
		chats.a2 = root
		ui.shared("fixture.chats", {} :: any):set(chats)
	end,
}

ui.command {
	id = "forks_lanes_nav.setup_populated_left",
	title = "Fixture: Write the docs with the left fork populated",
	run = function()
		seed(FORK_NEW)
	end,
}

ui.command {
	id = "forks_lanes_nav.open_root",
	title = "Fixture: open the source chat",
	run = function()
		route.open_session("a2")
	end,
}

ui.command {
	id = "forks_lanes_nav.open_left",
	title = "Fixture: open the left fork",
	run = function()
		route.open_session("fb")
	end,
}

-- A send appends the prompt and an immediate reply to that chat's messages
-- (as the host's transcript does), while keeping the shell fixture's
-- `fixture_sent` record.
local original_send = store.send
store.send = function(req: any): any
	local p = original_send(req)
	local id = req.session
	if id then
		local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
		local chat = chats[id]
		if chat then
			local next_chat = table.clone(chat)
			local msgs = table.clone(chat.messages or {})
			local n = #msgs
			local prompt = `sent-{id}-{n}`
			local reply = `reply-{id}-{n}`
			table.insert(msgs, { id = prompt, role = "user", text = req.text, at = "12:00 PM", copy = req.text })
			table.insert(msgs, {
				id = reply, role = "assistant", text = `Reply in {id}: {req.text}`,
				model = "Opus", at = "12:01 PM", answers = prompt,
				blocks = { { id = `{reply}:t`, kind = "text", text = `Reply in {id}: {req.text}` } },
			})
			next_chat.messages = msgs
			chats[id] = next_chat
			ui.shared("fixture.chats", {} :: any):set(chats)
		end
	end
	return p
end

return node

-- Faithful reproduction of chat 06abc626-3e9f-4796-9120-fbd1db47c2bc and its
-- two real forks, extracted from ~/.zeron/profiles/local/docs.sqlite3:
--
--   root   06abc626-3e9f-4796-9120-fbd1db47c2bc  "チャットフォークのテストをします"
--   child  e6caf5a9-a33a-49d5-968d-253adc307c7c  fork at 1428d533… (right, empty)
--   child  f16aa69e-22d3-44ec-9bec-61f223e2cffa  fork at 9f90a5ff… (left, populated)
--
-- The assistant reply 1428d533 carries a real reasoning part before its text;
-- the host turns that into a `tools` group holding one prose thought, which
-- ds/activity folds to four lines. The fork seam and all four post-seam rows
-- of f16aa69e are the real entries (the deltas in snapshot_deltas were merged
-- into the checkpoint before extracting). The seam's sourceTitle is the root
-- title; the older empty fork's seam still says "Tester 11" as it does in the
-- database.

local node = require("./shell_fixture")
local sessions = require("@account/sessions")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")

local ROOT = "06abc626-3e9f-4796-9120-fbd1db47c2bc"
local EMPTY = "e6caf5a9-a33a-49d5-968d-253adc307c7c"
local FULL = "f16aa69e-22d3-44ec-9bec-61f223e2cffa"
local BOT = "e58bfd24-ce78-4d7a-984d-8c1f3f8481bf"
local ROOT_TITLE = "チャットフォークのテストをします"
local FULL_TITLE = "チャットフォークのテスト"

local M1 = "914deca6-de23-43fb-a4f7-fd12633839f1"
local M2 = "1428d533-d5b7-425b-ae6c-f959aa8a1541"
local M3 = "7ffa88b6-5f14-4eed-8a04-e0e617feac94"
local M4 = "9f90a5ff-7bad-47f9-83bf-cd9b2af87894"
local F1 = "2772982e-26d4-45b3-8213-07383f118c2c"
local F2 = "eccb7a08-c05d-4990-879a-5dea410d5d7a"
local F3 = "45f59448-7130-4ae5-b498-21dcee17987b"
local F4 = "0424c01f-f63d-4c9b-91f9-afdeb1e36b99"

local THOUGHT = "Chat fork functionality requested for testing. System checks confirm nominal operation with no errors detected."
local M2_TEXT = "了解、いつでもどうぞ！必要なら好きなメッセージからフォークしてみてください。何か確認してほしいことがあれば言ってください。"
local M4_TEXT = "はーい！何かお手伝いできることありますか？"
local F2_TEXT = "はーい！問題なく返せてます。続きのテストどうぞ！"
local F4_TEXT = "Hey! I'm here, all good. What are we testing?"

local function user(id: string, text: string, ms: number): any
	return { id = id, role = "user", text = text, at = "11:41 AM", copy = text, ms = ms }
end

local function reply(id: string, text: string, ms: number, answers: string, blocks: { any }): any
	return {
		id = id,
		role = "assistant",
		text = text,
		model = "gemini-helium",
		at = "11:41 AM",
		copy = text,
		ms = ms,
		answers = answers,
		blocks = blocks,
	}
end

local M1_ROW = user(M1, "チャットフォークのテストをします", 1798123273663)
local M2_ROW = reply(M2, M2_TEXT, 1798123273722, M1, {
	{
		id = `g:r0`,
		kind = "tools",
		summary = "Thought process",
		tools = {
			{ id = "r0", kind = "thought", verb = "Thought process", call = THOUGHT, prose = true },
		},
	},
	{ id = "t1", kind = "text", text = M2_TEXT },
})
local M3_ROW = user(M3, "hi", 1798123293743)
local M4_ROW = reply(M4, M4_TEXT, 1798123293825, M3, {
	{ id = "t0", kind = "text", text = M4_TEXT },
})

local PREFIX_2 = { M1_ROW, M2_ROW }
local PREFIX_4 = { M1_ROW, M2_ROW, M3_ROW, M4_ROW }

local FORK_NEW = {
	user(F1, "hi", 1798185522980),
	reply(F2, F2_TEXT, 1798185523001, F1, {
		{ id = "t0", kind = "text", text = F2_TEXT },
	}),
	user(F3, "hello?", 1798189813291),
	reply(F4, F4_TEXT, 1798189813317, F3, {
		{ id = "t0", kind = "text", text = F4_TEXT },
	}),
}

local function clone_messages(list: { any }): { any }
	local out = {}
	for _, m in list do
		local copy = table.clone(m)
		if m.blocks then
			local blocks = {}
			for _, b in m.blocks do
				local bc = table.clone(b)
				if b.tools then
					local tools = {}
					for _, t in b.tools do
						table.insert(tools, table.clone(t))
					end
					bc.tools = tools
				end
				table.insert(blocks, bc)
			end
			copy.blocks = blocks
		end
		table.insert(out, copy)
	end
	return out
end

local function session(id: string, title: string?): any
	return {
		id = id,
		state = "ready",
		title = title,
		project = "atlas",
		device = "mac",
		harness = "antigravity",
		agent = "antigravity",
		model = "gemini-helium",
		effort = "medium",
		access = "workspace-write",
		bot = BOT,
		bot_kind = "chat",
	}
end

local function seed()
	local chats = table.clone(ui.shared("fixture.chats", {} :: any):peek() or {})
	chats[ROOT] = { session = session(ROOT, ROOT_TITLE), messages = clone_messages(PREFIX_4) }

	local empty_messages = clone_messages(PREFIX_2)
	table.insert(empty_messages, {
		id = `fork:{EMPTY}`,
		role = "fork",
		source_chat_id = ROOT,
		source_title = "Tester 11",
		fork_point_entry_id = M2,
		fork = { chat = ROOT, title = "Tester 11", entry = M2 },
		at = "11:41 AM",
	})
	chats[EMPTY] = { session = session(EMPTY, nil), messages = empty_messages }

	local full_messages = clone_messages(PREFIX_4)
	table.insert(full_messages, {
		id = `fork:{FULL}`,
		role = "fork",
		source_chat_id = ROOT,
		source_title = ROOT_TITLE,
		fork_point_entry_id = M4,
		fork = { chat = ROOT, title = ROOT_TITLE, entry = M4 },
		at = "11:41 AM",
	})
	for _, m in clone_messages(FORK_NEW) do
		table.insert(full_messages, m)
	end
	chats[FULL] = { session = session(FULL, FULL_TITLE), messages = full_messages }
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
			id = BOT,
			name = "Tester",
			handle = "tester",
			device = "mac",
			here = true,
			backend = "antigravity",
		})
	end
	now.bots = bots

	local chat_rows = {}
	for _, c in now.chats or {} do
		if c.id ~= ROOT and c.id ~= EMPTY and c.id ~= FULL then
			table.insert(chat_rows, c)
		end
	end
	table.insert(chat_rows, {
		id = ROOT,
		title = ROOT_TITLE,
		project = "atlas",
		device = "mac",
		harness = "antigravity",
		agent = "antigravity",
		model = "gemini-helium",
		bot = BOT,
		bot_kind = "chat",
		created = 1798123273,
		updated = 1798123300,
		empty = false,
		unread = 0,
	})
	table.insert(chat_rows, {
		id = EMPTY,
		title = nil,
		parent = ROOT,
		project = "atlas",
		device = "mac",
		harness = "antigravity",
		agent = "antigravity",
		model = "gemini-helium",
		bot = BOT,
		bot_kind = "chat",
		created = 1798123281,
		updated = 1798123282,
		empty = false,
		unread = 0,
	})
	table.insert(chat_rows, {
		id = FULL,
		title = FULL_TITLE,
		parent = ROOT,
		project = "atlas",
		device = "mac",
		harness = "antigravity",
		agent = "antigravity",
		model = "gemini-helium",
		bot = BOT,
		bot_kind = "chat",
		created = 1798184839,
		updated = 1798189814,
		empty = false,
		unread = 0,
	})
	now.chats = chat_rows

	local children = table.clone(now.children or {})
	children[ROOT] = {
		{
			id = EMPTY,
			parent = ROOT,
			device = "mac",
			project = "atlas",
			title = nil,
			created = 1798123281,
			updated = 1798123282,
			unread = 0,
		},
		{
			id = FULL,
			parent = ROOT,
			device = "mac",
			project = "atlas",
			title = FULL_TITLE,
			created = 1798184839,
			updated = 1798189814,
			unread = 0,
		},
	}
	now.children = children
	sessions.now:set(now)
end

ui.command {
	id = "forks_real.setup",
	title = "Fixture: real chat 06abc626 with populated left and empty right fork lanes",
	run = function()
		seed()
	end,
}

ui.command {
	id = "forks_real.open_root",
	title = "Fixture: open chat 06abc626 (root)",
	run = function()
		route.open_session(ROOT)
	end,
}

ui.command {
	id = "forks_real.open_left",
	title = "Fixture: open f16aa69e (populated left fork)",
	run = function()
		route.open_session(FULL)
	end,
}

ui.command {
	id = "forks_real.open_right",
	title = "Fixture: open e6caf5a9 (empty right fork)",
	run = function()
		route.open_session(EMPTY)
	end,
}

-- Sending to a lane appends the prompt and an immediate reply to that chat,
-- as the host's transcript does, while keeping the shell fixture's sent record.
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
			local prompt_id = `sent-{id}-{n}`
			local reply_id = `reply-{id}-{n}`
			table.insert(msgs, user(prompt_id, req.text, 1798190000000 + n * 60000))
			table.insert(msgs, reply(reply_id, `Reply in {id}: {req.text}`, 1798190000000 + n * 60000 + 3000, prompt_id, {
				{ id = `{reply_id}:t`, kind = "text", text = `Reply in {id}: {req.text}` },
			}))
			next_chat.messages = msgs
			chats[id] = next_chat
			ui.shared("fixture.chats", {} :: any):set(chats)
		end
	end
	return p
end

return node

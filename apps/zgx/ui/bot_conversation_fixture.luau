-- A bot's own conversation, as issue #55 draws it (ds/transcript →
-- ds/speaker_card): the person's prompt, Ada's reply — its thought, its work
-- and its one working state in one card — and an answer posted back by a bot
-- this chat named.
--
-- The machinery around it is backstage (issue #57, ds/backstage): a thread's
-- result, Crosspond's wake of a settled child, and one result that failed: it
-- arrives open, in the warning ink, saying so.
--
-- Mail from another bot is not backstage (issue #112): Pond's `[message from
-- Pond]` and `[reply from Pond]` are Pond's own speaker cards, on the page by
-- default, each opening the turn the reply under it goes on in.
--
-- The rows' rhythm is issue #81's: a row opens a turn at 16, and a reply that
-- goes on in a turn already opened keeps a smaller gap (8) above it.
--
-- The rows are the engine's own: every row says who spoke (`speaker`) and
-- which turn it is in (`turn`), and the machinery says only its fields
-- (`notice`), never words to parse: `chat.rs` `message_in`.
--
-- `test_bot_card_streaming`: Ada's reply is being written (its work live, its
-- working state in the card), else settled. `test_bot_card_last_streaming`:
-- the conversation's last reply is being written, so settling it exercises
-- the lane a reply keeps. `test_bot_card_scroll`: the conversation's length,
-- for a view whose rows move.
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local T = require("@ds/transcript")

local streaming = ui.state("test_bot_card_streaming", false)
local last_streaming = ui.state("test_bot_card_last_streaming", false)
-- (What the outbound mail row opened: the chat id and its title, so a test can
-- see the target-chat link reach the app's own open-chat seam.)
local opened = ui.state("test_bot_open_chat", "")

local REPLY = [[The parser fix is in, and the fuzz run that failed yesterday passes.

**What changed:**
- `parse_label` reads the bracket's inner text in one pass, so a `]` inside a quoted name no longer closes it.
- The fixture at `crates/proto/fixtures/labels.json` carries the two cases that broke.

```rust
fn parse_label(text: &str) -> Option<(String, &str)> {
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    Some((inner.to_owned(), text))
}
```

Nothing else moved: the runner's golden files are byte-identical.]]

local function groups(live: boolean): { any }
	return {
		{
			id = "g:t1",
			kind = "tools",
			summary = "Thought process",
			live = live,
			tools = {
				{
					id = "t1",
					kind = "thought",
					verb = "Thought process",
					call = "The fuzz case is a label with a bracket in the name.",
					prose = true,
				},
			},
		},
		{
			id = "g:t2",
			kind = "tools",
			summary = "Ran 2 commands",
			live = live,
			tools = {
				{ id = "t2", kind = "exec", verb = "Ran", target = "cargo test -p zeron-proto labels" },
				{ id = "t3", kind = "exec", verb = "Ran", target = "cargo run -p zeron-fuzz -- --seed 41" },
			},
		},
	}
end

-- Its reply as the host gives it: its words, then the work it did.
local function tale(live: boolean): { any }
	local blocks = groups(live)
	if not live then
		table.insert(blocks, 1, { id = "p1", kind = "text", text = REPLY })
	end
	return blocks
end

local messages = ui.computed(function(): { any }
	local live = streaming:get()
	local last_live = last_streaming:get()
	return {
		{
			id = "p1",
			role = "user",
			text = "Morning, Ada. Did the parser fix land?",
			at = "9:02 AM",
			copy = "Morning, Ada. Did the parser fix land?",
			speaker = { kind = "person" },
			turn = "p1",
		},
		{
			id = "n1",
			role = "notice",
			text = "",
			notice = { kind = "result", about = "pond parser" },
			-- (What the bot was given to read, folded under the row until the
			-- reader opens it — never parsed from the row's words.)
			detail = "A thread you started finished.\n\n<result thread=\"t4\" chat=\"c4\" status=\"completed\" title=\"pond parser\">\nAll green: the parser reads brackets in one pass.\n</result>",
			group = "result:pond parser",
			speaker = { kind = "system" },
			turn = "n1",
			at = "9:04 AM",
		},
		{
			id = "a1",
			role = "assistant",
			text = "",
			blocks = tale(live),
			streaming = live,
			started = ui.now() / 1000,
			at = if live then nil else "9:05 AM",
			copy = if live then nil else REPLY,
			speaker = { kind = "bot", id = "Ada" },
			-- (The wake (n1) is the row that opened this turn: `publish_messages`
			-- takes the turn from the newest user-role entry, and a wake is one.)
			turn = "n1",
		},
		{
			id = "p2",
			role = "user",
			text = "Ada — the fixture needs the new name, and the notes are stale.",
			at = "9:10 AM",
			copy = "Ada — the fixture needs the new name, and the notes are stale.",
			speaker = { kind = "bot", name = "Pond" },
			mail = "message",
			turn = "p2",
		},
		{
			id = "a2",
			role = "assistant",
			text = "On it: the fixture renamed, the notes brought up to date.",
			at = "9:11 AM",
			copy = "On it: the fixture renamed, the notes brought up to date.",
			speaker = { kind = "bot", id = "Ada" },
			turn = "p2",
		},
		{
			-- (Issue #580: the outbound half. Ada wrote to Pond, and the row is
			-- Ada's own card saying so — the words, who received them, and the
			-- chat they landed in. It stands before Pond's reply, as the
			-- exchange reads.)
			id = "s1",
			role = "bot",
			text = "Did the rename reach the notes?",
			at = "9:13 AM",
			copy = "Did the rename reach the notes?",
			bot = { id = "Ada", name = "Ada" },
			sent = { bot = "Pond", bot_id = "pond", chat = "bot-pond-notes", title = "Pond notes", mail = "message" },
			turn = "s1",
		},
		{
			id = "p3",
			role = "user",
			text = "Ping — anything else on the parser?",
			at = "9:14 AM",
			copy = "Ping — anything else on the parser?",
			speaker = { kind = "bot", name = "Pond" },
			mail = "reply",
			turn = "p3",
		},
		{
			id = "a3",
			role = "assistant",
			text = "No: it's done, and the notes say how the bracket is read now.",
			at = "9:15 AM",
			copy = "No: it's done, and the notes say how the bracket is read now.",
			speaker = { kind = "bot", id = "Ada" },
			turn = "p3",
		},
		{
			-- (An answer posted back into this chat: the bot this chat named,
			-- and the handle that named it — the one note a card keeps.)
			id = "b1",
			role = "bot",
			text = "Named here, so: the notes are updated too.",
			at = "9:16 AM",
			copy = "Named here, so: the notes are updated too.",
			bot = { id = "Umi", name = "Umi", handle = "ada" },
			turn = "p3",
		},
		{
			-- (Crosspond's wake: its child came back, so the conversation goes
			-- on. A compact row naming what came back; nothing of it is the
			-- person's or Ada's speech.)
			id = "n2",
			role = "wake",
			text = "",
			notice = {
				kind = "results",
				tasks = { { id = "t7", title = "the notes sweep", chat = "c7", status = "done" } },
				open = 0,
			},
			detail = "A thread you started finished.\n\n<result thread=\"t7\" chat=\"c7\" status=\"completed\" title=\"the notes sweep\">\nEvery note is current now.\n</result>",
			group = "delegation",
			speaker = { kind = "system" },
			turn = "n2",
			at = "9:20 AM",
		},
		{
			id = "a4",
			role = "assistant",
			text = "Notes are swept; nothing else pending.",
			at = "9:21 AM",
			copy = "Notes are swept; nothing else pending.",
			speaker = { kind = "bot", id = "Ada" },
			turn = "n2",
		},
		{
			-- (A thread that failed is the person's to know about: it arrives
			-- open, marked as needing them.)
			id = "n3",
			role = "notice",
			text = "",
			notice = { kind = "result", about = "the migration" },
			detail = "A thread you started failed.\n\n<result thread=\"t9\" chat=\"c9\" status=\"failed\" title=\"the migration\">\nThe schema dump timed out.\n</result>",
			group = "result:the migration",
			attention = true,
			speaker = { kind = "system" },
			turn = "n3",
			at = "9:22 AM",
		},
		{
			id = "a5",
			role = "assistant",
			text = "The migration failed at the schema dump; I'll try it again narrower.",
			streaming = last_live,
			at = if last_live then nil else "9:23 AM",
			copy = if last_live then nil else "The migration failed at the schema dump; I'll try it again narrower.",
			speaker = { kind = "bot", id = "Ada" },
			turn = "n3",
		},
	}
end)

return ui.column {
	w_full = true,
	h_full = true,
	-- (Made as a component, as a mounted screen would be.)
	ui.presence(function(): string
		return "one"
	end, function(): Node
		-- Ada's conversation: its speaker is the row's bot, as the chat's own
		-- `botId` names it (screens/chat/session resolves it the same way).
		return T.Transcript {
			messages = messages,
			measure = 760,
			-- (Answerable as a real chat's transcript is: every settled row
			-- offers its Reply in its lane. Issue #293.)
			on_reply = function() end,
			-- (The target-chat link's way out: the app opens a chat from the
			-- transcript through this seam.)
			open_sender = function(chat: string, title: string)
				opened:set(`{chat}|{title}`)
			end,
			speaker = function(): T.Speaker?
				return { kind = "bot", id = "Ada", name = "Ada", handle = "ada" }
			end,
		}
	end),
}

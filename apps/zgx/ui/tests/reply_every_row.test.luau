-- Every entry can be answered (issue #293): not only a person's words and a
-- bot's replies, but a thought process's own lines, the tools they ran, and
-- the machinery's rows around them — a notice, a wake, the seam a chat moved
-- agents at. Each answers with the same affordance (Reply in its lane, or in
-- its own line for a tool or a thought) and quotes itself as the app draws
-- it: a tool says what it ran, a thought says its words, a notice says what
-- it says — never an empty text, never a call's input dumped.
--
-- On ui/chat_fixture.luau: r1 (a settled reply with its work), s2 (Short
-- chat, and its backstage rows), s6 (Switched agents).

local function open(chat: string): any
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command(`go_{chat}`)
	app:frames(30)
	return app
end

-- A message's right-click menu: Reply and Mark unread, opened where asked.
local function menu(app: any, target: string, pick: string)
	app:right_click(target)
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
	app:click(`role:menuitem "{pick}"`)
	app:wait("#no-such-node", { timeout_ms = 300 })
	app:frames(5)
end

test("a tool call offers Reply, quoted as the line it ran", function()
	local app = open("r1")
	-- (Its work opens to its rows, as a reader opens it.)
	app:click('role:button ~"Ran 2 commands"')
	app:frames(30)
	-- (The reply is settled; no Reply is drawn directly on the line or lane.)
	expect(app:has(".message-reply-action")).to_be(false)
	expect(app:has(".activity-reply-action")).to_be(false)
	app:hover('role:button ~"Ran cargo test"')
	app:frames(10)
	expect(app:count(".activity-reply-action")).to_be(0)
	menu(app, 'role:button ~"Ran cargo test"', "Reply")
	app:frames(20)
	-- Pinned over the draft: the agent, and the line's own words.
	expect(app:has('.composer-reply >> ~"Replying to the agent"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Ran cargo test”"')).to_be(true)
	-- Sent, it answers the entry the tool stands in (t1), quoted as the line.
	app:type('role:textbox "Message"', "That one failed?")
	app:key("Enter")
	app:frames(30)
	expect(app:state("calls")).to_contain("reply:t1|assistant|-|Ran cargo test")
	expect(app:error()).to_be(nil)
end)

test("a thought's line offers Reply, quoted as its words", function()
	local app = open("s6")
	-- The reply footer lanes make the conversation taller; bring the first
	-- reply (its thought process) into view before opening it.
	app:scroll("#transcript", -3000)
	app:frames(10)
	app:click('role:button ~"Thought process"')
	app:frames(30)
	expect(app:error()).to_be(nil)
	expect(app:has('~"Reading the frame"')).to_be(true)
	expect(app:has(".activity-reply-action")).to_be(false)
	app:hover('~"Reading the frame"')
	app:frames(10)
	expect(app:count(".activity-reply-action")).to_be(0)
	menu(app, '~"Reading the frame"', "Reply")
	app:frames(20)
	-- The words as prose: its markers are not quoted, nor the whole thought.
	expect(app:has('.composer-reply >> ~"Replying to the agent"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Reading the frame Layout runs twice a frame."')).to_be(true)
	expect(app:has('.composer-reply >> ~"**"')).to_be(false)
	app:type('role:textbox "Message"', "Why layout twice?")
	app:key("Enter")
	app:frames(30)
	expect(app:state("calls")).to_contain("reply:f1|assistant|-|Reading the frame")
	expect(app:error()).to_be(nil)
end)

test("the seam a chat moved agents at offers Reply, quoted as its sentence", function()
	local app = open("s6")
	app:hover('~"Switched from Claude Code to Codex"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(false)
	menu(app, '~"Switched from Claude Code to Codex"', "Reply")
	app:frames(20)
	-- The machinery's row reads as a notice, and says its own sentence (its
	-- text is empty: the quote comes from its fields).
	expect(app:has('.composer-reply >> ~"Replying to a notice"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Switched from Claude Code to Codex”"')).to_be(true)
	app:type('role:textbox "Message"', "Pick it up there.")
	app:key("Enter")
	app:frames(30)
	expect(app:state("calls")).to_contain("reply:switch:1|system|-|Switched from Claude Code to Codex")
	expect(app:error()).to_be(nil)
end)

test("a finished-thread notice uses Open thread instead of Reply", function()
	local app = open("s2")
	app:command("notice_ran")
	app:frames(30)
	app:hover('~"The parser audit finished"')
	app:frames(10)
	expect(app:has('.message-backstage >> role:button "Open thread"')).to_be(true)
	-- Counted over the whole page: Reply's mechanical overlay is a sibling of
	-- the backstage row, never a descendant of it.
	expect(app:count(".message-reply-action")).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("a wake offers Reply, quoted from its own fields", function()
	local app = open("s2")
	app:command("delegated_woke")
	app:frames(30)
	app:hover('~"3 threads came back"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(false)
	menu(app, '~"3 threads came back"', "Reply")
	app:frames(20)
	expect(app:has('.composer-reply >> ~"“3 threads came back”"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("mail from another bot offers Reply, answered as its sender and its words", function()
	local app = open("z1")
	-- (Pond wrote here: the row is Pond's speaker card, not the person's bubble.)
	expect(app:has('.message-bot-speech >> "Pond"')).to_be(true)
	app:hover('.message-bot-speech >> ~"the fixture needs the new name"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(false)
	menu(app, '.message-bot-speech >> ~"the fixture needs the new name"', "Reply")
	app:frames(20)
	-- (The sender's name, and the words as they were said: not the
	-- conversation's own bot, which is what a target read off `role` alone —
	-- a mail row is a `user` role whose speaker is the sender — would name.)
	expect(app:has('.composer-reply >> ~"Replying to Pond"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Ada — the fixture needs the new name, and the notes are stale.”"')).to_be(true)
	app:type('role:textbox "Message"', "How did it fail?")
	app:key("Enter")
	app:frames(30)
	expect(app:state("calls")).to_contain("reply:q2|assistant|Pond|Ada — the fixture needs the new name, and the notes are stale.")
	expect(app:error()).to_be(nil)
end)

test("a reply watched while it streams offers Reply once it settles", function()
	local app = open("s2")
	-- Its row is made while the reply is written: the one message a person
	-- most wants to answer is the one on screen as it arrives.
	app:command("start_reply")
	app:frames(30)
	app:command("stream_words")
	app:frames(20)
	app:hover('~"Here is a longer"')
	app:frames(10)
	-- Still being written: no settled text to quote, so no menu.
	expect(app:has(".message-reply-action")).to_be(false)
	-- Settled where it stands — the row is kept, its entry changed — and the
	-- right-click menu offers Reply (issue #400: the gate was read as its row
	-- was built, so a row watched being written never offered one, however
	-- long ago it finished).
	app:command("end_reply")
	app:frames(30)
	expect(app:has('~"Here is a longer"')).to_be(true)
	app:hover('~"Here is a longer"')
	app:frames(10)
	expect(app:has(".message-reply-action")).to_be(false)
	menu(app, '~"Here is a longer"', "Reply")
	app:frames(20)
	expect(app:has('.composer-reply >> ~"Replying to the agent"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a tool line inside a reply being written offers Reply once it settles", function()
	local app = open("s2")
	-- Its work, opened to its rows while the reply is still being written:
	-- the line is made in the stream, which is the row #400 was about.
	app:command("start_reply")
	app:frames(30)
	app:command("stream_words")
	app:frames(20)
	app:command("add_tool")
	app:frames(20)
	app:click('role:button ~"Ran 1 command"')
	app:frames(30)
	app:hover('role:button ~"Ran cargo test"')
	app:frames(10)
	-- (The same gate the reply's own menu takes: a line inside words still
	-- arriving has nothing settled to quote, so its menu offers none.)
	expect(app:count(".activity-reply-action")).to_be(0)
	-- Settled where it stands, with no new hover: `ds/activity` reads the
	-- gate as the line draws (`reply_allowed`), so the line's menu offers
	-- Reply the moment the reply it stands in has one (issue #400).
	app:command("end_reply")
	app:frames(30)
	expect(app:count(".activity-reply-action")).to_be(0)
	menu(app, 'role:button ~"Ran cargo test"', "Reply")
	app:frames(20)
	-- (Answered as the line it is: what it ran, not a call's input dumped.)
	expect(app:has('.composer-reply >> ~"Replying to the agent"')).to_be(true)
	expect(app:has('.composer-reply >> ~"“Ran cargo test”"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

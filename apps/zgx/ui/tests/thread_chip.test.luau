-- The threads a bot's turn started, on the bot's own message (issue #234,
-- #256): a chip each, at the foot of the reply that handed the work out,
-- that names the thread, says how it stands in ds/status's language, and
-- opens the thread's child chat as the tray's rows and the sidebar's archive
-- do. The work is the bot's, so the chips never stand on the prompt it
-- answered. Settled threads keep their chips — the transcript is the record
-- of what was handed out — and a thread whose turn has no reply in the
-- transcript has none.
--
-- The threads are the store's (`account/bot_threads`), seeded here as the
-- engine's `ListBotThreads` would list them (ui/chat_fixture.luau): its s2
-- prompt "Hello there" (`x1`) opened the turn and the bot's reply `x2`
-- answers it, so the chips are on that reply.

test("the bot's message shows a chip per thread its turn started, and the prompt none", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:frames(30)
	-- (One chip each, in the order they were spawned, on the bot's reply.)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(3)
	expect(app:has('.message-assistant >> role:button "Open thread Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:has('.message-assistant >> role:button "Open thread Measure the transcript\'s layout"')).to_be(true)
	-- (A thread with no title of its own: its brief's first line stands in.)
	expect(app:has('.message-assistant >> role:button "Open thread Check the release notes"')).to_be(true)
	-- (Not on the person's prompt: it asked, the bot handed the work out.)
	expect(app:count(".message-user >> .message-thread-chip")).to_be(0)
	-- (Its turn (`t9`) is no message here: no chip for it either.)
	expect(app:has('~"Sweep the night\'s automations"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a turn the bot wrote twice keeps the chips under its first reply", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:command("thread_chips_continued")
	app:frames(30)
	-- (The same turn's second reply doesn't repeat them: one handing out.)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(3)
	-- (And it is still there to open, wherever the reader looks.)
	expect(app:has('role:button "Open thread Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a chip says how its thread stands", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:frames(30)
	-- (Working is the ring's own word, as the pane's rows read it.)
	expect(app:has('#thread-chip-bt1 >> ~"Working"')).to_be(false)
	expect(app:has('#thread-chip-bt2 >> ~"Awaiting Input"')).to_be(true)
	-- (Settled before the page was made: it says so, and stays.)
	expect(app:has('#thread-chip-bt3 >> ~"Done"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a chip opens its thread's child chat", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:frames(30)
	app:click('role:button "Open thread Audit the parser\'s fuzz targets"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k9")
	expect(app:error()).to_be(nil)
end)

test("a thread a wake started is the answering reply's chip", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("delegated_woke")
	app:frames(30)
	app:command("thread_chips_wake")
	app:frames(30)
	-- (The wake opened the turn and the bot's reply answered it: the chip is
	-- on the reply, not on the wake's backstage row.)
	expect(app:has('.message-assistant >> role:button "Open thread Time the benchmark"')).to_be(true)
	app:click('role:button "Open thread Time the benchmark"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k12")
	expect(app:error()).to_be(nil)
end)

test("a chip moves as its thread does, and stays once settled", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:frames(30)
	expect(app:has('#thread-chip-bt1 >> ~"Done"')).to_be(false)
	app:command("thread_chips_settle")
	app:frames(30)
	-- (Settled: the chip says so, and is still there to open.)
	expect(app:has('#thread-chip-bt1 >> ~"Done"')).to_be(true)
	app:click('role:button "Open thread Audit the parser\'s fuzz targets"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k9")
	expect(app:error()).to_be(nil)
end)

-- A run's reviewer chips on the conversation's own turn (issue #352): its
-- row is parented to the chat that did the work, whose turn is no message of
-- this transcript, so `chip_chat`/`chip_turn` say where the chip stands — the
-- prompt that started the task. It moves as the thread does, and opens its
-- lane like any chip.
test("a workflow review thread's chip stands on the turn that started the task", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips_review")
	app:frames(30)
	-- (The bot's reply `x2` answers the prompt `x1`: the chip is there.)
	expect(app:has('.message-assistant >> role:button "Open thread Review · review · Fix the invoice import"')).to_be(true)
	-- (Working is the ring's own word: nothing said beside it.)
	expect(app:has('#thread-chip-btr1 >> ~"Done"')).to_be(false)
	-- (Not on the person's prompt: it asked, the bot handed the work out.)
	expect(app:count(".message-user >> .message-thread-chip")).to_be(0)
	app:click('role:button "Open thread Review · review · Fix the invoice import"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k9r")
	expect(app:error()).to_be(nil)
end)

test("a reviewer's chip says Done once its verdict lands", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips_review")
	app:frames(30)
	app:command("thread_chips_review_settle")
	app:frames(30)
	expect(app:has('#thread-chip-btr1 >> ~"Done"')).to_be(true)
	expect(app:has('.message-assistant >> role:button "Open thread Review · review · Fix the invoice import"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- A status the engine has not named (an empty one) or this build does not
-- know is not `Queued`: the chip draws that state's glyph and word only when
-- it knows them, and says nothing else (issue #408). A genuinely queued
-- thread keeps the word.
test("a chip never calls an unknown or empty status Queued", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips_unknown")
	app:frames(30)
	expect(app:has('#thread-chip-bu1 >> ~"Queued"')).to_be(false)
	expect(app:has('#thread-chip-bu2 >> ~"Queued"')).to_be(false)
	expect(app:has('#thread-chip-bu3 >> ~"Queued"')).to_be(true)
	-- (They are still chips: the thread is openable, it just names no state.)
	expect(app:has('role:button "Open thread An empty status"')).to_be(true)
	expect(app:has('role:button "Open thread A status from a newer engine"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- The store re-reads when a review thread — a chat under the implement
-- thread, one level below the conversation — moves (issue #408).
test("the thread store's stamp moves when a review thread under a child moves", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	-- (The implement thread is already a child of the conversation: only the
	-- review thread under it moves in the next step.)
	app:command("bot_threads")
	app:frames(5)
	app:command("thread_stamp_capture")
	app:frames(5)
	app:command("thread_stamp_move")
	app:frames(5)
	app:command("thread_stamp_compare")
	app:frames(5)
	expect(app:state("stamp_probe")).to_be("moved")
	expect(app:error()).to_be(nil)
end)

-- A message that joins a live run (a steer) does not open a turn: the run goes
-- on answering the prompt it was dispatched with, so its later replies carry
-- that prompt's `answers` too. A thread spawned while the steer ran is keyed to
-- the steer (`spawn_turn`), and its chip must stand on the reply that followed
-- it — not on the run's first reply, which is where the shared `answers` put it
-- before issue #418.
test("a thread spawned while a steer ran chips on the reply that handed it out", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips_steered")
	app:frames(30)
	-- (One chip, and it is on the steered reply `x5`.)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(1)
	expect(app:has('.message-assistant >> role:button "Open thread Check the release notes"')).to_be(true)
	-- (Not on the steer itself: the person asked, the bot handed the work out.)
	expect(app:count(".message-user >> .message-thread-chip")).to_be(0)
	app:click('role:button "Open thread Check the release notes"')
	app:frames(30)
	expect(app:state("calls")).to_contain("open_lane:s2:subagent:k30")
	expect(app:error()).to_be(nil)
end)

-- The threads a turn's first reply hands out stay there when a steer joins the
-- run: a steer with nothing spawned under it moves no chip off the reply that
-- did the handing out (issue #418 keeps issue #256's rule).
test("a steer with nothing handed out leaves the turn's chips where they were", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:command("thread_chips_steered")
	app:frames(30)
	-- (Three from `x2`, one from `x5`: four chips, each on its own reply.)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(4)
	expect(app:has('.message-assistant >> role:button "Open thread Audit the parser\'s fuzz targets"')).to_be(true)
	expect(app:has('.message-assistant >> role:button "Open thread Check the release notes"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- A row written before #410 (resolved at read time, issue #418): its turn is
-- the run's start (`x1`, which `x2` answers too), and the message it was really
-- handed out under is the steer (`spawn_turn` `x4`). The chip stands on the
-- steered reply, never twice and never on the prompt.
test("a resolved legacy row chips on the reply its spawn sat under", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips_steered_legacy")
	app:frames(30)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(1)
	expect(app:has('.message-assistant >> role:button "Open thread Check the release notes twice"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

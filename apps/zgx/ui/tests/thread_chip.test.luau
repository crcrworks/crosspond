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
	-- (No chip names its bot or subbot, issue #884.)
	expect(app:has('#thread-chip-bt1 >> ~"Ada"')).to_be(false)
	expect(app:has('#thread-chip-bt2 >> ~"Ada"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

-- Remote doc sync can deliver the streaming entry before the later commit
-- that stamps its `answers`; a row built from the first frame must still draw
-- the chips once the answers land (the capture leak of issue #400's class).
test("a reply whose answers arrive after its row was built still shows its chips", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("thread_chips_answers_late")
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips")
	app:frames(30)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(0)
	app:command("thread_chips_answers_land")
	app:frames(30)
	expect(app:count(".message-assistant >> .message-thread-chip")).to_be(3)
	expect(app:has('.message-assistant >> role:button "Open thread Audit the parser\'s fuzz targets"')).to_be(true)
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
	expect(app:state("thread_stamp")).to_be("moved")
	expect(app:error()).to_be(nil)
end)

-- A box from the test tree's first line under `target`: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

local JA_TITLE = "解析結果を確認して修正内容と残っている問題点をすべて日本語で丁寧にまとめてください"

local function japanese_chip(): any
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:command("go_s2")
	app:frames(30)
	app:command("thread_chips_japanese")
	app:frames(30)
	return app
end

-- A long, unspaced Japanese title keeps the room left beside the status
-- word: it fills the chip's available width and truncates there, never
-- collapsing to a few characters with a wide gap (issue #857). The chip
-- names no subbot beside it (issue #884).
test("a long unspaced Japanese title fills the chip and truncates at the status word", function()
	local app = japanese_chip()
	local cx, _, cw = bounds(app, "#thread-chip-btja")
	local tx, _, tw = bounds(app, `#thread-chip-btja >> "{JA_TITLE}"`)
	local dx = bounds(app, '#thread-chip-btja >> "Done"')
	-- (The chip has room to cap at 300, and the title keeps most of it.)
	expect(cw).to_be(300)
	expect(tw > 140).to_be(true)
	-- (No subbot name stands beside the title; the status word follows the
	-- title's gaps and empty PR slot, not a wide blank space, and ends at
	-- the chip's trailing air.)
	expect(app:has('#thread-chip-btja >> "Q&A"')).to_be(false)
	expect(dx - (tx + tw) <= 16).to_be(true)
	expect(dx - (tx + tw) >= 0).to_be(true)
	expect(cx + cw - (dx + 26) <= 16).to_be(true)
	-- (The full title stays the node's semantic text while its box is cut
	-- short of it: truncation, not a dropped tail.)
	expect(app:has(`#thread-chip-btja >> "{JA_TITLE}"`)).to_be(true)
	expect(tw < 300).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- The pull request badge contributed to the chip's `zeron.thread.pr` slot
-- is centred in the chip, never pushed past its bottom border (issue #857;
-- the chip is 28 points since #884).
test("a pull request badge in a thread chip is vertically centred inside the chip", function()
	local app = japanese_chip()
	app:command("thread_chips_pr")
	app:frames(30)
	local _, cy, _, ch = bounds(app, "#thread-chip-btja")
	local _, py, _, ph = bounds(app, "#thread-pr-chip")
	expect(ph).to_be(18)
	expect(py >= cy).to_be(true)
	expect(py + ph <= cy + ch).to_be(true)
	expect(math.abs((py + ph / 2) - (cy + ch / 2)) <= 1).to_be(true)
	expect(app:error()).to_be(nil)
end)

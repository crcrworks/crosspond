-- A bot's pane, its Worker card (issues #307 and #316): the identity a thread
-- that names no subbot runs, which is the bot itself. The account's Subbots
-- page holds the subbots people made and no worker, so this is the one place a
-- worker is read and configured.
--
-- What the engine refuses on a worker is said, not offered: it cannot be
-- retired and its name is reserved. What it allows — the model its runs use and
-- whether they may write — stays a control, and the memory line says whose
-- memory it shares.
--
-- On ui/bot_pane_fixture.luau: Ada carries a configured worker — its row is
-- what the bot's own listing answers (`subbots.list {bot}`), not a row of the
-- account's — beside the two subbots its roles may bind.

test("a bot's pane reads its worker, and says what the engine refuses on one", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1000)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The card stands in the bot's own settings, after the Model group whose
	-- roles it is the fallback for.
	expect(app:has("#panel-bot-info-group-worker")).to_be(true)
	expect(app:has("#panel-bot-info-group-worker-body")).to_be(true)
	-- It says what it is, and whose memory it shares.
	expect(app:has('#panel-bot-info-group-worker-body >> ~"The identity a thread that names no subbot runs"')).to_be(true)
	expect(app:has("#panel-bot-info-worker-memory")).to_be(true)
	expect(app:has('#panel-bot-info-group-worker-body >> ~"The bot\'s — the worker shares its bot\'s memory."')).to_be(true)
	-- Its name is reserved and it cannot be retired: both said, neither a
	-- control.
	expect(app:has("#panel-bot-info-worker-name")).to_be(true)
	expect(app:has('#panel-bot-info-group-worker-body >> ~"worker — the name is reserved"')).to_be(true)
	expect(app:has('#panel-bot-info-group-worker-body >> ~"Can\'t be retired"')).to_be(true)
	expect(app:has("#panel-bot-info-worker-done")).to_be(false)
	-- What the engine allows is the person's to set.
	expect(app:has("#panel-bot-info-worker-model >> role:button")).to_be(true)
	expect(app:has("#panel-bot-info-worker-read-only >> role:switch")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the worker's model and read-only switch write that worker, and nothing else", function()
	local app = mount("bot_pane_fixture.luau")
	-- Tall enough for the whole settings stack, so the card's controls are
	-- where a pointer reaches them (the card follows the Model group).
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The model its runs use: picked here, written as the worker's own binding
	-- (`<bot>:worker`), not the bot's model and not a subbot's.
	app:click("#panel-bot-info-worker-model >> role:button")
	app:frames(20)
	app:click('#panel-bot-info-worker-model >> role:option ~"Sonnet 5"')
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("configure:Ada:worker:modelInherit=false:harness=claude-code:model=sonnet-5")
	-- Read-only: the same row, the one field the switch owns.
	app:click("#panel-bot-info-worker-read-only >> role:switch")
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("configure:Ada:worker:readOnly=true")
	expect(app:error()).to_be(nil)
end)

test("a worker already configured shows, and what its card writes stays after the listing is read again", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- (The bug #371: the account's list holds no worker, so a pane that read
	-- only that list showed nothing configured at all — the group said the
	-- inherited model and the switch stood off.)
	app:click("#panel-bot-info-group-worker")
	app:frames(20)
	expect(app:tree("#panel-bot-info-group-worker")).to_contain("Follows Ada's model")
	app:click("#panel-bot-info-group-worker")
	app:frames(20)
	-- A model picked: the write lands, and the card reads it back — the listing
	-- that follows the write answers with the row as written, so the group says
	-- the model it now runs rather than the inherited one.
	app:click("#panel-bot-info-worker-model >> role:button")
	app:frames(20)
	app:click('#panel-bot-info-worker-model >> role:option ~"Sonnet 5"')
	app:frames(20)
	app:click("#panel-bot-info-group-worker")
	app:frames(20)
	expect(app:tree("#panel-bot-info-group-worker")).to_contain("sonnet-5")
	expect(app:tree("#panel-bot-info-group-worker")).never.to_contain("Follows Ada's model")
	app:click("#panel-bot-info-group-worker")
	app:frames(20)
	-- Read-only: off on this row as the listing answers it, then on — and it
	-- stays on after the write's re-read, which is where a card that lost its
	-- worker (the bug) would fall back to off.
	local switch = "#panel-bot-info-worker-read-only >> role:switch"
	expect(app:tree(switch)).to_contain("unchecked")
	app:click(switch)
	app:frames(20)
	expect(app:tree(switch)).never.to_contain("unchecked")
	expect(app:state("test_bot_pane_calls")).to_contain("configure:Ada:worker:readOnly=true")
	app:frames(20)
	expect(app:tree(switch)).never.to_contain("unchecked")
	expect(app:error()).to_be(nil)
end)

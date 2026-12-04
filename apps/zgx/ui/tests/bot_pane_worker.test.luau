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
-- On ui/bot_pane_fixture.luau: Ada carries a configured worker (its row seeded
-- as one) beside the two subbots its roles may bind.

test("a bot's pane reads its worker, and says what the engine refuses on one", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1000)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The card stands in the bot's own settings, before the roles it is the
	-- fallback for.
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

-- A bot's pane, its Threads row (issues #307, #316, #365 and #387): what a
-- thread that names no workflow role runs, which is the bot itself underneath —
-- the `worker` row holds it, and the pane says it the way a person looks for it.
-- It stands in the Model card beside the bot's own conversation model, and it is
-- the layer a workflow role falls back to.
--
-- The entity's own rules (it cannot be retired, its name is reserved, its memory
-- is the bot's) are no longer rows here: the pane is about what threads run, so
-- nothing names an entity a person cannot change. What it allows — the model its
-- runs use and whether they may write — stays a control.
--
-- On ui/bot_pane_fixture.luau: Ada carries a configured worker — its row is
-- what the bot's own listing answers (`subbots.list {bot}`), not a row of the
-- account's.

test("a bot's Model card reads what its threads run, as a setting rather than an entity", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1200)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	-- It stands in the Model card, under the Threads part, with no card of its own.
	expect(app:has("#panel-bot-info-group-model-body")).to_be(true)
	expect(app:has("#panel-bot-info-model-part-worker")).to_be(true)
	expect(app:has("#panel-bot-info-group-worker")).to_be(false)
	-- It says what it runs as a setting (no entity's rules to read, and no
	-- stacked fallback paragraph).
	expect(app:has('#panel-bot-info-group-model-body >> ~"Threads that name no workflow role run this"')).to_be(false)
	expect(app:has('#panel-bot-info-group-model-body >> ~"A workflow role nothing above it sets"')).to_be(false)
	expect(app:has("#panel-bot-info-worker-memory")).to_be(false)
	expect(app:has("#panel-bot-info-worker-name")).to_be(false)
	expect(app:has("#panel-bot-info-worker-done")).to_be(false)
	expect(app:has('#panel-bot-info-group-model-body >> ~"cannot be retired"')).to_be(false)
	-- What the engine allows is the person's to set.
	expect(app:has("#panel-bot-info-worker-model >> role:button")).to_be(true)
	expect(app:has("#panel-bot-info-worker-read-only >> role:switch")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the threads model and its read-only switch write that row, and nothing else", function()
	local app = mount("bot_pane_fixture.luau")
	-- Tall enough for the whole settings stack, so the card's controls are
	-- where a pointer reaches them (the card follows the Model group).
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	-- The model its runs use: picked here, written on the bot's threads setting
	-- (issue #639), not the bot's own model and not a subbot's.
	app:click("#panel-bot-info-worker-model >> role:button")
	app:frames(20)
	app:click('#panel-bot-info-worker-model >> role:option ~"Sonnet 5"')
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("threads:Ada:modelInherit=false:harness=claude-code:model=sonnet-5")
	-- Read-only: the same setting, the one field the switch owns.
	app:click("#panel-bot-info-worker-read-only >> role:switch")
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("threads:Ada:readOnly=true")
	expect(app:error()).to_be(nil)
end)

test("a threads model already configured shows, and what its rows write stays after the listing is read again", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 1500)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Groups start closed (issue #740): open Model, which holds this part.
	app:click("#panel-bot-info-group-model")
	app:frames(30)
	-- (The bug #371: the account's list holds no worker, so a pane that read
	-- only that list showed nothing configured at all — the picker said the
	-- inherited model and the switch stood off. The Model card now holds it.)
	expect(app:tree("#panel-bot-info-worker-model")).to_contain("The bot's model")
	expect(app:tree("#panel-bot-info-worker-model")).never.to_contain("Follows the bot's model")
	-- A model picked: the write lands, and the card reads it back — the listing
	-- that follows the write answers with the row as written, so the group says
	-- the model it now runs rather than the inherited one.
	app:click("#panel-bot-info-worker-model >> role:button")
	app:frames(20)
	app:click('#panel-bot-info-worker-model >> role:option ~"Sonnet 5"')
	app:frames(20)
	-- (The picker names the model as the catalog does; the row it wrote is what
	-- the listing answers, and the inherited note goes with the inheritance.)
	expect(app:tree("#panel-bot-info-worker-model")).to_contain("Sonnet 5")
	expect(app:tree("#panel-bot-info-worker-model")).never.to_contain("Follows the bot's model")
	-- Read-only: off on this row as the listing answers it, then on — and it
	-- stays on after the write's re-read, which is where a card that lost its
	-- worker (the bug) would fall back to off.
	local switch = "#panel-bot-info-worker-read-only >> role:switch"
	expect(app:tree(switch)).to_contain("unchecked")
	app:click(switch)
	app:frames(20)
	expect(app:tree(switch)).never.to_contain("unchecked")
	expect(app:state("test_bot_pane_calls")).to_contain("threads:Ada:readOnly=true")
	app:frames(20)
	expect(app:tree(switch)).never.to_contain("unchecked")
	expect(app:error()).to_be(nil)
end)

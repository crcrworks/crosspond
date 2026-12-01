-- A bot's pane, its Model section (issue #158): labels and values only.
--
-- What the bot's conversation runs and the default its threads fall back to are
-- said as values. A bot with no default of its own still shows what answers —
-- the shared default it inherits, or, with none anywhere, its own model — in
-- the picker's spelling (`claude-code/opus-4.5 · high`). The pane says nothing
-- about how a model is resolved: that is the docs' to explain, not a row's.
--
-- On ui/bot_pane_fixture.luau (a bot's conversation and its pane, the shared
-- default it inherits, and commands that give it one of its own, leave it none,
-- or leave it no purpose labels).

test("a bot's Model section shows its model and the default it inherits as values", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-group-model-body")).to_be(true)
	-- The model the bot's own conversation runs, as the catalog names it.
	expect(app:has('#panel-bot-info-model >> ~"Opus 4.5"')).to_be(true)
	-- No default of its own: the shared one answers, as the value it is.
	expect(app:has('#panel-bot-info-thread-default >> ~"claude-code/sonnet-5"')).to_be(true)
	-- Nothing in the section explains how a model is resolved.
	expect(app:has('#panel-bot-info-model >> ~"A thread started with a purpose label"')).to_be(false)
	expect(app:has('#panel-bot-info-model >> ~"inherited"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a bot's own default replaces the inherited value, and no default anywhere is its own model", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- Ada's own default wins over the shared one, and the row says it as a value.
	app:command("test.bot_pane_default_own")
	app:frames(30)
	expect(app:has('#panel-bot-info-thread-default >> ~"Opus 4.5"')).to_be(true)
	-- With none anywhere, the bot's own model answers — with its effort.
	app:command("test.bot_pane_no_default")
	app:frames(30)
	expect(app:has('#panel-bot-info-thread-default >> ~"claude-code/opus-4.5 · high"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("no purpose labels is a short value, and an overridden one is a badge", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- No purpose labels: "None", not a sentence about what a thread runs.
	app:command("test.bot_pane_no_presets")
	app:frames(30)
	expect(app:has('#panel-bot-info-threads-empty >> ~"None"')).to_be(true)
	-- A shared preset this bot's own of the same label answers: a badge, not a
	-- sentence.
	app:command("test.bot_pane_preset_clash")
	app:frames(30)
	expect(app:has('#panel-bot-info-preset-mr >> ~"Overridden"')).to_be(true)
	expect(app:has('#panel-bot-info-preset-mr >> ~"its threads run"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

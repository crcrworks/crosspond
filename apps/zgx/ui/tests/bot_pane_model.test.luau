-- A bot's pane, its Model section (issue #158): labels and values only.
--
-- What the bot's conversation runs and the default its threads fall back to are
-- said as values. A bot with no default of its own still shows what answers —
-- the shared default it inherits, or, with none anywhere, its own model — as a
-- value of its own under the control (`#panel-bot-info-thread-default-answers`),
-- in the picker's spelling (`claude-code/opus-4.5 · high`), wrapping, so a long
-- agent/model id reads whole instead of being cut off by the chip. The pane says
-- nothing about how a model is resolved: that is the docs' to explain, not a
-- row's.
--
-- On ui/bot_pane_fixture.luau (a bot's conversation and its pane, the shared
-- default it inherits, and commands that give it one of its own, leave it none,
-- leave it a long one, or leave it nothing to answer).

test("a bot's Model section shows its model and the default it inherits as values", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-group-model-body")).to_be(true)
	-- The model the bot's own conversation runs, as the catalog names it.
	expect(app:has('#panel-bot-info-model >> ~"Opus 4.5"')).to_be(true)
	-- No default of its own: the control says so in a word, and the row says the
	-- shared default that answers, as the value it is.
	expect(app:has('#panel-bot-info-thread-default >> ~"Not set"')).to_be(true)
	expect(app:has('#panel-bot-info-thread-default-answers >> ~"claude-code/sonnet-5"')).to_be(true)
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
	expect(app:has("#panel-bot-info-thread-default-answers")).to_be(false)
	-- With none anywhere, the bot's own model answers — with its effort.
	app:command("test.bot_pane_no_default")
	app:frames(30)
	expect(app:has('#panel-bot-info-thread-default-answers >> ~"claude-code/opus-4.5 · high"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a long shared default reads whole, and nothing to answer is still a word", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The issue's own example: the row carries it whole, effort included (the
	-- chip's label is capped, so this is not the chip's to say).
	app:command("test.bot_pane_long_default")
	app:frames(30)
	expect(app:has('#panel-bot-info-thread-default-answers >> ~"opencode-go/deepseek-v4.1-flash · high"')).to_be(true)
	-- A shared default that names an agent and no model is a real choice (that
	-- agent's own default): the row says it, rather than rendering nothing.
	app:command("test.bot_pane_harness_default")
	app:frames(30)
	expect(app:has('#panel-bot-info-thread-default-answers >> ~"claude-code · Agent default"')).to_be(true)
	-- No default anywhere and no model on the bot: the control keeps a word of
	-- its own rather than an empty chip, and no value line claims an answer.
	app:command("test.bot_pane_no_model")
	app:frames(30)
	expect(app:has('#panel-bot-info-thread-default >> ~"Not set"')).to_be(true)
	expect(app:has("#panel-bot-info-thread-default-answers")).to_be(false)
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

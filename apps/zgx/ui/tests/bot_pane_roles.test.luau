-- A bot's pane, its Roles section (issue #241, ADR 0046 §5): one row per role
-- its workflow templates name, each a choice of the subbot that fills it.
--
-- Unassigned, a role runs the bot's `worker` — said as the row's own choice
-- (naming the worker and naming nothing are one fact, so the picker offers the
-- fallback once, never beside a `worker` row). A pick writes the bot's own row
-- (`SetBotRole`), and a binding made elsewhere shows without the pane being
-- rebuilt.
--
-- On ui/bot_pane_fixture.luau (Ada's conversation, a shared `implementer` its
-- row binds, one of Ada's own it may bind instead, and a command that leaves no
-- role bound). No templates are read here: the roles are the bundled
-- `development` ones, `implementer` and `reviewer`, and each row says so — a
-- role's row names the workflow that asks for it (issue #307).

test("a bot's Roles section names each role and the subbot that fills it", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has("#panel-bot-info-role-implementer")).to_be(true)
	expect(app:has("#panel-bot-info-role-reviewer")).to_be(true)
	-- Bound: the subbot's name stands in the row.
	expect(app:has('#panel-bot-info-role-implementer >> ~"shared implementer"')).to_be(true)
	-- Unbound: the fallback, by the bot's own word for it.
	expect(app:has('#panel-bot-info-role-reviewer >> ~"Worker"')).to_be(true)
	-- Where each role comes from: a bot with no YAML of its own carries the
	-- bundled `development` template, and its rows say so.
	expect(app:has('#panel-bot-info-role-implementer >> ~"from development"')).to_be(true)
	expect(app:has('#panel-bot-info-role-reviewer >> ~"from development"')).to_be(true)
	-- The section says what a role decides (the purpose labels that once stood
	-- under it are gone, issue #243).
	expect(app:has('#panel-bot-info-group-model-body >> ~"Each role"')).to_be(true)
	expect(app:has('#panel-bot-info-group-model-body >> ~"Purpose labels name a model"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a pick binds that role's subbot, and the row follows the bot's row", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The unassigned role's choices: the fallback first, then the subbots Ada
	-- may run (its own, then the shared one) — not the worker again.
	app:click("#panel-bot-info-role-reviewer")
	app:frames(20)
	expect(app:has('#panel-bot-info-role-reviewer >> role:menuitem ~"Worker"')).to_be(true)
	expect(app:has('#panel-bot-info-role-reviewer >> role:menuitem ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-reviewer >> role:menuitem ~"shared implementer"')).to_be(true)
	app:click('#panel-bot-info-role-reviewer >> role:menuitem ~"Ada\'s reviewer"')
	app:frames(20)
	-- The call the engine makes, and the row it wrote read back: the role now
	-- names the subbot instead of the fallback.
	expect(app:state("test_bot_pane_calls")).to_contain("role:reviewer:s11")
	expect(app:has('#panel-bot-info-role-reviewer >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a role bound elsewhere follows, and clearing one falls back to the worker", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has('#panel-bot-info-role-implementer >> ~"shared implementer"')).to_be(true)
	-- The bot's row loses the binding (another surface's write, or its own):
	-- the row says what that means — the worker answers.
	app:command("test.bot_pane_roles_clear")
	app:frames(20)
	expect(app:has('#panel-bot-info-role-implementer >> ~"shared implementer"')).to_be(false)
	expect(app:has('#panel-bot-info-role-implementer >> ~"Worker"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

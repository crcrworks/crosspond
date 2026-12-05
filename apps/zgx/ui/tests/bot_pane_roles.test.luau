-- A bot's pane, its Roles section (issues #241 and #310, ADR 0046 §5): one
-- section per workflow template the bot carries, and in each one row per role
-- that template names, a choice of the subbot that fills it there.
--
-- The binding is per workflow: two templates may each name a `reviewer` and mean
-- two subbots, so a pick writes that template's own binding (`SetBotRole` with
-- `template`), never the other's. `Every workflow` is the fallback a template
-- with no binding of its own runs, and a template row that leans on it says so —
-- the picker cannot read `Worker` while a workflow runs somebody else.
--
-- Unassigned at both levels, a role runs the bot's `worker`, offered once as the
-- row's own choice (naming the worker and naming nothing are one fact). A
-- binding made elsewhere shows without the pane being rebuilt.
--
-- On ui/bot_pane_fixture.luau: Ada carries the bundled `development` (its
-- `implementer` bound bot-wide to a shared subbot) and one YAML of its own,
-- `music`, whose `reviewer` is bound to one of Ada's own — the same role name
-- `development` also names, unbound there.

-- A box from the test tree's first line under `target`: x, y, w, h.
local function bounds(app: any, target: string): (number, number, number, number)
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

-- (Down to `target` in the settings stack, whose height is the pane's own
-- business — the worker card and what else stands above it (issue #316) must
-- not decide whether a row is reachable in a 460x900 window.)
local function reveal(app: any, target: string)
	for _ = 1, 20 do
		local _, y, _, h = bounds(app, target)
		if y >= 0 and y + h <= 900 then return end
		local dy = math.max(-600, math.min(600, y + h / 2 - 450))
		app:scroll("#panel-bot-info-body", dy)
		app:frames(10)
	end
end

test("a bot's Roles section is one section per workflow, each naming its roles", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- The templates Ada carries, in the library's order, the bundled one said to
	-- be bundled.
	expect(app:has('#panel-bot-info-group-model-body >> ~"Development · bundled"')).to_be(true)
	expect(app:has('#panel-bot-info-group-model-body >> ~"Music"')).to_be(true)
	-- Each section holds its own template's roles, and only those.
	expect(app:has("#panel-bot-info-role-development-implementer")).to_be(true)
	expect(app:has("#panel-bot-info-role-development-reviewer")).to_be(true)
	expect(app:has("#panel-bot-info-role-music-composer")).to_be(true)
	expect(app:has("#panel-bot-info-role-music-reviewer")).to_be(true)
	expect(app:has("#panel-bot-info-role-development-composer")).to_be(false)
	expect(app:has("#panel-bot-info-role-music-implementer")).to_be(false)
	-- The bot-wide fallback is a section of its own, offered for every role the
	-- templates name, so one can be set before a workflow wants it.
	expect(app:has('#panel-bot-info-group-model-body >> ~"Every workflow"')).to_be(true)
	expect(app:has("#panel-bot-info-role-every-implementer")).to_be(true)
	expect(app:has("#panel-bot-info-role-every-reviewer")).to_be(true)
	expect(app:has("#panel-bot-info-role-every-composer")).to_be(true)
	-- One role name, two workflows, two answers: `music`'s reviewer is Ada's own
	-- subbot, `development`'s is unbound and says so.
	expect(app:has('#panel-bot-info-role-music-reviewer >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-development-reviewer >> ~"Not bound here"')).to_be(true)
	-- A workflow leaning on the bot-wide binding says which subbot answers.
	expect(app:has('#panel-bot-info-role-every-implementer >> ~"shared implementer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-development-implementer >> ~"Every workflow: shared implementer"')).to_be(true)
	-- Nothing bound anywhere: the bot's own worker.
	expect(app:has('#panel-bot-info-role-every-composer >> ~"Worker"')).to_be(true)
	-- The section says what a role decides (the purpose labels that once stood
	-- under it are gone, issue #243).
	expect(app:has('#panel-bot-info-group-model-body >> ~"Each workflow"')).to_be(true)
	expect(app:has('#panel-bot-info-group-model-body >> ~"Purpose labels name a model"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a pick binds that role in that workflow, and leaves the other's alone", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	-- (The roles section is a page of its own now: down to the workflow's rows.)
	app:scroll("#panel-bot-info-body", 240)
	app:frames(20)
	-- The unassigned role's choices: nothing at this level first, then the
	-- subbots Ada may run (its own, then the shared one) — not the worker again.
	app:click("#panel-bot-info-role-development-reviewer")
	app:frames(20)
	expect(app:has('#panel-bot-info-role-development-reviewer >> role:menuitem ~"Not bound here"')).to_be(true)
	expect(app:has('#panel-bot-info-role-development-reviewer >> role:menuitem ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-development-reviewer >> role:menuitem ~"shared implementer"')).to_be(true)
	app:click('#panel-bot-info-role-development-reviewer >> role:menuitem ~"Ada\'s reviewer"')
	app:frames(20)
	-- The call the engine makes — with the workflow it answers for — and the row
	-- it wrote read back: this workflow's reviewer now names the subbot, and
	-- `music`'s binding is untouched.
	expect(app:state("test_bot_pane_calls")).to_contain("role:development:reviewer:s11")
	expect(app:has('#panel-bot-info-role-development-reviewer >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-music-reviewer >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a pick in the Every workflow section writes the fallback, not a template's", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	reveal(app, "#panel-bot-info-role-every-reviewer")
	app:click("#panel-bot-info-role-every-reviewer")
	app:frames(20)
	app:click('#panel-bot-info-role-every-reviewer >> role:menuitem ~"Ada\'s reviewer"')
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("role:every:reviewer:s11")
	-- The fallback answers where a workflow binds nothing: `development`'s
	-- reviewer row now says whose binding it leans on, while `music` keeps its
	-- own.
	expect(app:has('#panel-bot-info-role-development-reviewer >> ~"Every workflow: Ada\'s reviewer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-music-reviewer >> ~"Ada\'s reviewer"')).to_be(true)
	expect(app:has('#panel-bot-info-role-music-reviewer >> ~"Every workflow"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a binding cleared elsewhere follows, and clearing one falls back a level", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	expect(app:has('#panel-bot-info-role-every-implementer >> ~"shared implementer"')).to_be(true)
	-- The bot's row loses its bindings (another surface's write, or its own): the
	-- rows say what that means — the worker answers.
	app:command("test.bot_pane_roles_clear")
	app:frames(20)
	expect(app:has('#panel-bot-info-role-every-implementer >> ~"shared implementer"')).to_be(false)
	expect(app:has('#panel-bot-info-role-every-implementer >> ~"Worker"')).to_be(true)
	expect(app:has('#panel-bot-info-role-development-implementer >> ~"Every workflow: shared implementer"')).to_be(false)
	expect(app:has('#panel-bot-info-role-music-reviewer >> ~"Ada\'s reviewer"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a binding whose workflow went away is shown, and clearing it names that level", function()
	local app = mount("bot_pane_fixture.luau")
	app:resize(460, 900)
	app:frames(30)
	app:click("#panel-bot-info-gear")
	app:frames(30)
	reveal(app, "#panel-bot-info-role-arena-composer")
	-- Ada's row still binds a role of a YAML it no longer carries (`arena`): the
	-- pane keeps the row so it can be cleared, and says where it came from.
	expect(app:has('#panel-bot-info-group-model-body >> ~"No workflow names it now"')).to_be(true)
	expect(app:has("#panel-bot-info-role-arena-composer")).to_be(true)
	expect(app:has('#panel-bot-info-role-arena-composer >> ~"from arena"')).to_be(true)
	-- Clearing it writes that level — an empty subbot, still naming the template —
	-- which the engine answers even though no workflow called `arena` is offered
	-- any more (issue #310's review).
	app:click("#panel-bot-info-role-arena-composer")
	app:frames(20)
	app:click('#panel-bot-info-role-arena-composer >> role:menuitem ~"Not bound here"')
	app:frames(20)
	expect(app:state("test_bot_pane_calls")).to_contain("role:arena:composer:")
	expect(app:has("#panel-bot-info-role-arena-composer")).to_be(false)
	expect(app:error()).to_be(nil)
end)

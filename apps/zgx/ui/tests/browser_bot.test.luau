-- A bot's browser tab: the scripts' half of `zeron_browser`'s host (issue
-- #472). The host writes `browser.requests`; the page's own controller (the
-- panel's, stood in for) answers through `browser.answers`, and where each
-- page is lands in `browser.pages`. On the page in ui/browser_bot_fixture.luau.

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	for _ = 1, math.ceil((ms or 5000) / 50) do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function calls(app: any): string
	return app:state("test_bot_calls") or ""
end

local function panel(): any
	local app = mount("browser_bot_fixture.luau")
	app:resize(600, 400)
	app:frames(5)
	expect(app:error()).to_be_nil()
	expect(app:wait('"a bot\'s tab"', { timeout_ms = 15000 })).to_be(true)
	return app
end

-- One request, as the host writes it: `{ id, web, op, arg }`.
local function ask(app: any, request: { [string]: any })
	local list = app:state("browser.requests") or {}
	local next = table.clone(list)
	table.insert(next, request)
	app:set_state("browser.requests", next)
	-- (The page's work is the scripts' turn: a frame or two, then what the
	-- host reads.)
	app:frames(8)
end

local function answer(app: any, id: string): any
	local answers = app:state("browser.answers")
	if type(answers) ~= "table" then
		return nil
	end
	return if type(answers) == "table" then answers[id] else nil
end

test("the page's state is what the host reads, as the page moves", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	expect(calls(app)).to_contain("web:bot-1")
	expect(calls(app)).to_contain("load:https://a.test/")
	local pages = app:state("browser.pages") or {}
	expect(type(pages)).to_be("table")
	expect(type(pages["bot-1"])).to_be("table")
	expect(pages["bot-1"].url).to_be("https://a.test/")
end)

test("a page's script is run, and the page's eval answers as JSON", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- `run`: the host's own script, in the page.
	ask(app, { id = "", web = "bot-1", op = "run", arg = "window.__x = 1" })
	expect(calls(app)).to_contain("run:")
	-- `eval`: its answer back, as JSON.
	ask(app, { id = "b1", web = "bot-1", op = "eval", arg = "snapshot-script" })
	expect(eventually(app, function()
		return answer(app, "b1") ~= nil
	end)).to_be(true)
	local said = answer(app, "b1")
	expect(said.ok).to_be(true)
	expect(said.value).to_contain('"ref":"e1"')
end)

test("a refusal comes back where the host reads it", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- (An op a page does not do, and a page that is not in this window: the
	-- host is told so, in words, instead of the operation failing silently.)
	ask(app, { id = "b4", web = "bot-1", op = "levitate", arg = "x" })
	expect(eventually(app, function()
		return answer(app, "b4") ~= nil
	end)).to_be(true)
	local said = answer(app, "b4")
	expect(said.ok).to_be(false)
	expect(said.error).to_contain("does not do")
end)

test("closing a page lets its controller go", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	ask(app, { id = "b3", web = "bot-1", op = "close" })
	expect(eventually(app, function()
		return answer(app, "b3") ~= nil
	end)).to_be(true)
	expect(answer(app, "b3").ok).to_be(true)
	expect(calls(app)).to_contain("close:bot-1")
end)

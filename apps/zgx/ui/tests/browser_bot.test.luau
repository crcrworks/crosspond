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

test("browser bot: a page without the refs' home answers an empty tree; with it, its nodes", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- (The fixture's page answers as the real scripts do: before `BASE` a
	-- snapshot is an empty tree with no generation — which the host refuses —
	-- and an act is "no page". The host runs `BASE` first
	-- (`Registry::snapshot`, `Registry::act`), so this is the order that must
	-- hold: a fixture that answers either way would hide a dead bootstrap.)
	ask(app, { id = "b-pre", web = "bot-1", op = "eval", arg = "LIMIT = 400" })
	expect(eventually(app, function()
		return answer(app, "b-pre") ~= nil
	end)).to_be(true)
	expect(answer(app, "b-pre").value).to_contain('"nodes":[]')
	expect(answer(app, "b-pre").value).never.to_contain("generation")

	-- An act before the home is the page saying there is none.
	ask(app, { id = "b-act-pre", web = "bot-1", op = "eval", arg = "const action = \"click\"" })
	expect(eventually(app, function()
		return answer(app, "b-act-pre") ~= nil
	end)).to_be(true)
	expect(answer(app, "b-act-pre").value).to_contain("no page")

	-- `BASE` (the script the host sends first) arms the page.
	ask(app, { id = "b-base", web = "bot-1", op = "eval", arg = "window.__zeronBrowser = state" })
	expect(eventually(app, function()
		return answer(app, "b-base") ~= nil
	end)).to_be(true)

	-- After: the same snapshot has nodes and a generation.
	ask(app, { id = "b-post", web = "bot-1", op = "eval", arg = "LIMIT = 400" })
	expect(eventually(app, function()
		return answer(app, "b-post") ~= nil
	end)).to_be(true)
	expect(answer(app, "b-post").value).to_contain('"ref":"e1"')
	expect(answer(app, "b-post").value).to_contain('"generation":1')
end)

test("browser bot: the page's state is what the host reads, as the page moves", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	expect(calls(app)).to_contain("web:bot-1")
	expect(calls(app)).to_contain("load:https://a.test/")
	local pages = app:state("browser.pages") or {}
	expect(type(pages)).to_be("table")
	expect(type(pages["bot-1"])).to_be("table")
	expect(pages["bot-1"].url).to_be("https://a.test/")
end)

test("browser bot: a page's script is run, and the page's eval answers as JSON", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- `run`: the host's own script, in the page.
	ask(app, { id = "", web = "bot-1", op = "run", arg = "window.__x = 1" })
	expect(calls(app)).to_contain("run:")
	-- `BASE` arms the page (the host sends it before any read), then
	-- `eval`: its answer back, as JSON.
	ask(app, { id = "b1a", web = "bot-1", op = "eval", arg = "window.__zeronBrowser = state" })
	expect(eventually(app, function()
		return answer(app, "b1a") ~= nil
	end)).to_be(true)
	ask(app, { id = "b1", web = "bot-1", op = "eval", arg = "LIMIT = 400" })
	expect(eventually(app, function()
		return answer(app, "b1") ~= nil
	end)).to_be(true)
	local said = answer(app, "b1")
	expect(said.ok).to_be(true)
	expect(said.value).to_contain('"ref":"e1"')
end)

test("browser bot: a refusal comes back where the host reads it", function()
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

test("browser bot: the page tells the host when it changed, and when the person took it", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- (The panel's browser tab calls these as the page navigates, and its
	-- take-over toggle calls the other: a bot's refs must retire on both.)
	app:set_state("test_bot_action", "changed:bot-1:")
	app:set_state("test_bot_action", "takeover:bot-1:true")
	app:set_state("test_bot_action", "shown:bot-1:false")
	app:set_state("test_bot_action", "takeover:bot-1:false")
	app:frames(3)
	expect(app:state("test_bot_host")).to_be("changed:bot-1,takeover:bot-1:true,shown:bot-1:false,takeover:bot-1:false")
end)

test("browser bot: two pages' scripts run at the same time", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	ask(app, { id = "", web = "bot-2", op = "make", arg = "https://b.test/" })
	-- (Both pages hold their next script open. A drain that takes one request
	-- for the whole window leaves the second page waiting, so the most pages
	-- ever running would be 1; two pages' queues show 2.)
	app:set_state("test_bot_hold", { ["bot-1"] = true, ["bot-2"] = true })
	ask(app, { id = "p1", web = "bot-1", op = "eval", arg = "(() => 1)()" })
	ask(app, { id = "p2", web = "bot-2", op = "eval", arg = "(() => 1)()" })
	expect(eventually(app, function()
		return (app:state("test_bot_most_running") or 0) >= 2
	end)).to_be(true)
	-- (Both answers land: one page's answer does not overwrite the other's.)
	app:set_state("test_bot_release", { ["bot-1"] = true, ["bot-2"] = true })
	expect(eventually(app, function()
		return answer(app, "p1") ~= nil and answer(app, "p2") ~= nil
	end)).to_be(true)
end)

test("browser bot: a page no panel tab shows is mounted in the window", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- (zgx queues a page's commands until one of its views is in a window, and
	-- a bot works in chats the panel is not showing: the page must be mounted
	-- by the window itself, or its first snapshot waits for an answer that
	-- cannot come — issue #492.)
	expect(app:has("#browser-bot-host-bot-1")).to_be(true)
	-- (A tab the panel shows is the panel's to mount: two views of one page
	-- would fight over it.)
	app:set_state("test_bot_action", "shown:bot-1:true")
	expect(eventually(app, function()
		return not app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
	-- (Switched away from: back in the window's mount.)
	app:set_state("test_bot_action", "shown:bot-1:false")
	expect(eventually(app, function()
		return app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
end)

test("browser bot: a page the window kept from before a reload is mounted too", function()
	local app = panel()
	-- (A script reload empties this module's list of pages, but not the host's
	-- tabs: a request for one of them finds its page through the shared
	-- registry (`browser_api.web`). Found that way it must be mounted and
	-- followed like a made one — otherwise its first script waits out the
	-- deadline, answering nothing of what the page could tell.)
	ask(app, { id = "r1", web = "bot-9", op = "eval", arg = "LIMIT = 400" })
	expect(app:has("#browser-bot-host-bot-9")).to_be(true)
	expect(eventually(app, function()
		return answer(app, "r1") ~= nil
	end)).to_be(true)
	expect(answer(app, "r1").ok).to_be(true)
end)

test("browser bot: a page the person opened is followed and mounted while no panel shows it", function()
	local app = panel()
	-- (Issue #1040: the person's own `panel-browser-<n>` page is followed to
	-- the host's registry like a bot's, and the window's hidden mount keeps it
	-- runnable while no panel tab draws it.)
	app:set_state("test_bot_action", "follow:panel-browser-1:")
	expect(app:wait("#browser-bot-host-panel-browser-1", { timeout_ms = 5000 })).to_be(true)
	expect(app:state("test_bot_host")).to_contain("follow:panel-browser-1")
	-- (Its script runs through the hidden mount, before any panel shows it.)
	ask(app, { id = "u1", web = "panel-browser-1", op = "eval", arg = "LIMIT = 400" })
	expect(eventually(app, function()
		return answer(app, "u1") ~= nil
	end)).to_be(true)
	expect(answer(app, "u1").ok).to_be(true)
	-- (The person closes the tab: the page leaves the hidden mount and the
	-- host is told to forget it.)
	app:set_state("test_bot_action", "forget:panel-browser-1:")
	expect(eventually(app, function()
		return not app:has("#browser-bot-host-panel-browser-1")
	end)).to_be(true)
	expect(app:state("test_bot_host")).to_contain("unfollow:panel-browser-1")
end)

test("browser bot: a page whose script never answers frees its turn", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- (The page holds every script open: the callback that would free the
	-- page's turn never comes. Without a deadline the page stays busy for
	-- good, and every request after this one waits on it forever.)
	app:set_state("test_bot_hold", { ["bot-1"] = true })
	ask(app, { id = "h1", web = "bot-1", op = "eval", arg = "(() => 1)()" })
	expect(eventually(app, function()
		return (app:state("test_bot_running") or {})["bot-1"] ~= nil
	end)).to_be(true)
	expect(answer(app, "h1")).to_be_nil()
	-- (The deadline answers for it, in words the bot reads.)
	expect(eventually(app, function()
		return answer(app, "h1") ~= nil
	end, 25000)).to_be(true)
	local said = answer(app, "h1")
	expect(said.ok).to_be(false)
	expect(said.error).to_contain("did not answer")
	-- (And the page is free: the next request runs.)
	app:set_state("test_bot_hold", {})
	ask(app, { id = "h2", web = "bot-1", op = "eval", arg = "LIMIT = 400" })
	expect(eventually(app, function()
		return answer(app, "h2") ~= nil
	end)).to_be(true)
	expect(answer(app, "h2").ok).to_be(true)
end)

test("browser bot: closing a page lets its controller go", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	ask(app, { id = "b3", web = "bot-1", op = "close" })
	expect(eventually(app, function()
		return answer(app, "b3") ~= nil
	end)).to_be(true)
	expect(answer(app, "b3").ok).to_be(true)
	expect(calls(app)).to_contain("close:bot-1")
end)

test("browser bot: a navigation's address goes to the host with the change", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	-- (The page followed a link in itself: the panel's browser tab reports the
	-- navigation with the event's address, so the host's tab says where the
	-- page went rather than where it was opened — issue #534.)
	app:set_state("test_bot_action", "changed:bot-1:https://a.test/articles/1")
	expect(eventually(app, function()
		return (app:state("test_bot_host") or ""):find("changed:bot-1:https://a.test/articles/1", 1, true) ~= nil
	end)).to_be(true)
end)

test("browser bot: the claim stack hands a page to the panel and back to the host window", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	expect(app:has("#browser-bot-host-bot-1")).to_be(true)
	-- (A viewer claims the page: the host window gives its only view up.)
	app:set_state("test_bot_action", "claim:bot-1:viewer-a")
	expect(eventually(app, function()
		return not app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
	-- (A second viewer takes the top of the stack; the first one's release
	-- must give it back to the first, not to the host window.)
	app:set_state("test_bot_action", "claim:bot-1:viewer-b")
	app:frames(3)
	expect(app:has("#browser-bot-host-bot-1")).to_be(false)
	app:set_state("test_bot_action", "release:bot-1:viewer-b")
	app:frames(3)
	expect(app:has("#browser-bot-host-bot-1")).to_be(false)
	-- (The last claimant gone: the host window mounts it again.)
	app:set_state("test_bot_action", "release:bot-1:viewer-a")
	expect(eventually(app, function()
		return app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
end)

test("browser bot: closing the main panel gives every claimed page back to the host window", function()
	local app = panel()
	ask(app, { id = "", web = "bot-1", op = "make", arg = "https://a.test/" })
	app:set_state("test_bot_action", "shown:bot-1:true")
	app:set_state("test_bot_action", "claim:bot-1:viewer-a")
	expect(eventually(app, function()
		return not app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
	-- (The main window went away: no panel can draw the page, so the hidden
	-- host window mounts it even though the panel's shown/claim state was
	-- never cleaned up.)
	app:set_state("browser.panel_open", false)
	expect(eventually(app, function()
		return app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
	-- (A main panel open again takes its claim back.)
	app:set_state("browser.panel_open", true)
	expect(eventually(app, function()
		return not app:has("#browser-bot-host-bot-1")
	end)).to_be(true)
end)

test("browser bot: the hidden host window is a window of its own, separate from the main window", function()
	-- (The main app's `Bot.declare_host` declares `browser-host`; the app host
	-- opens that window unseen and mounts `window_view` in it. The main
	-- window holds no bot page mount at all, while the host window does.)
	local app = mount("browser_host_fixture.luau")
	app:resize(600, 400)
	app:frames(5)
	expect(app:error()).to_be_nil()
	local host = app:window("browser-host")
	expect(host ~= nil).to_be(true)
	expect(app:has("#browser-bot-host")).to_be(false)
	-- (A page made through the host's requests mounts in the host window.)
	app:set_state("browser.requests", { { id = "", web = "bot-1", op = "make", arg = "https://a.test/" } })
	app:frames(8)
	host:frames(8)
	expect(host:has("#browser-bot-host-bot-1")).to_be(true)
	expect(app:has("#browser-bot-host-bot-1")).to_be(false)
	-- (A panel claim takes the view out of the host window; the claim stack
	-- hands it back only when the last claimant lets go.)
	app:set_state("test_host_action", "claim:bot-1:viewer-a")
	host:frames(4)
	expect(host:has("#browser-bot-host-bot-1")).to_be(false)
	app:set_state("test_host_action", "claim:bot-1:viewer-b")
	host:frames(4)
	app:set_state("test_host_action", "release:bot-1:viewer-b")
	host:frames(4)
	expect(host:has("#browser-bot-host-bot-1")).to_be(false)
	app:set_state("test_host_action", "release:bot-1:viewer-a")
	host:frames(4)
	expect(host:has("#browser-bot-host-bot-1")).to_be(true)
	-- (The main window closes: the host window mounts the page even if a
	-- panel's shown/claim state was left behind.)
	app:set_state("test_host_action", "shown:bot-1:true")
	app:set_state("test_host_action", "claim:bot-1:viewer-a")
	host:frames(4)
	expect(host:has("#browser-bot-host-bot-1")).to_be(false)
	app:set_state("browser.panel_open", false)
	host:frames(4)
	expect(host:has("#browser-bot-host-bot-1")).to_be(true)
end)

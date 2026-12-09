-- A bot's browser tabs, as the panel's browser tab runs them (issue #472):
-- the scripts' half of `apps/zgx/src/browser.rs`.
--
-- The host keeps a tab's page and its refs (`zeron_browser::Registry`), and
-- asks the scripts for the page's work through three shared values, the same
-- shape wherever a call comes from (a bot's tool, or the app's own hand):
--
--   browser.requests   [{ id, web, op, arg }]  what the host asks of a page
--   browser.answers    { [id] = { ok, value?, error? } }  what the page said
--   browser.pages      { [web] = { url, title, loading } }  where each page is
--
-- `id` is the host's request, empty for a command (`load`, `reload`, `back`,
-- `forward`, `close`) that nobody waits on. `op` is `read`, `run`, `eval` or
-- `load`; `arg` is the page's script (its own constant: never a caller's
-- text), which `eval` runs in the page.
--
-- Nothing here takes a caller's JavaScript, and nothing reads a page's value
-- out: a snapshot's nodes carry names, never what a field holds. A page's
-- state is written here as the page moves, so the host's `Page` (a Rust
-- object with no window of its own) can read it.
--
-- (A tab's page is mounted by the panel (`screens/panel/browser`'s view for
-- the tab it shows): zgx queues a page's commands until its view is in a
-- window, so the panel is what lets a bot's script run. A tab no panel shows
-- has no view, and its calls say the page did not answer.)
--   Bot.install()                  the effect that drains the requests
--   Bot.make(owner, web, url)      a tab's page, made by the panel's factory
--   Bot.follow(web, page)          the panel's own page, where the host reads it
--   Bot.changed(web)               the page navigated, or its DOM moved on:
--                                  the refs the host handed out are stale
--   Bot.taken_over(web, on)        the person has the page, or lets it go
--   Bot.shown(web, on)             the tab shows in the panel, or was
--                                  switched away from

local M = {}

-- The host's lists, made once (the host writes them through `shared`).
local requests = ui.shared("browser.requests", {})
local answers = ui.shared("browser.answers", {})
local pages = ui.shared("browser.pages", {})

-- A request's answer, as `browser.answers` holds it.
local function answer(id: string?, ok: boolean, value: any, err: string?)
	if not id or id == "" then
		return
	end
	-- (Keyed, not a whole-map clone: two pages' answers can land in the same
	-- turn, and a clone-then-set would drop one.)
	answers:set_key(id, if ok then { ok = true, value = value } else { ok = false, error = err or "the page refused it" })
end

-- Run one of the host's scripts in a page, as the page says: its own `eval`,
-- which answers with JSON (or why not).
local function eval(web: any, script: string, cb: (string?, string?) -> ())
	local ok, err = pcall(function()
		web:eval(script, function(value: any, why: string?)
			if why ~= nil and why ~= "" then
				cb(nil, why)
				return
			end
			-- (The page's reply, as JSON: zgx's `eval` already reads it as a
			-- value; the host takes it back to JSON the one way both ends
			-- know.)
			local text = if type(value) == "string" then value else ui.json.encode(value)
			cb(text, nil)
		end)
	end)
	if not ok then
		cb(nil, tostring(err))
	end
end

-- The controllers this module made, by id: the panel's own factory makes
-- them (`browser_api.web`), so a bot's page and a person's are one kind.
local made: { [string]: any } = {}

-- The page `web_id` for a tab: the one made here, else the panel's (a tab
-- that is showing).
local function page(web_id: string): any
	if made[web_id] then
		return made[web_id]
	end
	local ok, found = pcall(function(): any
		return (require :: any)("@app/screens/panel/browser_api").web(web_id)
	end)
	local web = if ok then found else nil
	if web then
		made[web_id] = web
	end
	return web
end

-- Drain what the host asks. **One request in flight per page**, not one for
-- the whole window: two tabs are two pages, and their scripts run at the
-- same time (the host's registry orders one page's calls; this is the scripts'
-- half of the same rule). Each page's request keeps its own `busy` flag; a
-- request for a page already busy waits for that page's turn.
local busy: { [string]: boolean } = {}

-- Take the first request for any page that is not busy (the list is the
-- host's, in the order it asked).
local function next_free(list: { any }): (number?, any)
	for index, request in list do
		local web_id = request and request.web
		if type(web_id) == "string" and not busy[web_id] then
			return index, request
		end
	end
	return nil, nil
end

local function drain()
	-- (Read and taken in one turn: a request made while this runs is the
	-- next turn's.)
	local list = requests:peek()
	if type(list) ~= "table" or #list == 0 then
		return
	end
	local index, first = next_free(list)
	if not first then
		return
	end
	local rest = table.clone(list)
	table.remove(rest, index)
	requests:set(rest)
	local web_id, op, arg = first.web, first.op, first.arg
	if op == "make" then
		local made = M.make(first.owner or web_id, web_id, arg)
		answer(first.id, made ~= nil, nil, if made then nil else "the window could not make the page")
		drain()
		return
	end
	-- (This page is busy until its script answers, and only its own requests
	-- wait: `done` frees it, and whatever the list holds then, this page's
	-- next request included, is taken.)
	busy[web_id] = true
	local done = function(ok: boolean, value: any, err: string?)
		answer(first.id, ok, value, err)
		busy[web_id] = nil
		-- (A request that came while this one ran: the effect that noticed
		-- it was told this turn was busy, so it is taken on the next.)
		local list = requests:peek()
		if type(list) == "table" and #list > 0 then
			ui.after(0, drain)
		end
	end
	local web = page(web_id)
	if not web then
		done(false, nil, `the tab's page ({web_id}) is not in this window`)
		return
	end
	if op == "load" then
		pcall(function()
			web:load(arg)
		end)
		done(true, nil)
	elseif op == "reload" then
		pcall(function()
			web:reload()
		end)
		done(true, nil)
	elseif op == "back" then
		pcall(function()
			web:back()
		end)
		done(true, nil)
	elseif op == "forward" then
		pcall(function()
			web:forward()
		end)
		done(true, nil)
	elseif op == "close" then
		local ok, err = pcall(function()
			web:close()
		end)
		done(ok, nil, if ok then nil else tostring(err))
	elseif op == "run" then
		local ok, err = pcall(function()
			web:run(arg)
		end)
		done(ok, nil, if ok then nil else tostring(err))
	elseif op == "eval" then
		eval(web, arg, function(value, err)
			done(err == nil, value, err)
		end)
	else
		done(false, nil, `the host asked for \`{op}\`, which a page does not do`)
	end
end

-- Start what is free now: called as the list changes, and again after a
-- request's turn ends.
local function pump()
	drain()
	local list = requests:peek()
	if type(list) == "table" then
		for _, request in list do
			if request and type(request.web) == "string" and not busy[request.web] then
				ui.after(0, drain)
				return
			end
		end
	end
end

-- Where each page is, as the host reads it: one effect, made once with
-- the module (`install`), that reads every page this module made and writes
-- what it finds. (An effect per page, made while another runs, would be
-- dropped with it; one effect that reads them all follows each.)
-- (Bumped when a page is made: the publish effect follows it, so a page the
-- host asks for after the effect ran is still read.)
local generation = ui.state("browser_bot_pages", 0)

local function publish()
	local _ = generation:get()
	local out: { [string]: any } = {}
	for web_id, web in made do
		local ok, url = pcall(function()
			return (web :: any).url
		end)
		local ok_title, title = pcall(function()
			return (web :: any).title
		end)
		local ok_loading, loading = pcall(function()
			return (web :: any).loading
		end)
		if ok then
			out[web_id] = {
				url = if type(url) == "string" then url else "",
				title = if ok_title and type(title) == "string" then title else "",
				loading = ok_loading and loading == true,
			}
		end
	end
	pages:set(out)
end

-- (The panel's own pages, which this module does not make: followed the
-- same way, so a bot's tab showing one reads where it is.)
function M.follow(web_id: string, web: any)
	made[web_id] = web
	generation:add(1)
end

-- A tab's page for `owner`: the host's id names it, so the panel's strip and
-- the host's registry agree.
function M.make(owner: string, web_id: string, url: string?): any
	local existing = made[web_id]
	if existing then
		return existing
	end
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/panel/browser_api").web(web_id, {
			messages = false,
			new_windows = false,
			inspectable = false,
		})
	end)
	if not ok or not found then
		return nil
	end
	M.follow(web_id, found)
	-- (A bot's tab is a tab of the panel: the person can watch the page and
	-- take it over. The panel's session is the one the bot's chat runs in,
	-- when it has one; a tab with none is the app's page alone.)
	if owner ~= "" then
		local ok, panel = pcall(function(): any
			return (require :: any)("@app/screens/panel")
		end)
		if ok and panel and panel.open_bot_tab then
			pcall(panel.open_bot_tab, owner, { web = web_id, url = url, owner = owner })
		end
	end
	if url and url ~= "" then
		pcall(function()
			found:load(url)
		end)
	end
	return found
end

-- The page navigated, or a script of the page's own swapped its DOM: every
-- ref the host handed out is of the page that was, so it is told to retire
-- them (`browser.changed`, `apps/zgx/src/browser.rs`).
function M.changed(web_id: string)
	(require :: any)("@app/screens/panel/browser_api").changed(web_id)
end

-- The person has the page, or lets it go: their hands are on it, so a bot's
-- call that would act on it is refused (`browser.takeover`).
function M.taken_over(web_id: string, on: boolean)
	(require :: any)("@app/screens/panel/browser_api").taken_over(web_id, on)
end

-- The tab is showing in the panel, or was switched away from.
function M.shown(web_id: string, on: boolean)
	(require :: any)("@app/screens/panel/browser_api").shown(web_id, on)
end

-- The effect that drains the host's requests, once per window.
local installed = false
function M.install()
	if installed then
		return
	end
	installed = true
	ui.effect(function()
		if requests:get() ~= nil then
			pump()
		end
	end)
	-- (What the host reads of each page: its address, title and whether it
	-- is loading, followed to `browser.pages`.)
	ui.effect(publish)
end

return M

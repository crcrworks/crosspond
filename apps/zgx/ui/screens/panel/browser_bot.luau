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
-- the tab it shows), and by the dedicated hidden host window for a tab no
-- panel shows (`Bot.host`, declared by `Bot.declare_host` and opened by the
-- app host): zgx queues a page's commands until its view is in a window, so a
-- page nothing mounts runs nothing. The host window is a window of its own,
-- not the main window, so the page lives on when the main window is hidden,
-- minimized, switched to another chat or closed. That covers a person's tabs
-- as well as a bot's (issue #1040): `Bot.follow` names both, and a chat's
-- `browser` may act on either. A tab a panel shows is the panel's to mount —
-- two views of one page fight over it — so `M.shown` says which, and an
-- `eval` that never answers is given up on (a page's turn is never held for
-- good).)
--   Bot.install()                  the effect that drains the requests
--   Bot.declare_host()             declare the hidden host window (`ui.window`)
--   Bot.host()                     the host window's mount for a tab no panel shows
--   Bot.make(owner, web, url)      a tab's page, made by the panel's factory
--   Bot.follow(web, page)          the panel's own page, where the host reads it
--   Bot.forget(web)                the person closed a page it followed
--   Bot.changed(web, url)          the page navigated, or its DOM moved on:
--                                  the refs the host handed out are stale,
--                                  and the tab is at `url`
--   Bot.taken_over(web, on)        the person has the page, or lets it go
--   Bot.shown(web, on)             the tab shows in the panel, or was
--                                  switched away from

local M = {}

-- How long a page's script gets in the window before this side answers for
-- it. A `web:eval` whose callback never comes — the page has no view in a
-- window, its web process ended — must not hold the page's turn for good
-- (issue #492); the host gives up later than this (`ANSWER_WAIT`,
-- `apps/zgx/src/browser.rs`), so the bot is told here first, in words.
local ANSWER_MS = 15000

-- The host's lists, made once (the host writes them through `shared`).
local requests = ui.shared("browser.requests", {})
local answers = ui.shared("browser.answers", {})
local pages = ui.shared("browser.pages", {})
-- Whether the main window's panel can hold a page's view: the app host sets
-- it false when the main window closes (apps/zgx/src/main.rs), so the hidden
-- host window mounts every bot page even if a panel left its claim behind.
local panel_open = ui.shared("browser.panel_open", true)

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

-- (Bumped when the pages this module made change: the publish effect, and the
-- window's mount for the pages no panel shows, follow it.)
local generation = ui.state("browser_bot_pages", 0)

-- The page `web_id` for a tab: the one made here, else the panel's (a tab
-- that is showing), else the host's page of that id from before a script
-- reload. A page found this way is followed like a made one (`M.follow`
-- bumps `generation`), so the window mounts it: a page put in `made` without
-- that would answer nothing until its deadline (issue #492).
local function page(web_id: string): any
	if made[web_id] then
		return made[web_id]
	end
	local ok, found = pcall(function(): any
		return (require :: any)("@app/screens/panel/browser_api").web(web_id)
	end)
	local web = if ok then found else nil
	if web then
		M.follow(web_id, web)
	end
	return web
end

-- Drain what the host asks. **One request in flight per page**, not one for
-- the whole window: two tabs are two pages, and their scripts run at the
-- same time (the host's registry orders one page's calls; this is the scripts'
-- half of the same rule). Each page's request keeps its own `busy` flag; a
-- request for a page already busy waits for that page's turn.
local busy: { [string]: boolean } = {}

-- The pages whose request is waiting on a script that may never answer, by
-- page: when this side stops waiting (`ui.now`'s milliseconds) and how it
-- answers for it. A timer made inside `drain` would belong to the effect that
-- is running it and go with its next run, so the deadline is kept here and
-- looked at by one ticker for the window (`M.install`).
local waiting: { [string]: { at: number, expire: () -> () } } = {}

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
	-- next request included, is taken. It is kept to once: a callback that
	-- never comes is answered by the timer below, and one that comes late is
	-- a page that found its view again.)
	busy[web_id] = true
	local settled = false
	local done = function(ok: boolean, value: any, err: string?)
		if settled then
			return
		end
		settled = true
		waiting[web_id] = nil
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
		-- (Gone from the window's mount too: a closed page is no view to keep.)
		if made[web_id] == web then
			made[web_id] = nil
			generation:add(1)
		end
		done(ok, nil, if ok then nil else tostring(err))
	elseif op == "run" then
		local ok, err = pcall(function()
			web:run(arg)
		end)
		done(ok, nil, if ok then nil else tostring(err))
	elseif op == "handoff" then
		-- (A person-approved one-time Vault value into its field: the page
		-- fills and answers only whether it did; the value is never read back
		-- or kept in a browser answer.)
		waiting[web_id] = {
			at = ui.now() + ANSWER_MS,
			expire = function()
				done(false, nil, "the approved field fill timed out")
			end,
		}
		eval(web, arg, function(value, err)
			-- (The Rust host parses `{ok}` from the page's JSON answer and
			-- keeps only that boolean; nothing else is read back.)
			done(err == nil, value, err)
		end)
	elseif op == "eval" then
		-- (A page with no view in a window never calls back: zgx queues a
		-- page's commands until one of its views mounts. Answer for it rather
		-- than leave the page's turn held — and the page, and every request
		-- after this one, waiting forever.)
		waiting[web_id] = {
			at = ui.now() + ANSWER_MS,
			expire = function()
				done(
					false,
					nil,
					`the page ({web_id}) did not answer in {ANSWER_MS} ms: its view is not in a window, or its web process is wedged`
				)
			end,
		}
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

-- The tabs the panel is showing (its browser tab says as it mounts and goes,
-- `M.shown`): a page no tab shows is mounted by `M.host`, because zgx queues a
-- page's commands until one of its views is in a window — an unmounted page
-- answers nothing (issue #492).
local shown = ui.state("browser_bot_shown", {} :: { [string]: boolean })

-- Which panel tab holds each bot page's one view, by page (issue #535): a
-- page has one `ui.web` controller, and two `ui.webview` mounts of it fight
-- over which draws. A panel's browser tab claims its page as it mounts, and
-- lets it go as it goes; the last claimant draws it, and when that one goes
-- the one before is here again. A page no panel holds is `M.host`'s.
local holders = ui.state("browser_bot_holders", {} :: { [string]: { string } })

-- `holder` is a panel tab's own name (`<panel key>\0<tab id>`): unique per tab,
-- stable while it lives.
function M.claim(web_id: string, holder: string)
	if web_id == "" or holder == "" then
		return
	end
	local all = holders:peek()
	local list = table.clone(all[web_id] or {})
	local at = table.find(list, holder)
	if at then
		table.remove(list, at)
	end
	table.insert(list, holder)
	holders:set_key(web_id, list)
end

function M.release(web_id: string, holder: string)
	local all = holders:peek()
	local list = table.clone(all[web_id] or {})
	local at = table.find(list, holder)
	if not at then
		return
	end
	table.remove(list, at)
	holders:set_key(web_id, if #list == 0 then nil else list)
end

-- The panel tab drawing this page now, if one is: a follower of the state
-- (what the panel's browser tab reads to know whether it may mount its view).
function M.presenter(web_id: string): string?
	local list = holders:get()[web_id]
	return if list and #list > 0 then list[#list] else nil
end

-- (The panel's own pages, which this module does not make: followed the
-- same way, so a bot's tab showing one reads where it is. A page the person
-- opened (`panel-browser-<tab>`) is also registered with the host's registry
-- so every chat's `browser` can list and act on it; a `bot-<owner>-<n>` page
-- is already there from the host's `open`.)
function M.follow(web_id: string, web: any)
	made[web_id] = web
	generation:add(1)
	if string.sub(web_id, 1, 4) ~= "bot-" then
		(require :: any)("@app/screens/panel/browser_api").followed(web_id)
	end
end

-- The page is gone (the person closed its tab): stop publishing it and let
-- the host's registry forget it. A bot's own page closed through the tool is
-- already forgotten there; its panel's `web:close` ends this side too.
function M.forget(web_id: string)
	if made[web_id] ~= nil then
		made[web_id] = nil
		generation:add(1)
	end
	if string.sub(web_id, 1, 4) ~= "bot-" then
		(require :: any)("@app/screens/panel/browser_api").unfollowed(web_id)
	end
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
-- them (`browser.changed`, `apps/zgx/src/browser.rs`). `url` is where the
-- navigation went, when the event says.
function M.changed(web_id: string, url: string?)
	(require :: any)("@app/screens/panel/browser_api").changed(web_id, url)
end

-- The person has the page, or lets it go: their hands are on it, so a bot's
-- call that would act on it is refused (`browser.takeover`).
function M.taken_over(web_id: string, on: boolean)
	(require :: any)("@app/screens/panel/browser_api").taken_over(web_id, on)
end

-- The tab is showing in the panel, or was switched away from. (The page is
-- mounted by `M.host` while no tab shows it.)
function M.shown(web_id: string, on: boolean)
	shown:set_key(web_id, on or nil)
	local api = (require :: any)("@app/screens/panel/browser_api")
	api.shown(web_id, on)
end

-- The hidden host window's mount for the pages no panel tab shows. A bot works
-- in chats the panel is not showing (a work thread's, before its tab mounts),
-- and a page outside a window runs nothing: zgx queues its `eval` until a view
-- of it mounts, so the bot's first snapshot waited the host's whole timeout
-- for an answer that could not come (issue #492). The mount is a
-- window-sized page clipped to one pixel at the host window's top-left
-- corner: in the layout (so the page is made, attached and laid out at a
-- window's size), never taking a pointer, all but a pixel of it out of sight.
-- The host window itself is unseen (`apps/zgx/src/browser_host.rs`,
-- `host_window_options`), so its hiding does not depend on the main window's
-- visibility or lifetime.
function M.host(): Node
	-- (Every followed page no panel tab shows — the person's and each bot's:
	-- a page the person opened may be in a background tab, and a chat's
	-- `browser` still has to read it.)
	local function hosted(): { string }
		local held = holders:get()
		local open = panel_open:get()
		local ids: { string } = {}
		for web_id in made do
			-- (A panel tab drawing it is the panel's to mount; one that is
			-- not is this window's, so its page runs. When the main window
			-- has closed (`open` false) no panel can draw it: every page is
			-- here, whatever claim it left behind. `shown` is the same fact
			-- from the panel's side, kept for a page whose claim is on its
			-- way.)
			local claimed = open and (shown:peek()[web_id] or held[web_id] ~= nil)
			if not claimed then
				table.insert(ids, web_id)
			end
		end
		table.sort(ids)
		return ids
	end
	-- (Keyed by what is mounted: a page made or closed, a tab shown or
	-- switched away from, or the main panel going away, swaps the content; a
	-- plain build would keep the pages it was made with.)
	return ui.presence(function(): string
		local _ = generation:get()
		local _held = holders:get()
		local _shown = shown:get()
		local _open = panel_open:get()
		return table.concat(hosted(), "\0")
	end, function(): Node
		local views: { Node } = {}
		for _, web_id in hosted() do
			local web = made[web_id]
			table.insert(
				views,
				(require :: any)("@app/screens/panel/browser_api").view {
					id = `browser-bot-host-{web_id}`,
					web = web,
					w = 1280,
					h = 800,
					absolute = true,
					left = 0,
					top = 0,
				}
			)
		end
		return ui.div {
			id = "browser-bot-host",
			-- (One pixel of the page shows, under the host window's corner; the
			-- page itself is laid out at a window's size behind the clip, so
			-- its viewport is what a person's would be.)
			overflow = "hidden",
			table.unpack(views),
		}
	end, { w = 1, h = 1, absolute = true, left = 0, top = 0, pointer_events = "none" })
end

-- The dedicated hidden host window's declaration (`ui.window`): the app host
-- opens it unseen with `host_window_options` and mounts `window_view` in it
-- (apps/zgx/src/main.rs, `open_browser_host_window`); it closes with the main
-- window. It shares this script host and its `ui.web` controllers with the
-- panel, so a viewer tab showing a page and this host mounting it are one
-- controller handed between windows, never a second page.
function M.declare_host()
	local open = ui.state("browser_bot_host_open", true)
	ui.window {
		id = "browser-host",
		title = "Crosspond Browser Host",
		width = 1280,
		height = 800,
		open = open,
		visible = false,
		[1] = M.host(),
	}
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
	-- (The scripts' own deadline: a page whose `eval` never calls back is
	-- answered for, so its turn — and every request behind it — is let go.
	-- The script's, not an effect's: an effect's timers go with its next run.)
	ui.every(250, function()
		local now = ui.now()
		for _, entry in waiting do
			if now >= entry.at then
				entry.expire()
			end
		end
	end)
end

return M

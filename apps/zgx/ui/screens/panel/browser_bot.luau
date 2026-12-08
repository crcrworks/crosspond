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
--   Bot.install()                  the effect that drains the requests
--   Bot.make(owner, url, title)    a tab's page, made by the panel's factory
--   Bot.state(web)                 where the page is, as the host reads it
--   Bot.taken_over(web, on)        the person has the page, or lets it go
--   Bot.views[web]                 the page's node, for a picture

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
	local now = answers:peek()
	local next = table.clone(now)
	next[id] = if ok then { ok = true, value = value } else { ok = false, error = err or "the page refused it" }
	answers:set(next)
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

-- The page `web` for a tab: the panel's own factory (a `ui.web` controller
-- the host keeps by id).
local function page(web_id: string): any
	local ok, found = pcall(function(): any
		return (require :: any)("@app/screens/panel/browser_api").bot(web_id)
	end)
	return if ok then found else nil
end

-- Drain what the host asks: the page's own work, one request at a time (a
-- page's script answers once; the next request waits for it).
local draining = false
local function drain()
	if draining then
		return
	end
	draining = true
	-- (Read and taken in one turn: a request made while this runs is the
	-- next turn's.)
	local list = requests:peek()
	if type(list) ~= "table" or #list == 0 then
		draining = false
		return
	end
	local first = table.remove(list, 1)
	requests:set(list)
	local done = function(ok: boolean, value: any, err: string?)
		answer(first.id, ok, value, err)
		draining = false
	end
	local web_id, op, arg = first.web, first.op, first.arg
	local web = page(web_id)
	if not web then
		done(false, nil, `the tab's page ({web_id}) is not in this window`)
		return
	end
	if op == "make" then
		local made = M.make(first.owner or web_id, web_id, arg)
		done(made ~= nil, nil, if made then nil else "the window could not make the page")
	elseif op == "load" then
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
		M.views[web_id] = nil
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

-- Where each page is, as the host reads it: written as the page moves (its
-- own `on_load`, `on_title`; a tab's view writes the rest as it shows).
local writes: { [string]: any } = {}
function M.follow(web_id: string, web: any)
	if writes[web_id] then
		return
	end
	local last = ui.state(`browser_page_{web_id}`, "")
	writes[web_id] = ui.effect(function()
		local now = {
			url = (web :: any).url,
			title = (web :: any).title,
			loading = (web :: any).loading == true,
		}
		local encoded = `{now.url}\0{now.title}\0{tostring(now.loading)}`
		if encoded == last:peek() then
			return
		end
		last:set(encoded)
		local all = pages:peek()
		pages:set_key(web_id, now)
		local _ = all
	end)
end

-- A tab's page for `owner`: the host's id names it, so the panel's strip and
-- the host's registry agree.
function M.make(owner: string, web_id: string, url: string?): any
	local web = page(web_id)
	if web then
		return web
	end
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/panel/browser_api").web(web_id, {
			profile = nil,
			messages = false,
			new_windows = false,
			inspectable = false,
		})
	end)
	if not ok then
		return nil
	end
	M.follow(web_id, found)
	if url and url ~= "" then
		pcall(function()
			found:load(url)
		end)
	end
	return found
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
			drain()
		end
	end)
end

M.views = {}
return M

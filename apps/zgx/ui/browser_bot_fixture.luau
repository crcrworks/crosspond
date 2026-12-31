-- A bot's browser tab as `screens/panel/browser_bot` runs it (issue #472),
-- mounted on a page stood in for: the fixture is the host's side (it writes
-- `browser.requests`), the scripts are the page's. A test sets a request and
-- reads what the page answered in `browser.answers`.

local Bot = require("@app/screens/panel/browser_bot")
local api = require("@app/screens/panel/browser_api") :: any

-- The page, as the panel's stands in for it: what it is, and where it is.
local calls = ui.state("test_bot_calls", "")
local function note(what: string)
	calls:set(if calls:peek() == "" then what else `{calls:peek()},{what}`)
end

-- Whether the page's own bootstrap ran in it (`script::BASE`), as a real
-- page's `window.__zeronBrowser` would be: the scripts answer only after it,
-- so a host that forgets it fails here exactly as in a window.
local based: { [string]: boolean } = {}

-- A page whose script is held open a turn (a test's way to see two pages at
-- once): `test_bot_hold` names the pages.
local held = ui.state("test_bot_hold", {} :: { [string]: boolean })
-- (The pages a held script is running in now, and the most at once: a test
-- reads these to see two pages in flight.)
local running = ui.state("test_bot_running", {} :: { [string]: number })
local most_running = ui.state("test_bot_most_running", 0)
-- (Held scripts' replies, by page: answered when `test_bot_release` names
-- them.)
local pending: { [string]: any } = {}
local release = ui.state("test_bot_release", {} :: { [string]: boolean })
ui.effect(function()
	local wanted = release:get()
	for web_id in wanted do
		local reply = pending[web_id]
		if reply then
			pending[web_id] = nil
			reply('{"nodes":[],"truncated":false,"url":"https://a.test/","generation":1}', nil)
			local now = table.clone(running:peek())
			now[web_id] = nil
			running:set(now)
		end
	end
end)

-- The host's own actions, stood in for: a test reads what the page told the
-- host (`test_bot_host`).
local host_said = ui.state("test_bot_host", "")
-- Where a changed page's navigation went, when the event named it
-- (issue #534): `web:url`.
local function changed_detail(arg: any): string
	local url = if type(arg.url) == "string" then arg.url else ""
	if url == "" then
		return tostring(arg.web)
	end
	return `{arg.web}:{url}`
end

api.host_call = function(name: string, arg: any)
	local what = if name == "browser.changed" then "changed"
		elseif name == "browser.takeover" then "takeover"
		elseif name == "browser.shown" then "shown"
		elseif name == "browser.follow" then "follow"
		elseif name == "browser.unfollow" then "unfollow"
		else name
	local detail = if name == "browser.changed" then changed_detail(arg)
		elseif name == "browser.takeover" then `{arg.web}:{tostring(arg.on)}`
		elseif name == "browser.shown" then `{arg.web}:{tostring(arg.shown)}`
		elseif name == "browser.follow" or name == "browser.unfollow" then tostring(arg.web)
		else tostring(arg)
	host_said:set(if host_said:peek() == "" then `{what}:{detail}` else `{host_said:peek()},{what}:{detail}`)
end

-- Whether the page's view is in the window yet (`api.view` below): zgx
-- queues a page's commands until one of its views mounts, and a page nothing
-- mounts answers nothing. A fixture that answered anyway would hide exactly
-- the bug it stands in for (issue #492).
local mounted: { [string]: boolean } = {}
-- (Which build mounted it: a presence swap builds the new views and then lets
-- the old ones go, so a cleanup that cleared blindly would say the page left
-- the window while it is still in it.)
local mount_token: { [string]: any } = {}
local queued: { [string]: { { script: string, reply: ((value: any, err: string?) -> ())? } } } = {}

-- The page's own scripts, as `crates/browser/src/script.rs` runs them: `BASE`
-- arms the refs, `SNAPSHOT` reads them and `ACT` works one. Before `BASE`,
-- both answer as the real ones do — an empty tree, and "no page" — so a host
-- that never runs `BASE` fails here as in a window.
local function respond(id: string, script: string, reply: ((value: any, err: string?) -> ())?)
	-- (A script that is held: the test wants to see two pages in flight at
	-- once. `test_bot_hold` holds every eval until `test_bot_release` names
	-- it, and the page counts what is running — `test_bot_running` is the
	-- peak.)
	if held:peek()[id] then
		-- (The peak across pages: `all` holds each page still running, so the
		-- test reads how many at once. The answer waits for
		-- `test_bot_release` to name the page, which the test does after it has
		-- looked.)
		local all = table.clone(running:peek())
		all[id] = (all[id] or 0) + 1
		running:set(all)
		local count = 0
		for _ in all do
			count += 1
		end
		most_running:set(math.max(most_running:peek(), count))
		held:set_key(id, false)
		pending[id] = reply
		return
	end
	if string.find(script, "window.__zeronBrowser = state", 1, true) then
		note("eval:base")
		based[id] = true
		if reply then
			reply(nil, nil)
		end
		return
	end
	if string.find(script, "LIMIT = 400", 1, true) then
		note("eval:snapshot")
		if reply then
			reply(
				if based[id]
					then '{"nodes":[{"ref":"e1","role":"button","name":"Go","depth":1}],"truncated":false,"url":"https://a.test/","title":"A","generation":1}'
					else '{"nodes":[],"truncated":false,"url":"https://a.test/","title":"A"}',
				nil
			)
		end
		return
	end
	note("eval:act")
	if reply then
		reply(
			if based[id]
				then '{"ok":true,"changed":false,"said":"did it"}'
				else '{"ok":false,"error":"no page"}',
			nil
		)
	end
end

api.web = function(id: string, _options: any?): any
	note(`web:{id}`)
	based[id] = based[id] or false
	local url = ui.state(`test_bot_url_{id}`, "")
	local title = ui.state(`test_bot_title_{id}`, "Example")
	local loading = ui.state(`test_bot_loading_{id}`, false)
	return setmetatable({}, {
		__index = function(_, key: string): any
			if key == "url" then
				return url:get()
			elseif key == "title" then
				return title:get()
			elseif key == "loading" then
				return loading:get()
			end
			if key == "load" then
				return function(_self: any, to: string)
					note(`load:{to}`)
					url:set(to)
				end
			end
			if key == "reload" then
				return function()
					note("reload")
				end
			end
			if key == "back" then
				return function()
					note("back")
				end
			end
			if key == "forward" then
				return function()
					note("forward")
				end
			end
			if key == "close" then
				return function()
					note(`close:{id}`)
				end
			end
			if key == "run" then
				return function(_self: any, script: string)
					note(if string.find(script, "LIMIT = 400", 1, true) then "snapshot" else `run:{#script}`)
				end
			end
			if key == "eval" then
				return function(_self: any, script: string, reply: ((value: any, err: string?) -> ())?)
					if not mounted[id] then
						-- (No view of this page in the window: zgx queues the script
						-- until one mounts, and answers nothing before. The mount
						-- below runs what waits.)
						queued[id] = queued[id] or {}
						table.insert(queued[id], { script = script, reply = reply })
						return
					end
					respond(id, script, reply)
				end
			end
			if key == "id" then
				return id
			end
			if key == "focus" then
				return function() end
			end
			return nil
		end,
	})
end

-- What a test asks of the host's actions, through the page's own module:
-- `test_bot_action` holds `name:web:...`, taken and called here (the fixture
-- has no host, so `api.host_call` is the one that records).
local wanted = ui.state("test_bot_action", "")
ui.effect(function()
	local what = wanted:get()
	if type(what) ~= "string" or what == "" then
		return
	end
	wanted:set("")
	local name, rest = string.match(what, "^([^:]+):(.*)$")
	local web, tail = string.match(rest or "", "^([^:]*):?(.*)$")
	if name == "changed" then
		Bot.changed(web, tail)
	elseif name == "takeover" then
		Bot.taken_over(web, tail == "true")
	elseif name == "shown" then
		Bot.shown(web, tail == "true")
	elseif name == "claim" then
		Bot.claim(web, tail)
	elseif name == "release" then
		Bot.release(web, tail)
	elseif name == "follow" then
		Bot.follow(web, api.web(web))
	elseif name == "forget" then
		Bot.forget(web)
	end
end)

Bot.install()

-- The window's mount for the pages no panel tab shows (`Bot.host`): the page's
-- view, stood in for — a test sees which pages are mounted and which a panel's
-- tab is showing instead.
api.view = function(props: any): Node
	-- (A view of the page, in the window: what zgx's mount means for the page —
	-- its queued scripts run now, in order.)
	local id = type(props.web) == "table" and props.web.id or nil
	if id then
		local token = {}
		mount_token[id] = token
		mounted[id] = true
		local waiting = queued[id]
		queued[id] = nil
		if waiting then
			ui.after(0, function()
				for _, call in waiting do
					respond(id, call.script, call.reply)
				end
			end)
		end
		ui.on_cleanup(function()
			if mount_token[id] == token then
				mount_token[id] = nil
				mounted[id] = nil
			end
		end)
	end
	return ui.div { id = props.id or "test-bot-view", w = 1, h = 1 }
end

ui.state("test_bot_ready", false):set(true)
return ui.column {
	id = "bot-page",
	role = "group",
	label = "a bot's tab",
	grow = 1,
	ui.text { "a bot's tab" },
	Bot.host(),
}

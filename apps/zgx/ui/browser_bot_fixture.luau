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

api.web = function(id: string, _options: any?): any
	note(`web:{id}`)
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
					note(if string.find(script, "LIMIT = 400", 1, true) then "eval:snapshot" else "eval:other")
					if reply then
						-- (What a page's script answers: a JSON text.)
						reply('{"nodes":[{"ref":"e1","role":"button","name":"Go","depth":1}],"truncated":false,"url":"https://a.test/","generation":1}', nil)
					end
				end
			end
			if key == "focus" then
				return function() end
			end
			return nil
		end,
	})
end

Bot.install()

ui.state("test_bot_ready", false):set(true)
return ui.column {
	id = "bot-page",
	role = "group",
	label = "a bot's tab",
	grow = 1,
	ui.text { "a bot's tab" },
}

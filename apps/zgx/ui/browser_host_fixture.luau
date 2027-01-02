-- The dedicated hidden host window (`browser_bot.declare_host`) as the app
-- host opens it: the main app's script host declares `browser-host`, and the
-- test mounts that second window (`app:window("browser-host")`) beside the
-- main one. The pages are stood in for: only their mount matters here.

local Bot = require("@app/screens/panel/browser_bot")
local api = require("@app/screens/panel/browser_api") :: any

-- Each page: a controller whose view records that it is mounted.
api.web = function(id: string, _options: any?): any
	local url = ui.state(`test_host_url_{id}`, "")
	local title = ui.state(`test_host_title_{id}`, "Host Page")
	local loading = ui.state(`test_host_loading_{id}`, false)
	return setmetatable({}, {
		__index = function(_, key: string): any
			if key == "url" then
				return url:get()
			elseif key == "title" then
				return title:get()
			elseif key == "loading" then
				return loading:get()
			elseif key == "load" then
				return function(_self: any, to: string)
					url:set(to)
				end
			elseif key == "reload" or key == "back" or key == "forward" or key == "close" then
				return function() end
			elseif key == "run" then
				return function() end
			elseif key == "eval" then
				return function(_self: any, _script: string, reply: ((value: any, err: string?) -> ())?)
					if reply then
						reply('{"nodes":[],"truncated":false,"url":"https://a.test/","generation":1}', nil)
					end
				end
			elseif key == "id" then
				return id
			end
			return nil
		end,
	})
end

api.view = function(props: any): Node
	return ui.div { id = props.id or "test-bot-view", w = 1, h = 1 }
end

api.host_call = function(_name: string, _arg: any) end

-- Panel-side actions the tests drive, through the module's own entry points.
local wanted = ui.state("test_host_action", "")
ui.effect(function()
	local what = wanted:get()
	if type(what) ~= "string" or what == "" then
		return
	end
	wanted:set("")
	local name, rest = string.match(what, "^([^:]+):(.*)$")
	local web, tail = string.match(rest or "", "^([^:]*):?(.*)$")
	if name == "shown" then
		Bot.shown(web, tail == "true")
	elseif name == "claim" then
		Bot.claim(web, tail)
	elseif name == "release" then
		Bot.release(web, tail)
	end
end)

Bot.install()
Bot.declare_host()

return ui.column {
	id = "browser-host-fixture-main",
	ui.text { "main window (no bot mount here)" },
}

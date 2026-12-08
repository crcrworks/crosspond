--!strict
-- A bot's own Dashboard script, drawn inside its Dashboard (issue #425,
-- Phase 2). The page is the bot's `dashboard.luau`, read through the engine
-- (`account/dashboards`, `GetBotDashboard`) and run in the visual sandbox
-- (`@ds/visual_page`): the same tree a visual's script builds, given the
-- bot's read-only data as `data`, and able to ask the app to navigate
-- (`ui.open`) and nothing more.
--
-- What this component does with the four states:
--
--   loading   the caller's default Dashboard, untouched: a read of the script
--             never blanks the page a person is looking at
--   missing   the same — no file is the ordinary case
--   broken    the default Dashboard, with a notice above it naming why, so a
--             broken file is explained rather than silently ignored
--   ready     the page, and — if the script throws while rendering — the
--             default again, with the script's own message in the notice
--
-- It is the fallback half of the issue's Phase 2: the default Dashboard is
-- never taken away by a file, and what a file did wrong is on the page.

local ds = require("@ds")
local Icon = require("@ds/icon")
local locale = require("@ds/locale")
local material = require("@ds/material")
local dashboards = require("@account/dashboards")
local Visual = require("@ds/visual")

export type Props = {
	bot: string,
	-- The bot's data, as the page reads it: plain tables (its profile, chats,
	-- threads, tasks, automations), built by the Dashboard from the stores.
	data: () -> any,
	-- The device that holds the bot's home, when it is not this one.
	device: (() -> string?)?,
	-- What a page's ask does, by `what`: the Dashboard's own navigation
	-- (`dashboards.allowed` says which asks arrive at all).
	acting: (what: string, id: string?) -> (),
	-- What stands instead of the page when there is none (the Phase 1
	-- Dashboard). Drawn under a notice when the script is broken.
	fallback: () -> Node,
}

-- A notice above the default Dashboard: the script is there and could not be
-- drawn. One quiet row in the Dashboard's own surface, with the reason in
-- plain words and the script's own message behind it. (`what` says which:
-- the whole script failed to load, or one of its controls threw while the
-- tree it last drew stays above.)
local function notice(id: string, error: () -> string, what: string?): Node
	return ui.column {
		id = id,
		class = "bot-dashboard-page-notice",
		w_full = true,
		rounded = "$radius.lg",
		bg = material.pick("$zeron.settings.tint", "$zeron.settings.card"),
		border = 1,
		border_color = "$zeron.settings.edge",
		px = "$space.2",
		py = "$space.2",
		gap = "$space.1",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ui.div { shrink = 0, color = "$text.tertiary", Icon { name = "widget", size = 14 } },
			ui.text {
				w_full = true,
				grow = 1,
				min_w = 0,
				wrap = true,
				text_size = "$font.size.sm",
				color = "$text.secondary",
				locale.t(what or "bot_dashboard.page_broken"),
			},
		},
		ui.text {
			id = id .. "-why",
			w_full = true,
			wrap = true,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
			error,
		},
	}
end

return ui.component(function(props: Props): Node
	local bot = props.bot
	-- (The page's script is read through the engine, once per stamp, with the
	-- bot's data **and** the device that holds its home: one read, so the page
	-- is started with the tables it reads and is never asked of the wrong
	-- device. A rewritten `dashboard.luau` is a newer stamp, which reads it
	-- again — the hot reload.)
	ui.effect(function()
		local device = props.device and props.device() or nil
		dashboards.follow(bot, device, props.data())
	end)
	-- (The bot's stores moving reach a page already on screen as newer tables,
	-- through the host alone: no second `GetBotDashboard`. The same tables are
	-- not a change, so a mount's first pass does nothing.)
	ui.effect(function()
		local data = props.data()
		dashboards.data(bot, data)
	end)
	local revision = ui.computed(function(): number
		return dashboards.revision(bot)
	end)
	-- (The page's own asks, read whenever its tree changed: only navigations
	-- are acted on — the seam, `dashboards.allowed`.)
	ui.effect(function()
		revision:get()
		for _, ask in dashboards.asks(bot) do
			if dashboards.allowed(ask) then
				props.acting(ask.what, ask.id)
			end
		end
	end)
	local snapshot = ui.computed(function(): any
		revision:get()
		return dashboards.of(bot)
	end)
	local state = ui.computed(function(): string
		local now = snapshot:get()
		if now == nil then
			return "loading"
		end
		local said = now.state or "missing"
		-- (A page that never drew a first tree is broken however the answer
		-- was framed: the engine said `ready` and the script threw while
		-- rendering it, so there is nothing to show and a reason to name.)
		if said == "ready" and now.tree == nil and now.error ~= nil then
			return "broken"
		end
		return said
	end)
	local error = ui.computed(function(): string
		local now = snapshot:get()
		return if now and now.error then tostring(now.error) else ""
	end)
	-- (A page gone from the screen lets its VM go: the host keeps the tree it
	-- last drew, so nothing is lost, and a Dashboard shown again runs the
	-- script it has.)
	ui.on_cleanup(function()
		if state:peek() == "ready" then
			dashboards.release(bot)
		end
	end)

	local function page(): Node
		return Visual.Page {
			bot = bot,
			snapshot = snapshot,
			revision = revision,
			-- (The page's own calls, so a Dashboard (or a fixture) can stand in
			-- for the host's: a page's handler is a handler, whatever runs it.)
			event = function(handler: number?, arg: any?)
				dashboards.event(bot, handler, arg)
			end,
			draw = function(arg: any): any
				return dashboards.draw(bot, arg)
			end,
		}
	end
	return ui.presence(function(): string
		return state:get()
	end, function(now: string): Node
		-- (Reading the script never blanks the page: the default Dashboard
		-- stands until the bot's own is ready, then gives way to it.)
		if now == "loading" or now == "missing" then
			return props.fallback()
		end
		if now == "broken" then
			return ui.column {
				id = "bot-dashboard-fallback",
				w_full = true,
				gap = "$space.2",
				notice("bot-dashboard-page-error", error),
				props.fallback(),
			}
		end
		-- (Ready: the page. A script that threw *after* drawing keeps the tree
		-- it last drew, with the message beside it — the ADR's rule, and why
		-- the notice is here and the page is not taken away. One that never
		-- drew a tree at all is `broken` above, with the fallback.)
		local page_error = ui.computed(function(): string
			local now2 = snapshot:get()
			if now2 and now2.error and now2.tree then
				return tostring(now2.error)
			end
			return ""
		end)
		return ui.column {
			id = "bot-dashboard-custom",
			w_full = true,
			gap = "$space.2",
			ui.show(function(): boolean
				return page_error:get() ~= ""
			end, notice("bot-dashboard-page-error", page_error, "bot_dashboard.page_failed")),
			page(),
		}
	end, { w_full = true })
end)

--!strict
-- The bot browser tabs the person may watch (issue #535), as the Browser's
-- start page lists them (issue #561: one Browser, for the person and for
-- the agents).
--
-- A bot's page is one of the app's own `ui.web` pages (ADR 0080), so the
-- viewer does not mirror it and does not take a screenshot: a row opens the
-- actual page (`Panel.open_bot_tab`) in a browser tab of the panel, by the
-- page's own id. This module is only the list: which tabs exist, whose
-- thread or task each is, and where it is. The browser tab then carries the
-- same id the host's registry acts on, so the person sees the bot's clicks
-- as they happen and can take the page over with the browser tab's own
-- toggle.
--
-- A row's × ends the bot's tab itself (issue #565) — the page the bot works
-- in, not a viewer of it: the person is the owner, so what they close is the
-- tab. It is the call a bot's own `close` makes (`browser_api.close_tab`),
-- and the bot's next call naming that tab is answered there is no such tab.
--
-- Nothing here opens a tab by itself: a row exists because a bot opened one.
--
--   BotBrowser.List { id, scope, open_bot }
--   BotBrowser.title()   what the section is called

local IconButton = require("@ds/icon_button").IconButton
local PanelHome = require("@ds/panel_home")
local api = require("@app/screens/panel/browser_api")

local M = {}

function M.title(): string
	return ui.t("panel.bot_browser.title"):get()
end

export type Props = {
	-- The browser tab's id (each tab's list has its own element ids and
	-- its own poll).
	id: string,
	-- A thread's browser tab lists that chat's tabs alone (issue #561);
	-- nil (the Browser opened from the panel's home) lists every bot's.
	scope: string?,
	-- Open one row's page as a browser tab: the panel's `open_bot_tab`.
	open_bot: ((row: any) -> ())?,
}

M.List = ui.component(function(props: Props): Node
	local id = props.id
	local only = props.scope

	local rows = ui.use_state(nil :: { any }?)
	local asked = ui.use_state(false)
	local failed = ui.use_state(false)

	local function unavailable()
		asked:set(true)
		failed:set(true)
	end

	local function ask()
		-- (A call the host never registered throws before it can answer; left
		-- unguarded that made the page show its heading and nothing else,
		-- forever, instead of the error state. Issue #541. What a real call
		-- returns is a promise userdata, not a table, so the read is only
		-- asked whether it threw — never what shape it has (issue #549).)
		local attached = api.tabs_after(function(got: any)
			local list: { any } = {}
			if type(got) == "table" then
				for _, row in got do
					-- (A tab the app no longer holds is not a row; one of
					-- another chat is not this thread's.)
					if type(row) == "table" and (only == nil or row.owner == only) then
						table.insert(list, row)
					end
				end
			end
			rows:set(list)
			asked:set(true)
			failed:set(false)
		end, unavailable)
		if not attached then
			unavailable()
		end
	end

	-- (The list follows while it shows: a bot opens, navigates and closes a
	-- tab without asking this page to redraw itself.)
	ui.effect(function()
		ask()
		ui.every(1500, ask)
	end)

	local function open_row(row: any)
		if props.open_bot then
			props.open_bot(row)
		end
	end

	-- (The person's × on a row: the bot's tab itself ends, not a viewer's copy
	-- of it. The list asks again at once rather than waiting for its poll, so
	-- the row goes as the close lands.)
	local function close_row(row: any)
		api.close_tab(row, function()
			ask()
		end)
	end

	-- One row: the page, whose thread or task it is, and the × that ends it.
	-- (Its own component, through `ui.each`: what shows the × is that row's
	-- own — the pointer's place or the keyboard's.)
	local function tab_row(row: any): Node
		local hovered = ui.use_state(false)
		local close_focused = ui.use_state(false)
		local owner = tostring(row.owner or "")
		local title = if type(row.title) == "string" and row.title ~= "" then row.title else owner
		local page = if type(row.pageTitle) == "string" and row.pageTitle ~= "" then row.pageTitle else nil
		local url = if type(row.url) == "string" then row.url else ""
		local site = api.host_of(url) or url
		local kind = if row.isTask
			then ui.t("panel.bot_browser.task"):get()
			else ui.t("panel.bot_browser.thread"):get()
		local web = tostring(row.web or row.id)
		return PanelHome.Row {
			id = `panel-bot-browser-tab-{web}`,
			icon = "global",
			label = if page then page else site,
			trail = ui.row {
				gap = "$space.1",
				items = "center",
				ui.text {
					`{title} · {kind}`,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
					shrink = 0,
				},
				-- (The tab's own ×, standing where the panel's tab strip keeps
				-- it: quiet, and there under the pointer or with the keyboard on
				-- it, its box held either way so nothing moves.)
				IconButton {
					id = `panel-bot-browser-close-{web}`,
					icon = "close",
					label = ui.t("panel.bot_browser.close"),
					tooltip_side = "left",
					size = "sm",
					tone = "quiet",
					opacity = function(): number
						return if hovered:get() or close_focused:get() then 1 else 0
					end,
					on_focus = function()
						close_focused:set(true)
					end,
					on_blur = function()
						close_focused:set(false)
					end,
					on_click = function()
						close_row(row)
					end,
				},
			},
			tooltip = if url ~= "" then url else title,
			on_hover = function(inside: boolean)
				hovered:set(inside)
			end,
			on_click = function()
				open_row(row)
			end,
		}
	end

	local function chooser(asked_now: boolean, list: { any }?, failed_now: boolean): Node
		local box: { [any]: any } = {
			id = `panel-bot-browser-{id}`,
			w_full = true,
			grow = 1,
			min_h = 0,
			gap = "$space.1",
		}
		table.insert(box, PanelHome.Heading { label = ui.t("panel.bot_browser.title") })
		if failed_now then
			table.insert(box, ui.text {
				function(): string
					return ui.t("panel.bot_browser.error_title"):get()
				end,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.tertiary",
				wrap = true,
				live = "polite",
			})
			return ui.column(box)
		end
		if asked_now and (list == nil or #list == 0) then
			local scoped = only ~= nil
			local key = if scoped
				then "panel.bot_browser.empty_thread_title"
				else "panel.bot_browser.empty_title"
			table.insert(box, ui.text {
				function(): string
					return ui.t(key):get()
				end,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.tertiary",
				wrap = true,
			})
			return ui.column(box)
		end
		table.insert(box, ui.each(list or {}, tab_row, {
			key = function(row: any): string
				return tostring(row.web or row.id)
			end,
			w_full = true,
			gap = "$space.1",
		}))
		return ui.column(box)
	end

	-- (A presence, because a script's tree is built once: the key names what
	-- the list holds — which tabs, asked or not, failed or not — so each ask
	-- that changes the answer rebuilds the page.)
	return ui.presence(function(): string
		local list = rows:get() or {}
		local keys: { string } = {}
		for _, row in list do
			table.insert(keys, `{tostring(row.web or row.id)}={tostring(row.url)}`)
		end
		return `list:{if asked:get() then 1 else 0}:{if failed:get() then 1 else 0}:{table.concat(keys, ",")}`
	end, function(): Node
		return chooser(asked:peek(), rows:peek(), failed:peek())
	end, { w_full = true, grow = 1, min_h = 0 })
end)

return M

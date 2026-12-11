--!strict
-- The bot browser tabs the person may watch (issue #535): the panel's
-- browser list, the way the desktop tab lists running GUI environments
-- (issue #518).
--
-- A bot's page is one of the app's own `ui.web` pages (ADR 0080), so the
-- viewer does not mirror it and does not take a screenshot: it *mounts the
-- page itself*, in a browser tab of the panel, by the page's own id. This
-- module is only the list: which tabs exist, whose thread or task each is,
-- and where it is. Selecting one opens the actual page (`Panel.open_bot_tab`),
-- which carries the same id the host's registry acts on, so the person sees
-- the bot's clicks as they happen and can take the page over with the
-- browser tab's own toggle.
--
-- Nothing here opens a tab by itself: a row exists because a bot opened one.
--
--   BotBrowser.BotBrowser { key, tab, session, open_bot }
--   BotBrowser.title()   what the tab is called

local ds = require("@ds")
local PanelHome = require("@ds/panel_home")
local state = require("@app/screens/panel/state")
local api = require("@app/screens/panel/browser_api")

type Tab = state.Tab

local M = {}

function M.title(): string
	return ui.t("panel.tab.bot_browser"):get()
end

export type Props = {
	key: string,
	tab: string,
	project: any?,
	session: any?,
	-- Open one row's page as a browser tab of this panel: the panel's
	-- `open_bot_tab`, with the page's own id and the chat it belongs to.
	open_bot: ((row: any) -> ())?,
}

M.BotBrowser = ui.component(function(props: Props): Node
	local id = props.tab
	-- (A thread's lane opens the list filtered to its own chat; the panel's
	-- home opens every bot's tab.)
	local only = ui.computed(function(): string?
		local t = state.find(props.key, id)
		return if t and type(t.chat) == "string" and t.chat ~= "" then t.chat else nil
	end)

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
			local mine = only:peek()
			if type(got) == "table" then
				for _, row in got do
					-- (A tab the app no longer holds is not a row; one of
					-- another chat is not this thread's.)
					if type(row) == "table" and (mine == nil or row.owner == mine) then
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
	-- tab without asking this pane to redraw itself.)
	ui.effect(function()
		ask()
		ui.every(1500, ask)
	end)

	local function open_row(row: any)
		if props.open_bot then
			props.open_bot(row)
		end
	end

	local function chooser(asked_now: boolean, list: { any }?, failed_now: boolean): Node
		local box: { [any]: any } = {
			id = `panel-bot-browser-{id}`,
			w_full = true,
			grow = 1,
			min_h = 0,
			gap = "$space.1",
			py = "$space.2",
		}
		if failed_now then
			table.insert(box, ds.EmptyState {
				id = `panel-bot-browser-error-{id}`,
				icon = "global",
				size = "sm",
				fill = true,
				title = ui.t("panel.bot_browser.error_title"):get(),
				body = ui.t("panel.bot_browser.error_body"):get(),
			})
			return ui.column(box)
		end
		if asked_now and (list == nil or #list == 0) then
			local scoped = only:get() ~= nil
			table.insert(box, ds.EmptyState {
				id = `panel-bot-browser-empty-{id}`,
				icon = "global",
				size = "sm",
				fill = true,
				title = ui.t(if scoped
					then "panel.bot_browser.empty_thread_title"
					else "panel.bot_browser.empty_title"):get(),
				body = ui.t(if scoped
					then "panel.bot_browser.empty_thread_body"
					else "panel.bot_browser.empty_body"):get(),
			})
			return ui.column(box)
		end
		table.insert(box, PanelHome.Heading { label = ui.t("panel.bot_browser.title") })
		for index, row in list or {} do
			local owner = tostring(row.owner or "")
			local title = if type(row.title) == "string" and row.title ~= "" then row.title else owner
			local page = if type(row.pageTitle) == "string" and row.pageTitle ~= "" then row.pageTitle else nil
			local url = if type(row.url) == "string" then row.url else ""
			local site = api.host_of(url) or url
			local kind = if row.isTask
				then ui.t("panel.bot_browser.task"):get()
				else ui.t("panel.bot_browser.thread"):get()
			local web = tostring(row.web or row.id or index)
			table.insert(box, PanelHome.Row {
				id = `panel-bot-browser-tab-{web}`,
				icon = "global",
				label = if page then page else site,
				trail = ui.text {
					`{title} · {kind}`,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
					shrink = 0,
				},
				tooltip = if url ~= "" then url else title,
				on_click = function()
					open_row(row)
				end,
			})
		end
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

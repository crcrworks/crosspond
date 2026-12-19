--!strict
-- GitHub: your pull requests in Crosspond, as a plugin built only from what any
-- plugin can use. GitHub is asked through its CLI as you're signed in to it
-- on this Mac (`zeron.run`, "commands": ["gh"]), what it says kept in the
-- plugin's own database (`zeron.db`).
-- Everything it draws is Crosspond's design system, lent to plugins (`@ds`), so
-- it follows the template in use.
--
-- Step 1: each session's pull request beside its title in the sidebar, the
-- design system's pull request badge (badge.luau); its state and title in
-- the session's hover card (card_row.luau), not a tooltip; a click opens
-- its session and the pull request in that chat's panel.
--
-- Step 2: that pull request in the chat's panel (`github-pr` tabs), the
-- gallery's review: Summary, Code, Activity (viewer.luau).
--
-- Step 3: the pull request board, a page of its own (board.luau). And
-- notifications as your pull requests move (notices.luau).
--
-- Step 4: a GitHub overview widget for the Bot Dashboard's add-widget palette
-- (overview.luau), opt-in and asked only while it is on a Dashboard.

local zeron = require("./zeron")("github")
local Badge = require("./badge")
local CardRow = require("./card_row")
local ThreadChip = require("./chip")
-- GitHub through gh, as you're signed in on this Mac (pulls.luau), and each
-- session's pull request, kept up to date (watch.luau).
local pulls = require("./pulls")(zeron)
local watch = require("./watch")(zeron, pulls)
local Viewer = require("./viewer")(zeron, pulls)
local Board = require("./board")(zeron, pulls, Viewer)
local Task = require("./task")(zeron, watch, pulls)
-- Merged and closed pull requests, said (notices.luau).
require("./notices")(zeron, watch)
-- Its Bot Dashboard widget, offered in the add palette ("widgets.add").
require("./overview")(zeron, pulls)

zeron.place {
	at = ".session-title",
	after = function(): Node
		local id = zeron.need("session").id
		local pr = watch.pr(id)
		-- The row's session's panel (read here: a click comes later).
		local panel = zeron.context("panel")
		return ui.show(function(): boolean
			return pr() ~= nil
		end, Badge {
			words = zeron,
			pr = pr,
			on_open = function()
				local now = pr()
				if now and panel then
					-- Its session, then the pull request in its panel.
					zeron.open({ session = id })
					panel.open_tab {
						kind = "github-pr",
						-- (Named by what it is: its title, its number while it has none.)
						title = if now.title and now.title ~= "" then now.title else `#{now.number}`,
						icon = "pull-request",
						data = { url = now.url, number = now.number, session = id },
					}
				end
			end,
		})
	end,
}

-- The same pull request in the session's hover card, a row under its
-- branch (Crosspond's card), where the badge's state and title are said: the
-- badge has no tooltip of its own.
zeron.place {
	at = ".session-card-end",
	after = function(): Node
		local pr = watch.pr(zeron.need("session").id)
		return ui.show(function(): boolean
			return pr() ~= nil
		end, CardRow(pr))
	end,
}

-- On a loose single thread's rows (composer trays, panel lists, message
-- chips): the fallback PR chip (`zeron.thread.pr`, given the thread's chat id).
-- A thread held by a Task shows its PR on the Task row instead (issue #861).
zeron.place {
	at = "slot:zeron.thread.pr",
	after = function(): Node
		local id = zeron.need("thread")
		local pr = watch.pr(id)
		local panel = zeron.context("panel")
		return ThreadChip {
			words = zeron,
			pr = pr,
			on_open = function()
				local now = pr()
				if now and panel then
					panel.open_tab {
						kind = "github-pr",
						title = if now.title and now.title ~= "" then now.title else `#{now.number}`,
						icon = "pull-request",
						data = { url = now.url, number = now.number, session = id },
					}
				end
			end,
		}
	end,
}

-- On a Task row and in its detail (Tasks tray, bot pane, Dashboard):
-- the task's linked GitHub issue and its threads' aggregated pull requests
-- with CI state (`zeron.task.links`, given the task's links view — issue #861).
zeron.place {
	at = "slot:zeron.task.links",
	after = function(): Node
		local task = zeron.live("task")
		local panel = zeron.context("panel")
		if type(task()) ~= "table" then
			return ui.div {}
		end
		return Task.Links {
			task = task,
			panel = if panel ~= nil then { open_tab = panel.open_tab } else nil,
		}
	end,
}

-- In the Git plugin's Changes head (its `git.branch` slot): this branch's
-- pull request, or Create pull request (git_slot.luau).
local GitSlot = require("./git_slot")(zeron, watch)
zeron.place {
	at = "slot:git.branch",
	after = GitSlot.build,
}

-- In the Git plugin's History: faces, pull requests, its page on GitHub
-- (git_history.luau).
require("./git_history")(zeron, pulls)

-- In the panel home's details (core's `zeron.panel.details` slot): the
-- session's pull request, under its branch (panel_row.luau).
zeron.place {
	at = "slot:zeron.panel.details",
	after = require("./panel_row")(zeron, watch),
}

zeron.tab("github-pr", function(tab: any): Node
	return Viewer { tab = tab }
end)

-- Step 3: the pull request board, a page of its own in the sidebar.
zeron.page {
	id = "pulls",
	-- (A function: the sidebar's entry follows the language.)
	title = zeron.t("page.pulls"),
	icon = "pull-request",
	build = function(page: any): Node
		-- (Props of its own: what a place gives is read-only. Its panel: the
		-- page's own, where a pull request opens as a tab.)
		return Board { page = page, panel = zeron.context("panel") }
	end,
}

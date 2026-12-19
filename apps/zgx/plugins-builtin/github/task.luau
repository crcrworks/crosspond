--!strict
-- A task's GitHub links (issue #861): its one linked issue, with open/closed
-- state, and the pull requests its threads produce, with their CI state. The
-- PRs are the same ones the thread rows watched before (#787): each thread
-- chat's existing watch (`watch.pr`) is read and deduplicated by URL, plus the
-- workflow's published PR URL when its thread has not resolved yet. A click on
-- an issue opens it on GitHub; a click on a PR opens it in the panel as the
-- thread chip did.

local Icon = require("@ds/icon")
local control = require("@ds/control")
local ThreadChip = require("./chip")

local STATES: { [string]: boolean } = { open = true, closed = true }

return function(zeron: any, watch: any, pulls: any)
	local M = {}

	-- Issue state kept per URL: one read shared by every row that shows it.
	local issue_cells: { [string]: any } = {}
	local issue_asked: { [string]: boolean } = {}
	local function issue_state(url: string): any
		local cell = issue_cells[url]
		if not cell then
			local hash = 5381
			for i = 1, #url do
				hash = (hash * 33 + string.byte(url, i)) % 2147483647
			end
			cell = ui.state(`github_issue_{hash}`, false)
			issue_cells[url] = cell
		end
		if not issue_asked[url] then
			issue_asked[url] = true
			local function heard(value: any)
				if type(value) == "table" then
					cell:set(value)
				end
			end
			pulls.issue(url, false, heard):after(heard, function()
				issue_asked[url] = false
			end)
		end
		return cell
	end

	local IssueChip = ui.component(function(props: { issue: any, state: () -> any, on_open: () -> (), words: any }): Node
		local function current(): any
			return props.state()
		end
		local function state(): string
			local s = current()
			local word = if type(s) == "table" and type(s.state) == "string" then s.state else "open"
			return if STATES[word] then word else "open"
		end
		local function label(): string
			local number = props.issue.number or 0
			return props.words.s(if state() == "closed" then "chip.issue_closed" else "chip.issue_open", { number = number })
		end
		return ui.presence(state, function(word: string): Node
			return ui.row {
				class = `github-issue-chip github-issue-chip-{word}`,
				relative = true,
				shrink = 0,
				h = 18,
				min_w = 18,
				px = "$zeron.space.tight",
				gap = "$zeron.space.hair",
				items = "center",
				justify = "center",
				rounded = "$radius.sm",
				color = `$zeron.pr.{if word == "closed" then "closed" else "open"}`,
				opacity = "$zeron.badge.ink",
				cursor = "pointer",
				role = "link",
				label = label,
				focus = control.ring,
				on_click = props.on_open,
				ui.div {
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					rounded = "$radius.sm",
					bg = `$zeron.pr.{if word == "closed" then "closed" else "open"}`,
					opacity = "$zeron.badge.wash",
					pointer_events = "none",
				},
				ui.text {
					`#{props.issue.number or 0}`,
					literal = true,
					shrink = 0,
					tabular = true,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				},
				ui.div {
					class = "github-issue-chip-state",
					w = 10,
					h = 10,
					shrink = 0,
					items = "center",
					justify = "center",
					if word == "closed" then Icon { name = "check-circle", size = 10 } else Icon { name = "checklist", size = 10 },
				},
			}
		end)
	end)

	-- The task row/detail's links: its issue (if any) and each distinct PR of
	-- its threads (plus the workflow's published PR before the watch settles).
	M.Links = ui.component(function(props: { task: () -> any, panel: any? }): Node
		local function task(): any
			local t = props.task()
			return if type(t) == "table" then t else nil
		end
		local first = task()
		if first == nil then
			return ui.div {}
		end
		-- Register each thread chat's existing watch once for this row.
		local watched: { [string]: () -> any } = {}
		for _, chat in ipairs(first.threads or {}) do
			if type(chat) == "string" and chat ~= "" and watched[chat] == nil then
				watched[chat] = watch.pr(chat)
			end
		end
		local prs = ui.computed(function(): { any }
			local t = task() or {}
			local out: { any } = {}
			local seen: { [string]: boolean } = {}
			local function add(pr: any, session: string?)
				if type(pr) ~= "table" or type(pr.number) ~= "number" then
					return
				end
				local key = if type(pr.url) == "string" and pr.url ~= "" then pr.url else tostring(pr.number)
				if seen[key] then
					return
				end
				seen[key] = true
				table.insert(out, { key = key, pr = pr, session = session or t.id or "" })
			end
			for _, chat in ipairs(t.threads or {}) do
				local get = if type(chat) == "string" then watched[chat] else nil
				if get then
					add(get(), chat)
				end
			end
			-- The workflow's published pull request, while its thread's watch has
			-- not told it yet: the same chip without CI until the watch does.
			local proposal = t.proposal
			if type(proposal) == "string" and proposal ~= "" and not seen[proposal] then
				local owner, name, number = pulls.parse(proposal)
				if owner and number then
					local session = if type((t.threads or {})[1]) == "string" then t.threads[1] else t.id
					add({ number = number, title = "", url = proposal, state = "open" }, session)
				end
			end
			return out
		end)
		local function pr_for(key: string): any
			for _, row in ipairs(prs:get()) do
				if row.key == key then
					return row.pr
				end
			end
			return nil
		end
		local function session_for(key: string): string?
			for _, row in ipairs(prs:get()) do
				if row.key == key then
					return row.session
				end
			end
			return nil
		end
		local issue_url = ui.computed(function(): string
			local t = task()
			local issue = t and t.issue
			return if type(issue) == "table" and type(issue.url) == "string" then issue.url else ""
		end)
		local children: { Node } = {
			ui.presence(issue_url, function(url: string): Node
				if url == "" then
					return ui.div {}
				end
				local t = task()
				local issue = t and t.issue
				if type(issue) ~= "table" then
					return ui.div {}
				end
				local cell = issue_state(url)
				return IssueChip {
					issue = issue,
					state = function(): any
						return cell:get()
					end,
					on_open = function()
						zeron.open_url(url)
					end,
					words = zeron,
				}
			end),
		}
		table.insert(children, ui.each(prs, function(row: any): Node
			return ThreadChip {
				words = zeron,
				pr = function(): any
					return pr_for(row.key)
				end,
				on_open = function()
					local pr = pr_for(row.key)
					if type(pr) ~= "table" then
						return
					end
					local session = session_for(row.key)
					if props.panel then
						props.panel.open_tab {
							kind = "github-pr",
							title = if type(pr.title) == "string" and pr.title ~= "" then pr.title else `#{pr.number}`,
							icon = "pull-request",
							data = { url = pr.url, number = pr.number, session = session },
						}
					elseif type(pr.url) == "string" then
						zeron.open_url(pr.url)
					end
				end,
			}
		end, {
			key = function(row: any): string
				return row.key
			end,
		}))
		return ui.row {
			class = "github-task-links",
			shrink = 0,
			items = "center",
			gap = "$zeron.space.hair",
			table.unpack(children),
		}
	end)

	return M
end

--!strict
-- GitHub's overview in the Bot Dashboard's GitHub widget: a repository's open
-- issues assigned to you, open pull requests, pull requests waiting for your
-- review, and failing checks, asked through gh and kept like the board's
-- pages. The repository is the bot's linked project (the first whose folder
-- resolves to one on GitHub), or the `repository` setting ("owner/name") when
-- set. Nothing is asked until this widget is on a Dashboard.

local control = require("@ds/control")

local QUERY = [[
query($q_issues: String!, $q_prs: String!, $q_review: String!, $q_ci: String!) {
  issues: search(query: $q_issues, type: ISSUE, first: 1) { issueCount }
  prs: search(query: $q_prs, type: ISSUE, first: 1) { issueCount }
  review: search(query: $q_review, type: ISSUE, first: 1) { issueCount }
  ci: search(query: $q_ci, type: ISSUE, first: 1) { issueCount }
}
]]

local FRESH_SECONDS = 5 * 60

local function valid_repo(value: any): string?
	if type(value) ~= "string" then
		return nil
	end
	local trimmed = string.match(value, "^%s*(.-)%s*$") or value
	local owner, name = string.match(trimmed, "^([%w%-%._]+)/([%w%-%._]+)$")
	if not owner or owner == "." or owner == ".." or name == "." or name == ".." then
		return nil
	end
	return `{owner}/{name}`
end

local function count(value: any): number
	local n = if type(value) == "table" then value.issueCount else nil
	return if type(n) == "number" and n >= 0 then math.floor(n) else 0
end

local function shape(data: any): any
	return {
		issues = count(data.issues),
		prs = count(data.prs),
		review = count(data.review),
		ci = count(data.ci),
	}
end

return function(zeron: any, pulls: any)
	local function overview(repository: string, refresh: boolean, kept: (any) -> ()): any
		local key = `overview:{repository}`
		return pulls.task(function(resolve, reject)
			local function ask()
				pulls.graphql(QUERY, {
					q_issues = `repo:{repository} is:issue is:open assignee:@me`,
					q_prs = `repo:{repository} is:pr is:open`,
					q_review = `repo:{repository} is:pr is:open review-requested:@me`,
					q_ci = `repo:{repository} is:pr is:open status:failure`,
				}):after(function(data: any)
					local s = shape(data or {})
					s.repository = repository
					s.fetchedAt = os.date("!%Y-%m-%dT%H:%M:%SZ")
					pulls.keep(key, s)
					resolve(s)
				end, reject)
			end
			if refresh then
				ask()
				return
			end
			pulls.cached(key, function(value: any?, at: number?)
				if type(value) == "table" then
					kept(value)
					if at and os.time() - at < FRESH_SECONDS then
						resolve(value)
						return
					end
				end
				ask()
			end)
		end)
	end

	local function Widget(widget: any): Node
		local setting = zeron.setting("repository")
		local status = ui.use_state("loading")
		local repo = ui.use_state(nil :: string?)
		local data = ui.use_state(nil :: any)
		local why = ui.use_state(nil :: string?)
		local technique = 0
		local source_seen: string? = nil

		local function project_ids(): { string }
			local out: { string } = {}
			if type(widget) == "table" and type(widget.projects) == "table" then
				for _, id in widget.projects do
					if type(id) == "string" and id ~= "" then
						table.insert(out, id)
					end
				end
			end
			return out
		end

		local function load(refresh: boolean?)
			technique += 1
			local mine = technique
			if refresh ~= true or data:peek() == nil then
				status:set("loading")
			end
			why:set(nil)
			local function finish(found: string?)
				if mine ~= technique then
					return
				end
				if not found then
					repo:set(nil)
					data:set(nil)
					status:set("empty")
					return
				end
				repo:set(found)
				overview(found, refresh == true, function(cached: any)
					if mine ~= technique then
						return
					end
					data:set(cached)
					status:set("ready")
				end):after(function(s: any)
					if mine ~= technique then
						return
					end
					data:set(s)
					status:set("ready")
					why:set(nil)
				end, function(err: any)
					if mine ~= technique then
						return
					end
					local message = if type(err) == "table" and err.message then tostring(err.message) else tostring(err)
					if data:peek() ~= nil then
						status:set("ready")
					else
						why:set(message)
						status:set("failed")
					end
				end)
			end
			local configured = valid_repo(setting:get())
			if configured then
				finish(configured)
				return
			end
			local ids = project_ids()
			local at = 0
			local function next_project()
				if mine ~= technique then
					return
				end
				at += 1
				local id = ids[at]
				if not id then
					finish(nil)
					return
				end
				local project = zeron.context_of("project", id)
				local folder = project and project.path
				if type(folder) ~= "string" or folder == "" then
					next_project()
					return
				end
				pulls.repository(folder):after(function(found: any)
					if mine ~= technique then
						return
					end
					local ok = valid_repo(found)
					if ok then
						finish(ok)
					else
						next_project()
					end
				end, function()
					if mine ~= technique then
						return
					end
					next_project()
				end)
			end
			next_project()
		end

		ui.effect(function()
			local key = `{valid_repo(setting:get()) or ""}|{table.concat(project_ids(), ",")}`
			if key ~= source_seen then
				if source_seen ~= nil then
					data:set(nil)
				end
				source_seen = key
				load(false)
			end
		end)

		local function stats(): { Node }
			local function cell(id: string, label: (string | () -> string), field: string): Node
				return ui.column {
					id = id,
					class = "github-widget-stat",
					grow = 1,
					basis = 120,
					min_w = 108,
					gap = "$zeron.space.hair",
					px = "$space.2",
					py = "$space.2",
					rounded = "$radius.md",
					bg = "$zeron.settings.tint",
					ui.text {
						label,
						w_full = true,
						truncate = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.tertiary",
					},
					ui.text {
						id = `{id}-num`,
						function(): string
							local s = data:get()
							return tostring(if s then (s[field] or 0) else 0)
						end,
						text_size = "$font.size.xl",
						line_height = "$font.line.xl",
						weight = "$font.weight.semibold",
						tabular = true,
						color = "$text.primary",
					},
				}
			end
			return {
				cell("github-widget-issues", zeron.t("widget.issues"), "issues"),
				cell("github-widget-prs", zeron.t("widget.prs"), "prs"),
				cell("github-widget-review", zeron.t("widget.review"), "review"),
				cell("github-widget-ci", zeron.t("widget.ci"), "ci"),
			}
		end

		local function refresh_button(id: string, label: string | () -> string): Node
			return ui.button {
				id = id,
				class = "github-widget-refresh",
				h = 24,
				px = "$space.2",
				items = "center",
				rounded = "$radius.md",
				bg = "$zeron.settings.tint",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				cursor = "pointer",
				label = zeron.s("widget.refresh"),
				on_click = function()
					load(true)
				end,
				ui.text {
					label,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
			}
		end

		return ui.column {
			id = "github-widget",
			class = "github-widget",
			w_full = true,
			gap = "$space.2",
			px = "$space.2",
			py = "$space.2",
			ui.row {
				id = "github-widget-head",
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.text {
					id = "github-widget-repo",
					function(): string
						return repo:get() or valid_repo(setting:get()) or zeron.s("widget.no_repository_short")
					end,
					grow = 1,
					min_w = 0,
					truncate = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.show(function(): boolean
					return repo:get() ~= nil
				end, function(): Node
					return refresh_button("github-widget-refresh", zeron.t("widget.refresh"))
				end),
			},
			ui.show(function(): boolean
				return status:get() == "empty"
			end, function(): Node
				return ui.text {
					id = "github-widget-empty",
					zeron.t("widget.no_repository"),
					w_full = true,
					wrap = true,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}
			end),
			ui.show(function(): boolean
				return status:get() == "loading" and data:get() == nil
			end, function(): Node
				return ui.text {
					id = "github-widget-loading",
					zeron.t("widget.loading"),
					w_full = true,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}
			end),
			ui.show(function(): boolean
				return status:get() == "failed"
			end, function(): Node
				return ui.column {
					id = "github-widget-error",
					w_full = true,
					gap = "$space.1",
					ui.text {
						zeron.t("widget.failed"),
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.text {
						function(): string
							return why:get() or ""
						end,
						id = "github-widget-error-why",
						w_full = true,
						wrap = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
					refresh_button("github-widget-retry", zeron.t("widget.retry")),
				}
			end),
			ui.show(function(): boolean
				return data:get() ~= nil
			end, function(): Node
				return ui.column {
					id = "github-widget-stats",
					w_full = true,
					gap = "$space.2",
					ui.row {
						w_full = true,
						gap = "$space.2",
						items = "stretch",
						flex_wrap = true,
						table.unpack(stats()),
					},
				}
			end),
		}
	end

	zeron.widget {
		id = "overview",
		title = zeron.t("widget.title"),
		description = zeron.t("widget.description"),
		span = 3,
		height = 300,
		build = Widget,
	}
end

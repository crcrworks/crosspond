--!strict
-- Settings → Workflow: the procedure side of a bot's configuration — the
-- workflow templates a task can walk and the role names their stages ask for
-- (issue #642). It owns neither subbots nor models: a template names roles,
-- each bot binds a subbot and model to those roles in its own detail card.
--
-- Issue #849: seeded `development` pairs that the person edited are never
-- silently overwritten. When the bundled version moved, they are listed here
-- with a diff/review and explicit Update (overwrite with the bundled copy) and
-- Keep mine actions; the bottom-right notice links here.

local ds = require("@ds")
local toast = require("@ds/toast")
local search = require("@app/screens/settings/search")
local subbots = require("@account/subbots")
local workflows_store = require("@account/workflows")

local M = {}

M.ID = "workflows"
M.TITLE = "Workflow"

search.index(M.ID, ui.t("settings.workflows.title"), ui.t("settings.workflows.terms"), {
	{ key = "updates", title = ui.t("settings.workflows.updates.section"), terms = ui.t("settings.workflows.updates.terms") },
	{ key = "templates", title = ui.t("settings.workflows.templates.title"), terms = ui.t("settings.workflows.templates.terms") },
	{ key = "roles", title = ui.t("settings.workflows.roles.title"), terms = ui.t("settings.workflows.roles.terms") },
})

local function said(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

-- Which update's diff is open, by its notice key.
local open_diff = ui.state("settings_workflows_open_diff", {} :: { [string]: boolean })
-- Which update's action is running, by its notice key.
local busy = ui.state("settings_workflows_busy", {} :: { [string]: boolean })

local function toggle_diff(key: string)
	local next = table.clone(open_diff:peek())
	next[key] = if next[key] then nil else true
	open_diff:set(next)
end

local function current(bot: string, template: string): workflows_store.Update?
	for _, u in workflows_store.updates:get().updates do
		if u.botId == bot and u.templateId == template then
			return u
		end
	end
	return nil
end

local function run_update(u: workflows_store.Update)
	local key = workflows_store.update_key(u)
	if busy:peek()[key] then
		return
	end
	busy:set_key(key, true)
	workflows_store.update(u.botId, u.templateId):after(function()
		busy:set_key(key, nil)
		toast.show { title = ui.t("settings.workflows.updates.updated", { name = u.title, bot = u.botName }), tone = "success" }
		workflows_store.load_updates()
	end, function(err: any)
		busy:set_key(key, nil)
		toast.show { title = ui.t("settings.workflows.updates.update_failed", { name = u.title }), body = said(err), tone = "danger" }
	end)
end

local function run_keep(u: workflows_store.Update)
	local key = workflows_store.update_key(u)
	if busy:peek()[key] then
		return
	end
	busy:set_key(key, true)
	workflows_store.keep(u.botId, u.templateId):after(function()
		busy:set_key(key, nil)
		toast.show { title = ui.t("settings.workflows.updates.kept", { name = u.title, bot = u.botName }), tone = "success" }
		workflows_store.load_updates()
	end, function(err: any)
		busy:set_key(key, nil)
		toast.show { title = ui.t("settings.workflows.updates.keep_failed", { name = u.title }), body = said(err), tone = "danger" }
	end)
end

-- A diff's line, in the tool diffs' own look (sign, old/new numbers, tone).
local function diff_line(l: workflows_store.DiffLine): Node
	if l.kind == "hunk" then
		return ui.text {
			l.text,
			literal = true,
			h = 20,
			px = "$space.3",
			font = "$font.mono",
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		}
	end
	local wash = if l.kind == "+" then "$zeron.tone.success.wash" elseif l.kind == "-" then "$zeron.tone.danger.wash" else nil
	local ink = if l.kind == "+" then "$zeron.diff.added" elseif l.kind == "-" then "$zeron.diff.removed" else "$text.tertiary"
	local function num(n: number?): Node
		return ui.text {
			if n then tostring(n) else "",
			w = 34,
			shrink = 0,
			align = "right",
			font = "$font.mono",
			text_size = "$font.size.xs",
			color = "$text.tertiary",
			tabular = true,
		}
	end
	return ui.row {
		w_full = true,
		h = 20,
		items = "center",
		bg = wash,
		num(l.old),
		num(l.new),
		ui.text { l.kind, w = 16, shrink = 0, align = "center", font = "$font.mono", text_size = "$font.size.sm", color = ink },
		ui.text {
			(string.gsub(l.text, "\t", "    ")),
			literal = true,
			shrink = 0,
			pr = "$space.3",
			font = "$font.mono",
			text_size = "$font.size.xs",
			color = "$text.primary",
		},
	}
end

local function diff_view(d: workflows_store.Diff): Node
	local rows: { Node } = {}
	for _, l in d.lines do
		table.insert(rows, diff_line(l))
	end
	if d.more > 0 then
		table.insert(rows, ui.text {
			ui.t("settings.workflows.updates.more_lines", { count = d.more }),
			px = "$space.3",
			py = "$space.2",
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		})
	end
	return ui.column {
		w_full = true,
		rounded = "$radius.md",
		bg = "$zeron.code.wash",
		overflow = "hidden",
		py = "$space.1",
		ui.scroll {
			w_full = true,
			max_h = 280,
			fade = { 10, 10 },
			fade_overflow = true,
			ui.column { w_full = true, table.unpack(rows) },
		},
	}
end

local function update_files(u: workflows_store.Update): Node
	local rows: { Node } = {}
	for _, f in u.files do
		table.insert(rows, ds.Settings.Row {
			label = f.name,
			description = if f.locallyModified
				then ui.t("settings.workflows.updates.file_locally_modified")
				else ui.t("settings.workflows.updates.file_update_available"),
			detail = function(): string
				return ui.t("settings.workflows.updates.file_diff", { added = f.diff.added, removed = f.diff.removed }):get()
			end,
			stacked = true,
			control = diff_view(f.diff),
		})
	end
	return ds.Settings.Group { table.unpack(rows) }
end

local function update_card(u: workflows_store.Update): Node
	local key = workflows_store.update_key(u)
	local row_id = `settings-workflow-update-{u.botId}-{u.templateId}`
	local current_bot = u.botId
	local current_template = u.templateId
	return ui.column {
		id = row_id,
		w_full = true,
		gap = "$space.2",
		ui.show(function(): boolean
			local now = current(current_bot, current_template) or u
			return now.updateAvailable and not now.kept
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.workflows.updates.title", { name = u.title, bot = u.botName }),
			body = ui.t("settings.workflows.updates.body"),
			actions = {
				{
					label = ui.t("settings.workflows.updates.review"),
					on_click = function()
						toggle_diff(key)
					end,
				},
				{
					label = ui.t("settings.workflows.updates.update"),
					primary = true,
					on_click = function()
						run_update(current(current_bot, current_template) or u)
					end,
				},
				{
					label = ui.t("settings.workflows.updates.keep"),
					on_click = function()
						run_keep(current(current_bot, current_template) or u)
					end,
				},
			},
		}),
		ui.show(function(): boolean
			local now = current(current_bot, current_template) or u
			return now.kept or not now.updateAvailable
		end, ds.Settings.Group {
			ds.Settings.Row {
				label = `{u.title} · {u.botName}`,
				description = function(): string
					local now = current(current_bot, current_template) or u
					return if now.kept
						then ui.t("settings.workflows.updates.kept_body"):get()
						else ui.t("settings.workflows.updates.modified_body"):get()
				end,
				badge = ds.Badge {
					ui.t("settings.workflows.updates.badge"),
					tone = "warning",
					size = "sm",
				},
				control = ui.row {
					gap = "$space.2",
					items = "center",
					ds.Button {
						ui.t("settings.workflows.updates.review"),
						tone = "ghost",
						size = "sm",
						on_click = function()
							toggle_diff(key)
						end,
					},
					ds.Button {
						ui.t("settings.workflows.updates.update"),
						tone = "secondary",
						size = "sm",
						busy = function(): boolean
							return busy:get()[key] == true
						end,
						on_click = function()
							run_update(current(current_bot, current_template) or u)
						end,
					},
				},
			},
		}),
		ui.show(function(): boolean
			return open_diff:get()[key] == true
		end, ui.column {
			id = `{row_id}-diff`,
			w_full = true,
			gap = "$space.2",
			update_files(u),
		}),
	}
end

local function stage_pills(stages: { string }): Node
	local out: { Node } = {
		ui.text {
			ui.t("settings.workflows.templates.stages"),
			shrink = 0,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
	}
	for i, stage in ipairs(stages) do
		if i > 1 then
			table.insert(out, ui.text { "→", shrink = 0, text_size = "$font.size.xs", color = "$text.tertiary" })
		end
		table.insert(out, ds.Badge { stage, tone = "neutral", size = "sm", shape = "pill" })
	end
	return ui.row { w_full = true, gap = "$space.1", items = "center", flex_wrap = true, table.unpack(out) }
end

local function role_pills(roles: { string }): Node
	local out: { Node } = {
		ui.text {
			ui.t("settings.workflows.templates.roles"),
			shrink = 0,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
	}
	if #roles == 0 then
		table.insert(out, ui.text {
			ui.t("settings.workflows.templates.no_roles"),
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		})
	else
		for _, role in ipairs(roles) do
			table.insert(out, ds.Badge { role, tone = "accent", size = "sm", shape = "pill" })
		end
	end
	return ui.row { w_full = true, gap = "$space.1", items = "center", flex_wrap = true, table.unpack(out) }
end

local function template_row(t: workflows_store.Template): Node
	local badge = if t.bundled
		then ds.Badge { ui.t("settings.workflows.templates.bundled"), tone = "neutral", size = "sm" }
		elseif t.locallyModified and t.updateAvailable
		then ds.Badge { ui.t("settings.workflows.updates.badge"), tone = "warning", size = "sm" }
		elseif t.locallyModified
		then ds.Badge { ui.t("settings.workflows.templates.locally_modified"), tone = "neutral", size = "sm" }
		else nil
	return ui.div {
		id = `settings-workflow-template-{t.id}`,
		w_full = true,
		ds.Settings.Row {
			label = t.title,
			description = t.id,
			badge = badge,
			stacked = true,
			control = ui.column {
				w_full = true,
				gap = "$space.1",
				stage_pills(t.stages),
				role_pills(t.roles),
			},
		},
	}
end

-- The role names templates ask for, without any binding: no subbot selector,
-- no model picker here.
local live_roles = ui.computed(function(): { subbots.RoleRow }
	local out: { subbots.RoleRow } = {}
	for _, row in subbots.role_list:get() do
		if #row.templates > 0 then
			table.insert(out, row)
		end
	end
	return out
end)

local function role_row(row: subbots.RoleRow): Node
	return ui.div {
		id = `settings-workflow-role-{row.role}`,
		w_full = true,
		ds.Settings.Row {
			label = row.role,
			description = function(): string
				return ui.t("settings.workflows.roles.from", { templates = table.concat(row.templates, ", ") }):get()
			end,
		},
	}
end

local templates = ui.computed(function(): { workflows_store.Template }
	return workflows_store.now:get().templates
end)
local rejected = ui.computed(function(): { workflows_store.Rejected }
	return workflows_store.now:get().rejected
end)
local updates = ui.computed(function(): { workflows_store.Update }
	return workflows_store.updates:get().updates
end)

function M.view(): Node
	ui.effect(function()
		if workflows_store.now:get().state ~= "ready" then
			pcall(workflows_store.load)
		end
	end)
	ui.effect(function()
		pcall(workflows_store.load_updates)
	end)
	ui.effect(function()
		pcall(subbots.load_roles)
	end)
	return ds.Settings.Page {
		title = ui.t("settings.workflows.title"),
		description = ui.t("settings.workflows.description"),
		ui.show(function(): boolean
			return #updates:get() > 0
		end, ds.Settings.Section {
			title = ui.t("settings.workflows.updates.section"),
			description = ui.t("settings.workflows.updates.description"),
			search.anchor("updates", ui.column {
				w_full = true,
				gap = "$space.3",
				ui.each(updates, update_card, {
					key = function(u: workflows_store.Update): string
						return workflows_store.update_key(u)
					end,
					w_full = true,
				}),
			}),
		}),
		ds.Settings.Section {
			title = ui.t("settings.workflows.templates.title"),
			search.anchor("templates", ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Settings.Group {
					ui.each(templates, template_row, {
						key = function(t: workflows_store.Template): string
							return t.id
						end,
						w_full = true,
					}),
					ui.show(function(): boolean
						return #templates:get() == 0
					end, ds.Settings.Row { label = ui.t("settings.workflows.templates.empty") }),
				},
				ui.show(function(): boolean
					return #rejected:get() > 0
				end, ds.Settings.Group {
					ds.Settings.Row { label = ui.t("settings.workflows.templates.rejected_title") },
					ui.each(rejected, function(r: workflows_store.Rejected): Node
						return ui.div {
							id = `settings-workflow-rejected-{r.id}`,
							w_full = true,
							ds.Settings.Row {
								label = r.id,
								description = r.error,
								detail = r.file,
							},
						}
					end, {
						key = function(r: workflows_store.Rejected): string
							return r.id
						end,
						w_full = true,
					}),
				}),
			}),
		},
		ds.Settings.Section {
			title = ui.t("settings.workflows.roles.title"),
			search.anchor("roles", ds.Settings.Group {
				ui.each(live_roles, role_row, {
					key = function(row: subbots.RoleRow): string
						return row.role
					end,
					w_full = true,
				}),
				ui.show(function(): boolean
					return #live_roles:get() == 0
				end, ds.Settings.Row { label = ui.t("settings.workflows.roles.empty") }),
			}),
		},
	}
end

return M

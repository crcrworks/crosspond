--!strict
-- Settings → Workflow: the procedure side of a bot's configuration — the
-- workflow templates a task can walk and the role names their stages ask for
-- (issue #642). It owns neither subbots nor models: a template names roles,
-- each bot binds a subbot and model to those roles in its own detail card.
--
-- The templates come from `workflows.list` (the bundled engine template and a
-- bot's home files); the roles come from `roles.list`, filtered to the names
-- templates actually ask for. Both are reads only.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local subbots = require("@account/subbots")
local workflows_store = require("@account/workflows")

local M = {}

M.ID = "workflows"
M.TITLE = "Workflow"

search.index(M.ID, ui.t("settings.workflows.title"), ui.t("settings.workflows.terms"), {
	{ key = "templates", title = ui.t("settings.workflows.templates.title"), terms = ui.t("settings.workflows.templates.terms") },
	{ key = "roles", title = ui.t("settings.workflows.roles.title"), terms = ui.t("settings.workflows.roles.terms") },
})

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
	return ui.div {
		id = `settings-workflow-template-{t.id}`,
		w_full = true,
		ds.Settings.Row {
			label = t.title,
			description = t.id,
			badge = if t.bundled
				then ds.Badge { ui.t("settings.workflows.templates.bundled"), tone = "neutral", size = "sm" }
				else nil,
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

function M.view(): Node
	ui.effect(function()
		if workflows_store.now:get().state ~= "ready" then
			pcall(workflows_store.load)
		end
	end)
	ui.effect(function()
		pcall(subbots.load_roles)
	end)
	return ds.Settings.Page {
		title = ui.t("settings.workflows.title"),
		description = ui.t("settings.workflows.description"),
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

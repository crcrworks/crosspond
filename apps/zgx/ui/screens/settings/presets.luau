--!strict
-- Settings → Preset: combination recipes for how a bot is configured (issues
-- #640 and #642). A preset declares only the items it wants to set — the bot's
-- main model, its Threads setting and workflow role bindings — and applying it
-- copies those declared items onto one bot. It is never a live link.
--
-- Every apply goes through the engine's preview first: choosing a bot reads the
-- structured difference (`PreviewPresetApply`) and the Apply button stays
-- unavailable until that preview is here and says something changes. The
-- bundled Development preset is read-only; Duplicate makes an editable copy.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local sessions = require("@account/sessions")
local presets = require("@account/presets")
local toast = require("@ds/toast")

local M = {}

M.ID = "presets"
M.TITLE = "Preset"

search.index(M.ID, ui.t("settings.presets.title"), ui.t("settings.presets.terms"), {
	{ key = "list", title = ui.t("settings.presets.list.title"), terms = ui.t("settings.presets.list.terms") },
})

local function said(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local function bot_of(id: string): sessions.Bot?
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b
		end
	end
	return nil
end

local function bot_name(id: string?): string
	if id == nil or id == "" then
		return ui.t("settings.presets.apply_placeholder"):get()
	end
	local b = bot_of(id)
	return if b then b.name else id
end

local function binding_words(raw: any): string
	local binding = if type(raw) == "table" and type(raw.harness) == "string" then raw else nil
	if binding == nil then
		return ui.t("settings.presets.summary_none"):get()
	end
	return presets.binding_words(binding)
end

local function threads_words(raw: any): string
	if type(raw) ~= "table" then
		return ui.t("settings.presets.summary_none"):get()
	end
	local model = binding_words(raw.model)
	local read_only = raw.read_only == true or raw.readOnly == true
	if read_only then
		return ui.t("settings.presets.summary_threads_value", { model = model }):get()
	end
	return model
end

local function role_binding_words(raw: any): string
	local subbot = if type(raw) == "table" and type(raw.subbotId) == "string" and raw.subbotId ~= ""
		then raw.subbotId
		else nil
	local subbot_words = if subbot then subbot else ui.t("settings.presets.summary_role_self"):get()
	local model = if type(raw) == "table" and type(raw.model) == "table" then presets.binding_words(raw.model) else ""
	return if model ~= ""
		then ui.t("settings.presets.summary_role_model", { model = `{subbot_words} · {model}` }):get()
		else subbot_words
end

local function change_value(item: string, raw: any): string
	if raw == nil then
		return ui.t("settings.presets.summary_none"):get()
	end
	if item == "backend" then
		return binding_words(raw)
	elseif item == "threads" then
		return threads_words(raw)
	elseif item == "role" then
		return role_binding_words(raw)
	elseif item == "toolProfile" then
		return "custom"
	end
	return tostring(raw)
end

-- One preset's card: what it declares, duplicate/delete, and the previewed
-- application to one bot.
local PresetCard = ui.component(function(props: { preset: presets.Preset }): Node
	local id = props.preset.id
	local live = ui.computed(function(): presets.Preset
		return presets.get(id) or props.preset
	end)
	local target = ui.use_state("")
	local preview = ui.use_state(nil :: any?)
	local preview_error = ui.use_state("")
	local loading = ui.use_state(false)
	local applying = ui.use_state(false)
	local generation = ui.use_state(0)

	local function preview_request(bot: string)
		if bot == "" then
			preview:set(nil)
			preview_error:set("")
			loading:set(false)
			return
		end
		local mine = generation:peek() + 1
		generation:set(mine)
		loading:set(true)
		preview:set(nil)
		preview_error:set("")
		presets.preview_apply(id, bot):after(function(answer: any)
			if generation:peek() ~= mine or target:peek() ~= bot then
				return
			end
			loading:set(false)
			preview:set(answer)
		end, function(err: any)
			if generation:peek() ~= mine or target:peek() ~= bot then
				return
			end
			loading:set(false)
			preview_error:set(said(err))
		end)
	end

	local function choose_bot(bot: string)
		target:set(bot)
		preview_request(bot)
	end

	local function duplicate()
		presets.duplicate(id):after(function()
			presets.load()
		end, function(err: any)
			toast.show {
				title = ui.t("settings.presets.duplicate_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function remove()
		presets.delete(id):after(function()
			presets.load()
		end, function(err: any)
			toast.show {
				title = ui.t("settings.presets.delete_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function apply()
		local bot = target:peek()
		local now = preview:peek()
		if bot == "" or now == nil then
			return
		end
		applying:set(true)
		presets.apply(id, bot):after(function(answer: any)
			applying:set(false)
			preview:set(answer)
			toast.show {
				title = ui.t("settings.presets.apply_done", {
					preset = live:peek().name,
					bot = bot_name(bot),
				}):get(),
				tone = "success",
			}
		end, function(err: any)
			applying:set(false)
			toast.show {
				title = ui.t("settings.presets.apply_failed"):get(),
				body = said(err),
				tone = "danger",
			}
		end)
	end

	local function summary_row(label: string, value: string): Node
		return ui.column {
			w_full = true,
			gap = "$space.1",
			ui.text { label, w_full = true, text_size = "$font.size.xs", color = "$text.tertiary" },
			ui.text { value, w_full = true, wrap = true, text_size = "$font.size.sm", color = "$text.primary" },
		}
	end

	local function role_summary(p: presets.Preset): string
		if #p.roles == 0 then
			return ui.t("settings.presets.summary_undeclared"):get()
		end
		local parts: { string } = {}
		for _, r in p.roles do
			local actor = r.subbotId or ui.t("settings.presets.summary_role_self"):get()
			local line = if r.model
				then ui.t("settings.presets.summary_role_model", { model = `{actor} · {presets.binding_words(r.model)}` }):get()
				else actor
			table.insert(parts, `{r.role} → {line}`)
		end
		return table.concat(parts, ", ")
	end

	local function changes(p: any): Node
		local rows = if type(p) == "table" and type(p.changes) == "table" then p.changes else {}
		local nodes: { Node } = {}
		for _, c in rows do
			local item = if c.item == "role"
				then ui.t("settings.presets.item_role", { role = tostring(c.role or "") }):get()
				elseif c.item == "backend"
					then ui.t("settings.presets.item_backend"):get()
					elseif c.item == "threads"
						then ui.t("settings.presets.item_threads"):get()
						elseif c.item == "toolProfile"
							then ui.t("settings.presets.item_tool_profile"):get()
							else tostring(c.item or "")
			local changed = c.changed == true
			local before = if c.item == "role"
				then role_binding_words(c.before)
				else change_value(tostring(c.item or ""), c.before)
			local after = if c.item == "role"
				then role_binding_words(c.after)
				else change_value(tostring(c.item or ""), c.after)
			table.insert(nodes, ui.column {
				w_full = true,
				gap = "$space.1",
				py = "$space.1",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text { item, grow = 1, min_w = 0, text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary" },
					ds.Badge {
						if changed
							then ui.t("settings.presets.changed")
							else ui.t("settings.presets.unchanged"),
						tone = if changed then "accent" else "neutral",
						size = "sm",
					},
				},
				ui.text {
					ui.t("settings.presets.before", { value = before }),
					w_full = true,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
				ui.text {
					ui.t("settings.presets.after", { value = after }),
					w_full = true,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			})
		end
		return ui.column {
			id = `settings-preset-changes-{id}`,
			w_full = true,
			gap = "$space.1",
			table.unpack(nodes),
		}
	end

	local function can_apply(): boolean
		local p = preview:get()
		return not applying:get() and target:get() ~= "" and type(p) == "table" and p.hasChanges == true
	end

	return ui.div {
		id = `settings-preset-card-{id}`,
		w_full = true,
		ds.Settings.Group {
			ds.Settings.Row {
				label = function(): string
					return live:get().name
				end,
				description = function(): string
					local p = live:get()
					return p.description or ""
				end,
				badge = if props.preset.bundled
					then ds.Badge { ui.t("settings.presets.bundled"), tone = "neutral", size = "sm" }
					else nil,
				control = ui.row {
					gap = "$space.2",
					items = "center",
					shrink = 0,
					ds.Button {
						id = `settings-preset-duplicate-{id}`,
						ui.t("settings.presets.duplicate"),
						tone = "secondary",
						size = "sm",
						on_click = duplicate,
					},
					if not props.preset.bundled
						then ds.Button {
							id = `settings-preset-delete-{id}`,
							ui.t("settings.presets.delete"),
							tone = "ghost",
							size = "sm",
							on_click = remove,
						}
						else nil,
				},
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.summary_model"),
				description = function(): string
					local b = live:get().backend
					return if b then presets.binding_words(b) else ui.t("settings.presets.summary_undeclared"):get()
				end,
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.summary_threads"),
				description = function(): string
					local t = live:get().threads
					return if t then threads_words(t) else ui.t("settings.presets.summary_undeclared"):get()
				end,
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.summary_roles"),
				description = function(): string
					return role_summary(live:get())
				end,
			},
			ds.Settings.Row {
				label = ui.t("settings.presets.apply_label"),
				description = ui.t("settings.presets.select_bot"),
				stacked = true,
				control = ui.column {
					w_full = true,
					gap = "$space.2",
					ui.row {
						w_full = true,
						gap = "$space.2",
						items = "center",
						flex_wrap = true,
						ui.div {
							id = `settings-preset-bot-{id}`,
							grow = 1,
							min_w = 180,
							ds.Select {
								value = target,
								name = ui.t("settings.presets.apply_label"),
								placeholder = ui.t("settings.presets.apply_placeholder"),
								w_full = true,
								size = "sm",
								options = function(): { any }
									local out: { any } = {}
									for _, b in sessions.bots:get() do
										table.insert(out, { value = b.id, label = b.name })
									end
									return out
								end,
								on_change = function(value: string)
									choose_bot(value)
								end,
							},
						},
						ds.Button {
							id = `settings-preset-preview-{id}`,
							ui.t("settings.presets.apply_preview"),
							tone = "secondary",
							size = "sm",
							disabled = function(): boolean
								return target:get() == "" or loading:get()
							end,
							on_click = function()
								preview_request(target:peek())
							end,
						},
					},
					ui.show(function(): boolean
						return loading:get()
					end, ui.text {
						ui.t("settings.presets.preview_loading"),
						w_full = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					}),
					ui.show(function(): boolean
						return preview_error:get() ~= ""
					end, ui.text {
						function(): string
							return preview_error:get()
						end,
						w_full = true,
						wrap = true,
						text_size = "$font.size.xs",
						color = "$danger",
					}),
					ui.show(function(): boolean
						return type(preview:get()) == "table"
					end, function(): Node
						local p = preview:get()
						return ui.column {
							w_full = true,
							gap = "$space.1",
							ui.text {
								function(): string
									return ui.t("settings.presets.preview_title", { bot = bot_name(target:get()) }):get()
								end,
								w_full = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.secondary",
							},
							if type(p) == "table" and p.hasChanges ~= true then ui.text {
								ui.t("settings.presets.preview_none"),
								w_full = true,
								wrap = true,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							} else ui.column {
								w_full = true,
								changes(p),
							},
						}
					end),
					ui.row {
						w_full = true,
						gap = "$space.2",
						items = "center",
						ui.text {
							function(): string
								local p = preview:get()
								if target:get() == "" then
									return ui.t("settings.presets.select_bot"):get()
								end
								if type(p) == "table" and p.hasChanges == true then
									return ui.t("settings.presets.apply_action", { name = bot_name(target:get()) }):get()
								end
								return ""
							end,
							grow = 1,
							min_w = 0,
							wrap = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
						ds.Button {
							id = `settings-preset-apply-{id}`,
							ui.t("settings.presets.apply_action_generic"),
							tone = "primary",
							size = "sm",
							disabled = function(): boolean
								return not can_apply()
							end,
							on_click = apply,
						},
					},
				},
			},
		},
	}
end)

function M.view(): Node
	ui.effect(function()
		if presets.now:get().state ~= "ready" then
			pcall(presets.load)
		end
	end)
	local rows = ui.computed(function(): { presets.Preset }
		return presets.now:get().rows
	end)
	return ds.Settings.Page {
		title = ui.t("settings.presets.title"),
		description = ui.t("settings.presets.description"),
		ds.Settings.Section {
			title = ui.t("settings.presets.list.title"),
			description = ui.t("settings.presets.list.description"),
			search.anchor("list", ui.column {
				w_full = true,
				gap = "$space.2",
				ui.text {
					ui.t("settings.presets.ownership"),
					w_full = true,
					wrap = true,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				},
				ui.each(rows, function(p: presets.Preset): Node
					return PresetCard { preset = p }
				end, {
					key = function(p: presets.Preset): string
						return p.id
					end,
					w_full = true,
				}),
				ui.show(function(): boolean
					return #rows:get() == 0
				end, ds.Settings.Group { ds.Settings.Row { label = ui.t("settings.presets.list.empty") } }),
			}),
		},
	}
end

return M

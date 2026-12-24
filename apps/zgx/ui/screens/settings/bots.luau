--!strict
-- Settings → Bot: who each bot is and the final settings it owns. Each row is
-- expandable: opening it draws the bot's detail cards with the same component
-- the bot pane uses (`BotInfo.Detail`, issue #642), so the two surfaces cannot
-- drift. A selection of rows applies one conversation model to every chosen bot
-- as an explicit bulk action; per-bot role bindings live in that shared detail,
-- not as an account-wide section here (issue #641 moved them onto each bot).
--
-- The device's shared bot default (issue #85) stays as the initial value a new
-- bot copies at creation; the device's thread limits (issue #406) remain the
-- default under each bot's own. Workflow templates and role names are in
-- Settings → Workflow; recipes are in Settings → Preset.
--
-- A bot's model is picked from this device's catalog (`chat.catalog`, what its
-- harnesses offer), as the composer's picker is; a pick of another agent's model
-- takes that agent with it, and an effort the picked model does not declare is
-- let go rather than refused. The engine checks every write, not here.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local sessions = require("@account/sessions")
local models = require("@account/models")
local limits = require("@account/limits")
local chat_store = require("@app/screens/chat/store")
local BotInfo = require("@app/screens/panel/bot_info")
local Icon = require("@ds/icon")
local IconButton = require("@ds/icon_button").IconButton
local toast = require("@ds/toast")

-- What a refused write says on screen: the engine's own message (a rejection
-- is a string, or a table or userdata with the message on it).
local function said(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local M = {}

M.ID = "bots"
M.TITLE = "Bot"

search.index(M.ID, ui.t("settings.bots.title"), ui.t("settings.bots.terms"), {
	{ key = "defaults", title = ui.t("settings.bots.defaults.title"), terms = ui.t("settings.bots.defaults.terms") },
	{ key = "common", title = ui.t("settings.bots.common.title"), terms = ui.t("settings.bots.common.terms") },
	{ key = "bots", title = ui.t("settings.bots.table.title"), terms = ui.t("settings.bots.table.terms") },
	{ key = "limits", title = ui.t("settings.bots.limits.title"), terms = ui.t("settings.bots.limits.terms") },
})

-- Which bots are selected for a bulk change, by id (nothing: none).
local selected = ui.state("settings_bots_selected", {} :: { [string]: boolean })
-- Which bot rows are open, by id (closed at first).
local expanded = ui.state("settings_bots_expanded", {} :: { [string]: boolean })
-- Bumped after a bulk pick, its picker (which holds no value of its own: what
-- it applies went to the bots) goes back to saying what to do.
local bulk_at = ui.state("settings_bots_bulk", 0)
-- A model's value in the picker's spelling is "<agent>/<id>"; a binding keeps
-- the id its agent declares, which may hold a `/` of its own (Pi's
-- `opencode-go/deepseek-v4.1-flash`), so only the agent's own prefix comes off.
local function declared(harness: string?, value: string?): string?
	if value == nil or value == "" then
		return nil
	end
	if harness and harness ~= "" and string.sub(value, 1, #harness + 1) == harness .. "/" then
		return string.sub(value, #harness + 2)
	end
	return value
end

-- The binding as its picker reads it: nil where it pins no model (the agent's
-- own default is what runs).
local function wired(binding: any): string
	if type(binding) ~= "table" or type(binding.model) ~= "string" or binding.model == "" then
		return ""
	end
	local harness = if type(binding.harness) == "string" then binding.harness else ""
	local model = declared(harness, binding.model) or binding.model
	return if harness == "" then model else `{harness}/{model}`
end

-- The composer's picker (ds.ModelSetting, the same picker the chat composer
-- wears) reads the catalog of the device the row runs on: its agents and
-- their models, followed as they come and change.
local function harnesses(device: string?): { ds.Harness }
	return chat_store.catalog_for(device).harnesses or {}
end

local function catalog_models(device: string?): { ds.Model }
	return chat_store.catalog_for(device).models or {}
end

local function catalog_loading(device: string?): boolean
	return chat_store.catalog_for(device).state ~= "ready"
end

-- The effort a binding keeps of its model: only a level the model declares (a
-- level it has not would be refused by the engine).
local function level_of(binding: any): string?
	if type(binding) ~= "table" or type(binding.reasoning) ~= "string" then
		return nil
	end
	return binding.reasoning
end

-- What an agent's model declares, looked up by the picker's value on that
-- bot's device.
local function catalog_model(value: string, device: string?): any
	for _, m in chat_store.catalog_for(device).models or {} do
		if m.value == value then
			return m
		end
	end
	return nil
end

local function bot_of(id: string): sessions.Bot?
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b
		end
	end
	return nil
end

local function device_name(id: string?): string?
	for _, d in sessions.devices:get() do
		if d.id == id then
			return d.name
		end
	end
	return nil
end

-- Archive one bot (`SetBotArchived`): it leaves the Bots list and `@`, and
-- stands in Settings → Archived until restored. WatchBots moves the row; a
-- refusal (an offline engine) is said in the toast.
local function archive_bot(id: string)
	sessions.set_bot_archived(id, true):after(function() end, function(err: any)
		toast.show {
			title = ui.t("settings.bots.archive_failed"):get(),
			body = said(err),
			tone = "danger",
		}
	end)
end

-- Write one bot's binding: a pick of `value` ("" unpins the model: the
-- agent's own default runs) and the effort it runs. The engine checks the
-- agent, model and effort; its refusal is said, and `revert` puts the picker
-- back on the binding still in use (the row follows WatchBots).
local function pick(id: string, value: string, effort: string?, revert: (() -> ())?)
	local bot = bot_of(id)
	if bot == nil then
		return
	end
	local harness = if type(bot.backend) == "table" and type(bot.backend.harness) == "string" then bot.backend.harness else ""
	local model: string? = nil
	local reasoning: string? = nil
	if value ~= "" then
		local m = catalog_model(value, bot.device)
		harness = (if m then m.harness else string.match(value, "^([^/]+)/")) or harness
		model = declared(harness, value)
		-- (The effort is kept only where the chosen model declares it: a level
		-- the new model does not offer would be refused.)
		for _, level in (if m then m.efforts else nil) or {} do
			if level.value == effort then
				reasoning = effort
			end
		end
	end
	sessions.set_bot_binding({ bot = id, harness = harness, model = model, reasoning = reasoning }):after(function() end, function(err: any)
		toast.show {
			title = ui.t("settings.bots.model.failed"):get(),
			body = said(err),
			tone = "danger",
		}
		if revert then
			revert()
		end
	end)
end

local function count_selected(): number
	local n = 0
	local picked = selected:get()
	for _, b in sessions.bots:get() do
		if picked[b.id] then
			n += 1
		end
	end
	return n
end

local function all_selected(): boolean
	local bots = sessions.bots:get()
	return #bots > 0 and count_selected() == #bots
end

local function set_all(on: boolean)
	local next: { [string]: boolean } = {}
	if on then
		for _, b in sessions.bots:get() do
			next[b.id] = true
		end
	end
	selected:set(next)
end

-- One bot's model and reasoning, in the composer's own picker (ds.ModelSetting):
-- the binding it runs, and a pick written through `SetBotBinding` (`""`: no
-- model pinned, the agent's own default runs).
local function model_picker(id: string): Node
	local function binding(): any
		local bot = bot_of(id)
		return if bot then bot.backend else nil
	end
	local function device(): string?
		local bot = bot_of(id)
		return if bot then bot.device else nil
	end
	return ds.ModelSetting {
		id = `settings-bots-model-{id}`,
		model = function(): string
			return wired(binding())
		end,
		effort = function(): string?
			return level_of(binding())
		end,
		none = ui.t("settings.bots.model.none"),
		label = ui.t("settings.bots.model.label"),
		harnesses = function(): { ds.Harness }
			return harnesses(device())
		end,
		models = function(): { ds.Model }
			return catalog_models(device())
		end,
		loading = function(): boolean
			return catalog_loading(device())
		end,
		allowStandard = true,
		allowDecision = false,
		on_write = function(value: string, effort: string?, revert: () -> ())
			pick(id, value, effort, revert)
		end,
		on_clear = function(revert: (() -> ())?)
			pick(id, "", nil, revert)
		end,
	}
end

-- A bot's row: the disclosure that opens its detail cards, the box that
-- selects it for a bulk change, its face, who it is, its own model, and the
-- way to archive it. (`now` is the bot as the list holds it, so a rename or a
-- new binding shows without the page rebuilding.)
local function bot_row(bot: sessions.Bot, now: State<sessions.Bot>): Node
	local function is_open(): boolean
		return expanded:get()[bot.id] == true
	end
	local function toggle()
		expanded:set_key({ bot.id }, if is_open() then nil else true)
	end
	return ds.Settings.Row {
		lead = ui.row {
			gap = "$space.2",
			items = "center",
			shrink = 0,
			ui.div {
				id = `settings-bots-select-{bot.id}`,
				shrink = 0,
				ds.Checkbox {
					value = function(): boolean
						return selected:get()[bot.id] == true
					end,
					on_change = function(on: boolean)
						selected:set_key({ bot.id }, if on then true else nil)
					end,
					bare = true,
					name = ui.t("settings.bots.select", { name = bot.name }),
				},
			},
			IconButton {
				id = `settings-bots-toggle-{bot.id}`,
				icon = function(): Icon.Name
					return if is_open() then "alt-arrow-down" else "alt-arrow-right"
				end,
				label = function(): string
					local name = now:get().name
					return if is_open()
						then ui.t("settings.bots.collapse", { name = name }):get()
						else ui.t("settings.bots.expand", { name = name }):get()
				end,
				size = "sm",
				tone = "quiet",
				lit = is_open,
				expanded = is_open,
				on_click = toggle,
			},
			ds.Avatar { seed = bot.id, size = 28, label = bot.name },
		},
		label = function(): string
			return now:get().name
		end,
		description = function(): string
			local live = now:get()
			local device = device_name(live.device)
			local where = if device then ` · {device}` else ""
			return `@{live.handle}{where}`
		end,
		control = ui.row {
			gap = "$space.2",
			items = "center",
			shrink = 0,
			model_picker(bot.id),
			ds.Button {
				id = `settings-bots-archive-{bot.id}`,
				ui.t("settings.bots.archive"),
				tone = "secondary",
				size = "sm",
				on_click = function()
					archive_bot(bot.id)
				end,
			},
		},
	}
end

-- The section's own trail: every bot's box, how many are chosen, and the
-- model a choice sets on all of them at once.
-- The device of the selected bots, when they share one (else this device).
local function selected_device(): string?
	local picked = selected:get()
	local only: string? = nil
	for _, b in sessions.bots:get() do
		if picked[b.id] then
			local d = b.device or ""
			if only == nil then
				only = d
			elseif only ~= d then
				return nil
			end
		end
	end
	return only
end

local function trail(): Node
	local n = ui.computed(count_selected)
	return ui.row {
		items = "center",
		gap = "$space.2",
		shrink = 0,
		ui.div {
			id = "settings-bots-select-all",
			shrink = 0,
			ds.Checkbox {
				value = function(): boolean
					return all_selected()
				end,
				mixed = function(): boolean
					local count = count_selected()
					return count > 0 and count < #sessions.bots:get()
				end,
				on_change = function(on: boolean)
					set_all(on)
				end,
				bare = true,
				name = ui.t("settings.bots.select_all"),
			},
		},
		ui.text {
			function(): string
				local count = n:get()
				return if count == 0
					then ui.t("settings.bots.table.hint"):get()
					else ui.t("settings.bots.bulk_apply", { n = count }):get()
			end,
			shrink = 0,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
		ds.ModelSetting {
			-- (No value of its own: what a pick applies goes to the bots
			-- chosen, and the picker goes back to saying what it does.)
			id = "settings-bots-bulk",
			model = function(): string
				return ""
			end,
			none = ui.t("settings.bots.model.for_selected"),
			-- (Its clear takes the selected bots off a model: said as a
			-- row's is, not as the chip says what a pick does.)
			clear_label = ui.t("settings.bots.model.none"),
			label = ui.t("settings.bots.model.for_selected"),
			harnesses = function(): { ds.Harness }
				return harnesses(selected_device())
			end,
			models = function(): { ds.Model }
				return catalog_models(selected_device())
			end,
			loading = function(): boolean
				return catalog_loading(selected_device())
			end,
			allowStandard = true,
			allowDecision = false,
			reset = bulk_at,
			on_write = function(value: string, effort: string?, revert: () -> ())
				local picked = selected:get()
				-- (Nothing selected, nothing to set: the pick is not a bot's to make.)
				if next(picked) == nil then
					revert()
					return
				end
				for _, b in sessions.bots:get() do
					if picked[b.id] then
						-- (A bot's own effort stays where the picked model
						-- declares it: the pick names no level of its own here.)
						pick(b.id, value, effort or level_of(b.backend), revert)
					end
				end
				bulk_at:set(bulk_at:peek() + 1)
			end,
			-- (The chip's clear takes the bots chosen off a model: each keeps
			-- its agent and runs that agent's own default.)
			on_clear = function(revert: (() -> ())?)
				local picked = selected:get()
				if next(picked) == nil then
					revert()
					return
				end
				for _, b in sessions.bots:get() do
					if picked[b.id] then
						pick(b.id, "", nil, revert)
					end
				end
				bulk_at:set(bulk_at:peek() + 1)
			end,
		},
	}
end

-- One device-wide model setting, in the composer's own picker (ds.ModelSetting):
-- its stored binding, a pick written through `write`, and a clear (nil) that
-- returns the setting to its fallback. A refused pick is said out loud and the
-- picker goes back to what is stored, so it only ever shows a value the engine
-- kept.
local function device_model_picker(opts: {
	id: string,
	label: any,
	none: any,
	failed: any,
	binding: () -> models.Binding?,
	load: () -> (),
	write: (models.Binding?) -> any,
	allowStandard: boolean?,
	allowDecision: boolean?,
}): Node
	local function refused(revert: (() -> ())?)
		return function(err: any)
			toast.show {
				title = opts.failed:get(),
				body = said(err),
				tone = "danger",
			}
			if revert then
				revert()
			end
			opts.load()
		end
	end
	local function pick(value: string, effort: string?, revert: (() -> ())?)
		if value == "" then
			opts.write(nil):after(function()
				opts.load()
			end, refused(revert))
			return
		end
		local m = catalog_model(value, nil)
		if m == nil then
			return
		end
		opts.write({ harness = m.harness or "", model = declared(m.harness, value), reasoning = effort }):after(function()
			opts.load()
		end, refused(revert))
	end
	return ds.ModelSetting {
		id = opts.id,
		model = function(): string
			return wired(opts.binding())
		end,
		effort = function(): string?
			return level_of(opts.binding())
		end,
		none = opts.none,
		label = opts.label,
		harnesses = function(): { ds.Harness }
			return harnesses(nil)
		end,
		models = function(): { ds.Model }
			return catalog_models(nil)
		end,
		loading = function(): boolean
			return catalog_loading(nil)
		end,
		allowStandard = opts.allowStandard,
		allowDecision = opts.allowDecision,
		on_write = pick,
		on_clear = function(revert: (() -> ())?)
			pick("", nil, revert)
		end,
	}
end

-- The device's shared **bot default** (issue #85): the binding a bot whose
-- own binding pins no model runs in its conversation — above the agent's own
-- default, under a bot's pinned model. The engine resolves it on every turn,
-- so a pick here reaches every unpinned bot from its next turn with nothing
-- written and no restart. "Agent default" clears it, and the agent's own
-- default decides again.
local function bot_default_picker(): Node
	return device_model_picker {
		id = "settings-bots-default-bot",
		label = ui.t("settings.bots.defaults.bot"),
		none = ui.t("settings.bots.defaults.bot_none"),
		failed = ui.t("settings.bots.defaults.bot_failed"),
		binding = function(): models.Binding?
			return models.bot_default:get()
		end,
		load = models.load_default,
		write = models.set_bot_default,
		allowStandard = true,
		allowDecision = false,
	}
end

-- The device-wide common Decision Model (Settings → Bot): one model every
-- bot's judged workflow stages decide with. Unset, each bot's legacy per-bot
-- value (if a row still carries one) and then the stage's decision role or
-- reviewer fallback decide.
local function decision_model_picker(): Node
	return device_model_picker {
		id = "settings-bots-decision-model",
		label = ui.t("settings.bots.common.decision_model"),
		none = ui.t("settings.bots.common.decision_model_none"),
		failed = ui.t("settings.bots.common.decision_model_failed"),
		binding = function(): models.Binding?
			return models.decision_model:get()
		end,
		load = models.load_decision_model,
		write = models.set_decision_model,
		-- Both kinds: standard conversational models keep working in the
		-- Decision Model picker alongside typed Decision models.
		allowStandard = true,
		allowDecision = true,
	}
end

-- The device-wide common Title Model (Settings → Bot): one harness/model every
-- bot's automatic chat titles use. Unset, each bot's legacy per-bot value (if a
-- row still carries one), then the device's Thread naming setting and Auto
-- decide.
local function title_model_picker(): Node
	return device_model_picker {
		id = "settings-bots-title-model",
		label = ui.t("settings.bots.common.title_model"),
		none = ui.t("settings.bots.common.title_model_none"),
		failed = ui.t("settings.bots.common.title_model_failed"),
		binding = function(): models.Binding?
			return models.title_model:get()
		end,
		load = models.load_title_model,
		write = models.set_title_model,
		allowStandard = true,
		allowDecision = false,
	}
end

-- This device's thread limits for bots (issue #406): the tier under each bot's
-- own overrides. A stepper left at a range's end still writes a number — there
-- is no "unlimited", because the caps exist so a bot that delegates has a
-- bound — and each row says what a bot with no override is held to.
local LimitRows = ui.component(function(): Node
	ui.effect(function()
		if limits.now:get().state ~= "ready" then
			pcall(limits.load)
		end
	end)
	-- A row's own number: what the person chose here, or the built-in default
	-- when they chose nothing (the stepper has no empty state, and a default
	-- it cannot show is a default nobody can keep).
	local function row(key: string, id: string, label: string, description: string): Node
		local range = (limits.range :: any)[key]
		local value = ui.use_state(range.default)
		local seen = ui.use_state("")
		ui.effect(function()
			local chosen = (limits.now:get().settings :: any)[key]
			local want = tostring(if chosen == nil then "default" else chosen)
			if want == seen:peek() then
				return
			end
			seen:set(want)
			value:set(if chosen == nil then range.default else chosen)
		end)
		return ds.Settings.Row {
			label = label,
			description = description,
			control = ui.div {
				id = id,
				w = 132,
				ds.NumberStepper {
					value = value,
					min = range.min,
					max = range.max,
					step = 1,
					size = "sm",
					name = label,
					on_change = function(n: number)
						local next_limits = table.clone(limits.now:peek().settings)
						;(next_limits :: any)[key] = n
						limits.set(next_limits):after(function() end, function(err: any)
							toast.show {
								title = ui.t("settings.bots.limits.failed"):get(),
								body = said(err),
								tone = "danger",
							}
							limits.load()
						end)
					end,
				},
			},
		}
	end
	return ds.Settings.Group {
		row(
			"openPerBot",
			"settings-bots-limits-open",
			ui.t("settings.bots.limits.open_per_bot"):get(),
			ui.t("settings.bots.limits.open_per_bot_description"):get()
		),
		row(
			"maxPerTask",
			"settings-bots-limits-max-task",
			ui.t("settings.bots.limits.max_per_task"):get(),
			ui.t("settings.bots.limits.max_per_task_description"):get()
		),
	}
end)

-- A row that says there is nothing to list yet.
local function nothing(): Node
	return ds.Settings.Row { label = ui.t("settings.bots.none") }
end

function M.view(): Node
	-- Each bot's device catalog is its row picker's: looked at while the page
	-- is up, and this device's for the device-wide defaults.
	ui.effect(function()
		for _, bot in sessions.bots:get() do
			chat_store.catalog_device(bot.device)
		end
		chat_store.catalog_device(nil)
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	-- The shared bot default and the common Decision/Title Model are their own
	-- settings, read once while the page is up and again after a pick.
	ui.effect(function()
		pcall(models.load_default)
		pcall(models.load_decision_model)
		pcall(models.load_title_model)
	end)
	return ds.Settings.Page {
		title = ui.t("settings.bots.title"),
		description = ui.t("settings.bots.description"),
		-- The device-wide default, above every per-bot row: the obvious place to
		-- say what "not pinned" means (issue #85). One card, apart from the bots
		-- table, because it is not one bot's setting.
		ds.Settings.Section {
			title = ui.t("settings.bots.defaults.title"),
			description = ui.t("settings.bots.defaults.description"),
			search.anchor(
				"defaults",
				ds.Settings.Group {
					ds.Settings.Row {
						label = ui.t("settings.bots.defaults.bot"),
						description = ui.t("settings.bots.defaults.bot_description"),
						control = bot_default_picker(),
					},
				}
			),
		},
		-- The two models shared by every bot on this device: one card, apart
		-- from the bots table, because neither is one bot's setting.
		ds.Settings.Section {
			title = ui.t("settings.bots.common.title"),
			description = ui.t("settings.bots.common.description"),
			search.anchor(
				"common",
				ds.Settings.Group {
					ds.Settings.Row {
						label = ui.t("settings.bots.common.decision_model"),
						description = ui.t("settings.bots.common.decision_model_description"),
						control = decision_model_picker(),
					},
					ds.Settings.Row {
						label = ui.t("settings.bots.common.title_model"),
						description = ui.t("settings.bots.common.title_model_description"),
						control = title_model_picker(),
					},
				}
			),
		},
		ds.Settings.Section {
			title = ui.t("settings.bots.table.title"),
			description = ui.t("settings.bots.table.description"),
			trail = trail(),
			search.anchor(
				"bots",
				ui.column {
					w_full = true,
					gap = "$space.2",
					-- (Rows keyed and built as they arrive: a bot made while the
					-- app runs stands among the rest without the page rebuilding.
					-- Each bot is its own card, with the page's gap between them,
					-- as the Subbots page's are.)
					ui.each(sessions.bots, function(bot: sessions.Bot, _i: number, now: State<sessions.Bot>): Node
						-- One card per bot, the row at its top: opening the row
						-- grows that same card (with one rule and the shared
						-- detail embedded inside it), never a second card below.
						return ui.column {
							id = `settings-bots-card-{bot.id}`,
							w_full = true,
							ds.Settings.Group {
								ui.column {
									w_full = true,
									bot_row(bot, now),
									ui.show(function(): boolean
										return expanded:get()[bot.id] == true
									end, function(): Node
										return ui.column {
											id = `settings-bots-detail-{bot.id}`,
											w_full = true,
											ds.Settings.Rule(),
											BotInfo.Detail { bot = bot.id, anchor = `settings/{bot.id}`, embedded = true },
										}
									end),
								},
							},
						}
					end, {
						key = function(bot: sessions.Bot): string
							return bot.id
						end,
						w_full = true,
					}),
					ui.show(function(): boolean
						return #sessions.bots:get() == 0
					end, ds.Settings.Group { nothing() }),
				}
			),
		},
		-- The device's thread limits (issue #406), above the per-bot rows that
		-- override them: one card, because it is not one bot's setting.
		ds.Settings.Section {
			title = ui.t("settings.bots.limits.title"),
			description = ui.t("settings.bots.limits.description"),
			search.anchor("limits", LimitRows {}),
		},
	}
end

return M

--!strict
-- Settings → Bots: every bot this profile knows, side by side — the model its
-- own turns run (its binding, ADR 0011/0021), and the purpose labels its
-- threads may be started on (the model registry, ADR 0021, issue #33) — with
-- room to retune one bot, or several at once.
--
-- The pane on a bot's conversation (screens/panel/bot_info, ADR 0016) is the
-- per-bot view of the same rows; this page is the cross-bot one. Both write
-- through the same calls (`SetBotBinding`, `SetModelRegistryEntry`,
-- `DeleteModelRegistryEntry`), which are also what the settings bot uses over
-- IPC/MCP (`configure_bot_model`, `register_model`): nothing here is UI-only.
--
-- A bot's model is picked from this device's catalog (`chat.catalog`), as the
-- composer's picker is; a pick of another agent's model takes that agent with
-- it, and an effort the picked model does not declare is let go rather than
-- refused. The registry's entries are checked by the engine, not here.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local sessions = require("@account/sessions")
local models = require("@account/models")
local chat_store = require("@app/screens/chat/store")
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
M.TITLE = "Bots"

search.index(M.ID, ui.t("settings.bots.title"), ui.t("settings.bots.terms"), {
	{ key = "defaults", title = ui.t("settings.bots.defaults.title"), terms = ui.t("settings.bots.defaults.terms") },
	{ key = "bots", title = ui.t("settings.bots.table.title"), terms = ui.t("settings.bots.table.terms") },
	{ key = "default", title = ui.t("settings.bots.default.title"), terms = ui.t("settings.bots.default.terms") },
	{ key = "thread_models", title = ui.t("settings.bots.thread_models.title"), terms = ui.t("settings.bots.thread_models.terms") },
})

-- Which bots are selected for a bulk change, by id (nothing: none).
local selected = ui.state("settings_bots_selected", {} :: { [string]: boolean })
-- What the bulk row's picker shows: an idle value no option carries (so the
-- placeholder shows), set again after a pick rather than reading as the bots'
-- model. (`""` is the picker's "Agent default", a real choice.)
local BULK_IDLE = "__the_selected_bots"
local bulk = ui.state("settings_bots_bulk", BULK_IDLE)
-- The add form's fields: a purpose, the model it means, and whose it is
-- ("" every bot's).
local new_label = ui.state("settings_bots_new_label", "")
local new_model = ui.state("settings_bots_new_model", "")
local new_scope = ui.state("settings_bots_new_scope", "")
local adding = ui.state("settings_bots_adding", false)
-- (A purpose the engine refused, under its field.)
local add_error = ui.state("settings_bots_add_error", "")

local function agent_label(harness: string?): string
	for _, h in chat_store.catalog:get().harnesses or {} do
		if h.id == harness then
			return h.label
		end
	end
	return harness or ""
end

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

local function model_options(): { any }
	local out: { any } = {}
	for _, m in chat_store.catalog:get().models or {} do
		table.insert(out, {
			value = m.value,
			label = m.label,
			group = agent_label(m.harness),
		})
	end
	return out
end

-- What an agent's model declares, looked up by the picker's value.
local function catalog_model(value: string): any
	for _, m in chat_store.catalog:get().models or {} do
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

-- Write one bot's binding, a pick of `value` ("" unpins the model: the agent's
-- own default runs). The engine checks the agent, model and effort; its
-- refusal is said, and the picker goes back to the binding still in use (the
-- row follows WatchBots).
local function pick(id: string, value: string)
	local bot = bot_of(id)
	if bot == nil then
		return
	end
	local harness = if type(bot.backend) == "table" and type(bot.backend.harness) == "string" then bot.backend.harness else ""
	local reasoning = if type(bot.backend) == "table" and type(bot.backend.reasoning) == "string" then bot.backend.reasoning else nil
	local model: string? = nil
	if value ~= "" then
		local m = catalog_model(value)
		if m then
			harness = m.harness or harness
			model = declared(harness, value)
			-- (The effort is kept only where the chosen model declares it: a
			-- level the new model does not offer would be refused.)
			local kept = false
			for _, level in m.efforts or {} do
				if level.value == reasoning then
					kept = true
				end
			end
			if not kept then
				reasoning = nil
			end
		else
			harness = string.match(value, "^([^/]+)/") or harness
			model = declared(harness, value)
		end
	end
	sessions.set_bot_binding({ bot = id, harness = harness, model = model, reasoning = reasoning }):after(function() end, function(err: any)
		toast.show {
			title = ui.t("settings.bots.model.failed"):get(),
			body = said(err),
			tone = "danger",
		}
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

-- One bot's model, as a picker: the binding it runs, and a pick written
-- through `SetBotBinding`. Its own component so a pick's write and the row
-- that follows it move together.
local function model_picker(id: string): Node
	return ui.component(function(): Node
		local bot = bot_of(id)
		local current = if bot then wired(bot.backend) else ""
		local chosen = ui.use_state(current)
		ui.effect(function()
			local now = wired(if bot_of(id) then (bot_of(id) :: any).backend else nil)
			if now ~= chosen:peek() then
				chosen:set(now)
			end
		end)
		return ui.div {
			id = `settings-bots-model-{id}`,
			shrink = 0,
			ds.Select {
				value = chosen,
				name = ui.t("settings.bots.model.label"),
				size = "sm",
				w = 220,
				options = function(): { any }
					local out = { { value = "", label = ui.t("settings.bots.model.none") } }
					for _, o in model_options() do
						table.insert(out, o)
					end
					return out
				end,
				on_change = function(v: string)
					pick(id, v)
				end,
			},
		}
	end)({})
end

-- The purpose labels a bot's threads may be named, as the row says them. With
-- none, the row says what its threads start on instead: the default, when one
-- is set, else the bot's own model.
local function thread_models(bot: string): string
	local labels: { string } = {}
	for _, e in models.purposes_of_bot(bot) do
		table.insert(labels, e.label)
	end
	if #labels > 0 then
		return table.concat(labels, " · ")
	end
	local default = models.default_of(bot)
	if default then
		return ui.t("settings.bots.threads.by_default", { model = models.describe(default.entry) }):get()
	end
	return ui.t("settings.bots.threads.none"):get()
end

-- A bot's row: the box that selects it for a bulk change, its face, who it is,
-- its thread-usable labels, and its own model. (`now` is the bot as the list
-- holds it, so a rename or a new binding shows without the page rebuilding.)
local function bot_row(bot: sessions.Bot, now: State<sessions.Bot>): Node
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
			ds.Avatar { seed = bot.id, size = 28, label = bot.name },
		},
		label = function(): string
			return now:get().name
		end,
		description = function(): string
			local live = now:get()
			local device = device_name(live.device)
			local where = if device then ` · {device}` else ""
			return `@{live.handle}{where} · {thread_models(live.id)}`
		end,
		control = model_picker(bot.id),
	}
end

-- The section's own trail: every bot's box, how many are chosen, and the
-- model a choice sets on all of them at once.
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
					else ui.t("settings.bots.selected", { n = count }):get()
			end,
			shrink = 0,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
		ui.div {
			id = "settings-bots-bulk",
			shrink = 0,
			ds.Select {
				value = bulk,
				name = ui.t("settings.bots.model.for_selected"),
				size = "sm",
				w = 220,
				placeholder = ui.t("settings.bots.model.for_selected"),
				disabled = function(): boolean
					return n:get() == 0
				end,
				options = function(): { any }
					local out = { { value = "", label = ui.t("settings.bots.model.none") } }
					for _, o in model_options() do
						table.insert(out, o)
					end
					return out
				end,
				on_change = function(v: string)
					local picked = selected:get()
					for _, b in sessions.bots:get() do
						if picked[b.id] then
							pick(b.id, v)
						end
					end
					bulk:set(BULK_IDLE)
				end,
			},
		},
	}
end

-- The default thread model (issue #78): what a bot's threads fall back to
-- when the spawn names no purpose, or names one nothing answers. One picker
-- for every bot (the shared default) and one per bot (its own, which wins):
-- the per-bot picker is empty when the bot has none of its own, and its row
-- says what it inherits instead, so an override and an inheritance are never
-- confused. "Not set" deletes that scope's entry and lets the next scope
-- (or the bot's own model) answer again.
local function default_picker(bot: string?, id: string?): Node
	local scope = if bot and bot ~= "" then bot else nil
	-- The entry this picker writes and clears: its own for a bot, the shared one
	-- for the every-bot row. (A bot's picker does not show the shared default it
	-- inherits — the row's description says that instead.)
	local function mine(): models.Entry?
		if scope == nil then
			return models.shared_default()
		end
		local found = models.default_of(scope)
		return if found and found.scope == "bot" then found.entry else nil
	end
	local function failed(err: any)
		toast.show {
			title = ui.t("settings.bots.default.failed"):get(),
			body = said(err),
			tone = "danger",
		}
	end
	return ui.component(function(): Node
		local function current(): string
			local entry = mine()
			return if entry and entry.model then wired(entry) else ""
		end
		local chosen = ui.use_state(current())
		ui.effect(function()
			-- (Recompute rather than close over `current`: the registry lands
			-- after the first paint, and the picker must follow it.)
			if chosen:peek() ~= current() then
				chosen:set(current())
			end
		end)
		-- A refused pick goes back to what is stored, so the picker only ever
		-- shows a default the engine kept.
		local function refused(err: any)
			failed(err)
			chosen:set(current())
			models.load()
		end
		local function write(value: string)
			if value == "" then
				local entry = mine()
				-- (Nothing to clear at this scope: the inherited one is not this
				-- row's to remove.)
				if entry then
					models.remove(entry.id, entry.bot):after(function()
						models.load()
					end, refused)
				end
				return
			end
			local m = catalog_model(value)
			if m == nil then
				return
			end
			models.set({
				label = models.DEFAULT,
				bot = scope,
				harness = m.harness or "",
				model = declared(m.harness, value),
			}):after(function()
				models.load()
			end, refused)
		end
		return ui.div {
			id = id or if scope then `settings-bots-default-{scope}` else "settings-bots-default-shared",
			shrink = 0,
			ds.Select {
				value = chosen,
				name = ui.t("settings.bots.default.model"),
				size = "sm",
				w = 240,
				placeholder = ui.t("settings.bots.default.none"),
				options = function(): { any }
					local out: { any } = { { value = "", label = ui.t("settings.bots.default.none") } }
					for _, o in model_options() do
						table.insert(out, o)
					end
					return out
				end,
				on_change = write,
			},
		}
	end)({})
end

-- The device's shared **bot default** (issue #85): the binding a bot whose
-- own binding pins no model runs in its conversation — above the agent's own
-- default, under a bot's pinned model. The engine resolves it on every turn,
-- so a pick here reaches every unpinned bot from its next turn with nothing
-- written and no restart. `""` (Agent default) clears it, and the agent's own
-- default decides again.
local function bot_default_picker(): Node
	local function current(): string
		return wired(models.bot_default:get())
	end
	return ui.component(function(): Node
		local chosen = ui.use_state(current())
		ui.effect(function()
			local now = current()
			if now ~= chosen:peek() then
				chosen:set(now)
			end
		end)
		-- A refused pick is said out loud and the picker goes back to what is
		-- stored, so it only ever shows a default the engine kept.
		local function refused(err: any)
			toast.show {
				title = ui.t("settings.bots.defaults.bot_failed"):get(),
				body = said(err),
				tone = "danger",
			}
			chosen:set(current())
			models.load_default()
		end
		local function write(value: string)
			if value == "" then
				models.set_bot_default(nil):after(function()
					models.load_default()
				end, refused)
				return
			end
			local m = catalog_model(value)
			if m == nil then
				return
			end
			models.set_bot_default({ harness = m.harness or "", model = declared(m.harness, value) }):after(function()
				models.load_default()
			end, refused)
		end
		return ui.div {
			id = "settings-bots-default-bot",
			shrink = 0,
			ds.Select {
				value = chosen,
				name = ui.t("settings.bots.defaults.bot"),
				size = "sm",
				w = 240,
				placeholder = ui.t("settings.bots.defaults.bot_none"),
				options = function(): { any }
					local out: { any } = { { value = "", label = ui.t("settings.bots.defaults.bot_none") } }
					for _, o in model_options() do
						table.insert(out, o)
					end
					return out
				end,
				on_change = write,
			},
		}
	end)({})
end

-- What a bot's row says about its default: its own (an override), the shared
-- one it inherits, or none at all (its own model answers a thread).
local function default_note(bot: string): string
	local found = models.default_of(bot)
	if found == nil then
		return ui.t("settings.bots.default.inherits_binding"):get()
	end
	if found.scope == "bot" then
		return ui.t("settings.bots.default.own"):get()
	end
	return ui.t("settings.bots.default.shared", { model = models.describe(found.entry) }):get()
end

-- One bot's default row: its picker writes its own entry, and the row says
-- whether that is what its threads run or the shared default is.
local function default_row(bot: sessions.Bot, _i: number, now: State<sessions.Bot>): Node
	return ds.Settings.Row {
		label = function(): string
			return now:get().name
		end,
		description = function(): string
			return default_note(bot.id)
		end,
		control = default_picker(bot.id),
	}
end

local function remove_entry(entry: models.Entry)
	models.remove(entry.id, entry.bot):after(function()
		models.load()
	end, function(err: any)
		toast.show {
			title = ui.t("settings.bots.thread_models.failed"):get(),
			body = said(err),
			tone = "danger",
		}
	end)
end

-- One registry entry: its purpose, what it means and whose it is, and the way
-- to delete it.
local function entry_row(entry: models.Entry): Node
	local scope = if entry.bot then (if bot_of(entry.bot) then (bot_of(entry.bot) :: any).name else entry.bot) else ui.t("settings.bots.everyone"):get()
	local reasoning = if entry.reasoning then ` · {entry.reasoning}` else ""
	local model = entry.model or ui.t("settings.bots.model.none"):get()
	return ds.Settings.Row {
		label = entry.label,
		description = `{agent_label(entry.harness)} · {model}{reasoning}`,
		badge = ds.Badge { scope, tone = "neutral", size = "sm" },
		control = ds.IconButton {
			id = `settings-bots-remove-{entry.id}`,
			icon = "trash-bin-minimalistic",
			label = ui.t("settings.bots.thread_models.remove", { label = entry.label }),
			size = "sm",
			tone = "quiet",
			on_click = function()
				remove_entry(entry)
			end,
		},
	}
end

-- Adding a purpose label: its words, the model it means (its agent comes with
-- the model) and whose arrangement it is. The engine checks the pick, so a
-- model this device does not offer is refused there, not guessed here.
local function add_entry()
	local label = new_label:get()
	local value = new_model:get()
	local scope = new_scope:get()
	if label == "" or value == "" or adding:get() then
		return
	end
	local m = catalog_model(value)
	if m == nil then
		return
	end
	adding:set(true)
	add_error:set("")
	models.set({
		label = label,
		bot = if scope ~= "" then scope else nil,
		harness = m.harness or "",
		model = declared(m.harness, value),
	}):after(function()
		adding:set(false)
		new_label:set("")
		new_model:set("")
		models.load()
	end, function(err: any)
		adding:set(false)
		add_error:set(if type(err) == "table" and type(err.message) == "string" then err.message else ui.t("settings.bots.add.failed"):get())
	end)
end

local function add_row(): Node
	return ds.Settings.Row {
		label = ui.t("settings.bots.add.title"),
		description = ui.t("settings.bots.add.description"),
		stacked = true,
		control = ui.column {
			w_full = true,
			gap = "$space.2",
			ui.div {
				id = "settings-bots-add-label",
				w_full = true,
				ds.TextField {
					value = new_label,
					label = ui.t("settings.bots.add.label"),
					placeholder = ui.t("settings.bots.add.placeholder"),
					error = add_error,
				},
			},
			ui.row {
				gap = "$space.2",
				items = "end",
				ui.div {
					id = "settings-bots-add-model",
					shrink = 0,
					ds.Select {
						value = new_model,
						name = ui.t("settings.bots.add.model"),
						w = 220,
						options = function(): { any }
							local out: { any } = { { value = "", label = ui.t("settings.bots.add.choose") } }
							for _, o in model_options() do
								table.insert(out, o)
							end
							return out
						end,
					},
				},
				ui.div {
					id = "settings-bots-add-scope",
					shrink = 0,
					ds.Select {
						value = new_scope,
						name = ui.t("settings.bots.add.scope"),
						w = 160,
						options = function(): { any }
							local out: { any } = { { value = "", label = ui.t("settings.bots.everyone") } }
							for _, b in sessions.bots:get() do
								table.insert(out, { value = b.id, label = b.name })
							end
							return out
						end,
					},
				},
				ds.Button {
					id = "settings-bots-add",
					ui.t("settings.bots.add.action"),
					tone = "secondary",
					size = "sm",
					disabled = function(): boolean
						return adding:get() or new_label:get() == "" or new_model:get() == ""
					end,
					on_click = add_entry,
				},
			},
		},
	}
end

-- A row that says there is nothing to list yet.
local function nothing(): Node
	return ds.Settings.Row { label = ui.t("settings.bots.none") }
end

-- The registry's purpose entries, as `SetModelRegistryEntry` answered them
-- last (a shared one first, then each bot's own). The default has its own
-- section above, so it is not repeated here.
local entries = ui.computed(function(): { models.Entry }
	local out: { models.Entry } = {}
	for _, e in models.now:get().entries do
		if not models.is_default(e) then
			table.insert(out, e)
		end
	end
	return out
end)

local function no_entries(): boolean
	return #entries:get() == 0
end

function M.view(): Node
	-- The catalog is this device's, read once while the page is up (as the
	-- composer reads it); the registry once per look.
	ui.effect(function()
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	ui.effect(function()
		if models.now:get().state ~= "ready" then
			pcall(models.load)
		end
	end)
	-- The shared bot default is its own setting, read once while the page is up
	-- and again after a pick (issue #85).
	ui.effect(function()
		pcall(models.load_default)
	end)
	return ds.Settings.Page {
		title = ui.t("settings.bots.title"),
		description = ui.t("settings.bots.description"),
		-- The two device-wide defaults, above every per-bot row: the obvious
		-- place to say what "not pinned" means (issue #85). One card, apart
		-- from the bots table, because these are not one bot's settings.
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
					ds.Settings.Row {
						label = ui.t("settings.bots.defaults.thread"),
						description = ui.t("settings.bots.defaults.thread_description"),
						control = default_picker(nil, "settings-bots-default-thread"),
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
					-- app runs stands among the rest without the page rebuilding.)
					ds.Settings.Each(sessions.bots, function(bot: sessions.Bot, _i: number, now: State<sessions.Bot>): Node
						return bot_row(bot, now)
					end, {
						key = function(bot: sessions.Bot): string
							return bot.id
						end,
					}),
					ui.show(function(): boolean
						return #sessions.bots:get() == 0
					end, ds.Settings.Group { nothing() }),
				}
			),
		},
		ds.Settings.Section {
			title = ui.t("settings.bots.default.title"),
			description = ui.t("settings.bots.default.description"),
			search.anchor(
				"default",
				ui.column {
					w_full = true,
					gap = "$space.2",
					-- (The every-bot row and the Defaults card's thread picker write the
					-- same shared `default` entry: one storage, two doors.)
					ds.Settings.Group {
						ds.Settings.Row {
							label = ui.t("settings.bots.default.everyone"),
							description = ui.t("settings.bots.default.everyone_description"),
							control = default_picker(nil),
						},
						ds.Settings.Each(sessions.bots, default_row, {
							key = function(bot: sessions.Bot): string
								return bot.id
							end,
						}),
					},
				}
			),
		},
		ds.Settings.Section {
			title = ui.t("settings.bots.thread_models.title"),
			description = ui.t("settings.bots.thread_models.description"),
			search.anchor(
				"thread_models",
				ui.column {
					w_full = true,
					gap = "$space.2",
					ds.Settings.Each(entries, entry_row, {
						key = function(entry: models.Entry): string
							return entry.id
						end,
					}),
					ui.show(no_entries, ds.Settings.Group { nothing() }),
				}
			),
		},
		ds.Settings.Section { ds.Settings.Group { add_row() } },
	}
end

return M

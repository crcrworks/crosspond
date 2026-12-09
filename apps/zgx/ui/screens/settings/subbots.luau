--!strict
-- Settings → Subbots (ADR 0046 §5, issue #241): the identities a bot's threads
-- run as — account-level entities beside Bots, and never people's
-- correspondents.
--
-- A subbot has a home, a model configuration and a capability set like a bot,
-- and one difference this page says plainly rather than leaving implied: it
-- never talks to you. It acts in threads, under the bot it answers for, and
-- that bot stays the ceiling (its skills and MCP servers are clamped to the
-- bot's at every run, and a read-only subbot cannot write whatever its chat row
-- says).
--
-- What a role runs is not decided here: that is Settings → Bots, where the
-- account's workflow roles say which subbot fills `implementer`, `reviewer`, …
-- (ADR 0046 §5, issue #365). This page is the account's list of the identities
-- themselves — make one, name it, give it a model, retire it.
--
-- Every write is an engine call the settings bot makes too (`CreateSubbot`,
-- `ConfigureSubbot`, `SetSubbotDone` over IPC/MCP): nothing here is UI-only, and
-- a refusal's words (a name already taken, a model this device does not offer)
-- are the engine's.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local sessions = require("@account/sessions")
local chat_store = require("@app/screens/chat/store")
local subbots = require("@account/subbots")
local toast = require("@ds/toast")

-- What a refused write says on screen: the engine's own message (a rejection is
-- a string, or a table or userdata with the message on it).
local function said(err: any): string
	if type(err) == "table" or type(err) == "userdata" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local function bot_name(id: string?): string
	if id == nil or id == "" then
		return ""
	end
	for _, b in sessions.bots:get() do
		if b.id == id then
			return b.name
		end
	end
	return id
end

local function harnesses(): { ds.Harness }
	return chat_store.catalog:get().harnesses or {}
end

local function catalog_models(): { ds.Model }
	return chat_store.catalog:get().models or {}
end

local function catalog_loading(): boolean
	return chat_store.catalog:get().state ~= "ready"
end

-- A model's value in the picker's spelling is "<agent>/<id>"; a binding keeps
-- the id its agent declares, which may hold a `/` of its own, so only the
-- agent's own prefix comes off.
local function declared(harness: string?, value: string?): string?
	if value == nil or value == "" then
		return nil
	end
	if harness and harness ~= "" and string.sub(value, 1, #harness + 1) == harness .. "/" then
		return string.sub(value, #harness + 2)
	end
	return value
end

local function catalog_model(value: string): any
	for _, m in chat_store.catalog:get().models or {} do
		if m.value == value then
			return m
		end
	end
	return nil
end

-- A subbot's model as its picker reads it: "" when it follows its parent (the
-- row's own words say whose model that is).
local function wired(s: subbots.Subbot): string
	if s.model.inherit or s.model.model == nil then
		return ""
	end
	local harness = s.model.harness or ""
	local model = declared(harness, s.model.model) or s.model.model
	return if harness == "" then model else `{harness}/{model}`
end

-- The picker's value read back as a subbot's model: the agent comes with the
-- model, and an effort the picked model does not declare is let go rather than
-- refused by the engine.
local function model_of_pick(value: string, effort: string?, fallback: string?): subbots.Model
	if value == "" then
		return { inherit = true }
	end
	local m = catalog_model(value)
	local harness = (if m then m.harness else string.match(value, "^([^/]+)/")) or fallback
	local reasoning: string? = nil
	for _, level in (if m then m.efforts else nil) or {} do
		if level.value == effort then
			reasoning = effort
		end
	end
	return { inherit = false, harness = harness, model = declared(harness, value), reasoning = reasoning }
end

local M = {}

M.ID = "subbots"
M.TITLE = "Subbots"

search.index(M.ID, ui.t("settings.subbots.title"), ui.t("settings.subbots.terms"), {
	{ key = "list", title = ui.t("settings.subbots.list.title"), terms = ui.t("settings.subbots.list.terms") },
	{ key = "add", title = ui.t("settings.subbots.add.title"), terms = ui.t("settings.subbots.add.terms") },
})

-- The add form's fields: its name, whose it is ("" every bot's, else a bot's
-- id), the model it follows ("" the parent bot's, else a picker value) and
-- whether every run of it is read-only.
local new_name = ui.state("settings_subbots_new_name", "")
-- When to use it, in the person's words (issue #452): the line a bot reads
-- beside the name when it decides where a piece of work belongs.
local new_description = ui.state("settings_subbots_new_description", "")
local new_scope = ui.state("settings_subbots_new_scope", "")
local new_owner = ui.state("settings_subbots_new_owner", "")
local new_model = ui.state("settings_subbots_new_model", "")
local new_effort = ui.state("settings_subbots_new_effort", nil :: string?)
local new_read_only = ui.state("settings_subbots_new_read_only", true)
local adding = ui.state("settings_subbots_adding", false)
local add_error = ui.state("settings_subbots_add_error", "")

-- A control whose pick is its own until the engine's row answers: it holds what
-- the person picked while the write is on its way, and follows the row whenever
-- the row and the pick disagree (the write landing, or a change from another
-- surface).
local function holding(cell: State<any>, seen: State<any>, want: () -> any)
	ui.effect(function()
		local now = want()
		if now == seen:peek() then
			return
		end
		seen:set(now)
		cell:set(now)
	end)
end

-- Write one row's change, then read the rows again (the engine's answer is the
-- row, and the rows are what the page shows).
local function write(promise: any, title: string, revert: (() -> ())?)
	promise:after(function()
		subbots.load()
	end, function(err: any)
		toast.show { title = title, body = said(err), tone = "danger" }
		if revert then
			revert()
		end
	end)
end

-- A subbot's name, editable in place: the field holds what is being typed, and
-- follows the row whenever it is not being typed in (a rename from another
-- surface, or the engine's answer).
local function name_field(id: string): Node
	return ui.component(function(): Node
		local live = subbots.get(id)
		local typed = ui.use_state(if live then live.name else "")
		local focused = ui.use_state(false)
		-- One line, as the engine stores it (issue #452): a name sits beside the
		-- description in the bot's prompt, so a newline in the field is not sent
		-- as one. The engine collapses it again, whoever writes the row.
		local function current(): string
			local said = string.gsub(typed:get(), "%s+", " ")
			return (string.gsub(said, "^%s*(.-)%s*$", "%1"))
		end
		local function save()
			local now = subbots.get(id)
			if now == nil or current() == "" or current() == now.name then
				return
			end
			write(subbots.configure(id, { name = current() }), ui.t("settings.subbots.name.failed"):get())
		end
		return ui.row {
			w_full = true,
			gap = "$space.2",
			items = "end",
			ui.div {
				id = `settings-subbots-name-{id}`,
				grow = 1,
				min_w = 0,
				ds.TextField {
					value = typed,
					label = ui.t("settings.subbots.name.label"),
					placeholder = ui.t("settings.subbots.name.placeholder"),
					size = "sm",
					on_focus_change = function(on: boolean)
						focused:set(on)
					end,
					on_commit = save,
				},
			},
			ds.Button {
				id = `settings-subbots-name-save-{id}`,
				ui.t("settings.subbots.name.save"),
				tone = "secondary",
				size = "sm",
				disabled = function(): boolean
					local now = subbots.get(id)
					return now == nil or current() == "" or current() == now.name
				end,
				on_click = save,
			},
		}
	end)({})
end

-- When to use it (issue #452), editable in place like the name: the field holds
-- what is being typed and follows the row whenever it is not being typed in (a
-- description written from another surface, or the engine's answer). An
-- emptied field takes the description away — a person who cleared it meant
-- none, not "keep the old one".
local function description_field(id: string): Node
	return ui.component(function(): Node
		local live = subbots.get(id)
		local typed = ui.use_state(if live then (live.description or "") else "")
		local focused = ui.use_state(false)
		local function current(): string
			return (string.gsub(typed:get(), "^%s*(.-)%s*$", "%1"))
		end
		local function stored(): string
			local now = subbots.get(id)
			return if now then (string.gsub(now.description or "", "^%s*(.-)%s*$", "%1")) else ""
		end
		ui.effect(function()
			if focused:peek() or current() == stored() then
				return
			end
			typed:set(stored())
		end)
		local function save()
			if current() == stored() then
				return
			end
			write(
				subbots.configure(id, { description = current() }),
				ui.t("settings.subbots.blurb_failed"):get()
			)
		end
		return ui.row {
			w_full = true,
			gap = "$space.2",
			items = "end",
			ui.div {
				id = `settings-subbots-description-{id}`,
				grow = 1,
				min_w = 0,
				ds.TextField {
					value = typed,
					label = ui.t("settings.subbots.blurb.label"),
					placeholder = ui.t("settings.subbots.blurb.placeholder"),
					size = "sm",
					on_focus_change = function(on: boolean)
						focused:set(on)
					end,
					on_commit = save,
				},
			},
			ds.Button {
				id = `settings-subbots-description-save-{id}`,
				ui.t("settings.subbots.blurb.save"),
				tone = "secondary",
				size = "sm",
				disabled = function(): boolean
					return current() == stored()
				end,
				on_click = save,
			},
		}
	end)({})
end

-- What a subbot remembers between tasks: the bot's memory down the thread (the
-- default, and what a thread always read), a memory of its own, or none at all.
local function memory_picker(id: string, fallback: subbots.Subbot): Node
	return ui.component(function(): Node
		local function stored(): string
			local now = subbots.get(id)
			return if now then now.memory else fallback.memory
		end
		local chosen = ui.use_state(stored())
		local seen = ui.use_state(stored())
		holding(chosen, seen, stored)
		return ui.div {
			id = `settings-subbots-memory-{id}`,
			shrink = 0,
			ds.Select {
				value = chosen,
				name = ui.t("settings.subbots.memory.label"),
				w = 180,
				options = function(): { any }
					return {
						{ value = "inherit", label = ui.t("settings.subbots.memory.inherit") },
						{ value = "own", label = ui.t("settings.subbots.memory.own") },
						{ value = "off", label = ui.t("settings.subbots.memory.off") },
					}
				end,
				on_change = function(value: string)
					write(subbots.configure(id, { memory = value }), ui.t("settings.subbots.memory.failed"):get(), function()
						chosen:set(stored())
					end)
				end,
			},
		}
	end)({})
end

-- Whether every run of a subbot is read-only: it may not write to the files it
-- reads, whatever the chat row it runs in says (the bot's ceiling and this both
-- hold).
local function read_only_switch(id: string, fallback: subbots.Subbot): Node
	return ui.component(function(): Node
		local function stored(): boolean
			local now = subbots.get(id)
			return if now then now.readOnly else fallback.readOnly
		end
		local on = ui.use_state(stored())
		local seen = ui.use_state(stored())
		holding(on, seen, stored)
		return ui.div {
			id = `settings-subbots-read-only-{id}`,
			shrink = 0,
			ds.Switch {
				value = on,
				label = ui.t("settings.subbots.read_only.label"),
				on_change = function(value: boolean)
					write(subbots.configure(id, { readOnly = value }), ui.t("settings.subbots.read_only.failed"):get(), function()
						on:set(stored())
					end)
				end,
			},
		}
	end)({})
end

-- One subbot: what it is, its model, what it may remember, its capability and
-- its name — and the way to retire it (kept as reference, starting no run).
--
-- Only the subbots a person made stand here (issue #316): a bot's `worker` is
-- that bot's own identity, configured in the bot's own pane, so this page never
-- holds a worker row and no row offers what the engine refuses for one.
local function subbot_rows(s: subbots.Subbot): Node
	local live = ui.computed(function(): subbots.Subbot
		return subbots.get(s.id) or s
	end)
	-- The parent bot's model, in the picker's own words: a shared subbot's
	-- parent is whichever bot it runs for, so it says "the bot's".
	local owner = (subbots.get(s.id) or s).owner
	local inherited = if owner
		then ui.t("settings.subbots.model.inherited", { bot = bot_name(owner) })
		else ui.t("settings.subbots.model.inherited_shared")
	return ds.Settings.Group {
		ds.Settings.Row {
			lead = ds.Avatar {
				seed = s.id,
				size = 24,
				label = function(): string
					return live:get().name
				end,
			},
			label = function(): string
				return live:get().name
			end,
			-- The one thing every row of this page says: what it is for (when the
			-- person wrote it down), whose it is, and what it runs.
			description = function(): string
				local now = live:get()
				local words = { scope = subbots.scope_label(now), model = subbots.describe(now) }
				local said = if now.done
					then ui.t("settings.subbots.row.retired", words):get()
					else ui.t("settings.subbots.row.description", words):get()
				local hint = subbots.hint(now)
				return if hint then `{hint} · {said}` else said
			end,
			badge = ds.Badge {
				ui.t("settings.subbots.never"),
				tone = "neutral",
				size = "sm",
			},
			control = ds.Button {
				id = `settings-subbots-done-{s.id}`,
				function(): string
					return if live:get().done
						then ui.t("settings.subbots.restore"):get()
						else ui.t("settings.subbots.retire"):get()
				end,
				tone = "secondary",
				size = "sm",
				on_click = function()
					write(subbots.done(s.id, not live:peek().done), ui.t("settings.subbots.done_failed"):get())
				end,
			},
		},
		ds.Settings.Row {
			label = ui.t("settings.subbots.model.label"),
			description = ui.t("settings.subbots.model.description"),
			stacked = true,
			control = ui.div {
				id = `settings-subbots-model-{s.id}`,
				w_full = true,
				ds.ModelSetting {
					model = function(): string
						return wired(live:get())
					end,
					effort = function(): string?
						return live:get().model.reasoning
					end,
					none = inherited,
					label = ui.t("settings.subbots.model.label"),
					harnesses = harnesses,
					models = catalog_models,
					loading = catalog_loading,
					on_write = function(value: string, effort: string?, revert: () -> ())
						write(
							subbots.configure(s.id, {
								model = model_of_pick(value, effort, live:peek().model.harness),
							}),
							ui.t("settings.subbots.model.failed"):get(),
							revert
						)
					end,
					on_clear = function(revert: (() -> ())?)
						write(subbots.configure(s.id, { model = { inherit = true } }), ui.t("settings.subbots.model.failed"):get(), revert)
					end,
				},
			},
		},
		ds.Settings.Row {
			label = ui.t("settings.subbots.memory.label"),
			description = ui.t("settings.subbots.memory.description"),
			control = memory_picker(s.id, s),
		},
		ds.Settings.Row {
			label = ui.t("settings.subbots.read_only.label"),
			description = ui.t("settings.subbots.read_only.description"),
			control = read_only_switch(s.id, s),
		},
		ds.Settings.Row {
			label = ui.t("settings.subbots.blurb.label"),
			description = ui.t("settings.subbots.blurb.description"),
			stacked = true,
			control = description_field(s.id),
		},
		ds.Settings.Row {
			label = ui.t("settings.subbots.name.label"),
			description = ui.t("settings.subbots.name.description"),
			stacked = true,
			control = name_field(s.id),
		},
	}
end

-- How many retired subbots there are, said beside the section's title: they
-- stay readable as reference, and nothing runs them until they are restored.
local function retire_note(rows: { subbots.Subbot }): string
	local n = 0
	for _, s in rows do
		if s.done then
			n += 1
		end
	end
	if n == 0 then
		return ""
	end
	return ui.t("settings.subbots.retired", { n = n }):get()
end

local function add_form(): Node
	return ds.Settings.Row {
		label = ui.t("settings.subbots.add.title"),
		description = ui.t("settings.subbots.add.description"),
		stacked = true,
		control = ui.column {
			w_full = true,
			gap = "$space.2",
			ui.div {
				id = "settings-subbots-add-name",
				w_full = true,
				ds.TextField {
					value = new_name,
					label = ui.t("settings.subbots.name.label"),
					placeholder = ui.t("settings.subbots.name.placeholder"),
					error = add_error,
					on_commit = function()
						if not adding:get() then
							M.add()
						end
					end,
				},
			},
			ui.div {
				id = "settings-subbots-add-description",
				w_full = true,
				ds.TextField {
					value = new_description,
					label = ui.t("settings.subbots.blurb.label"),
					placeholder = ui.t("settings.subbots.blurb.placeholder"),
					on_commit = function()
						if not adding:get() then
							M.add()
						end
					end,
				},
			},
			ui.row {
				gap = "$space.2",
				items = "end",
				wrap = true,
				ui.div {
					id = "settings-subbots-add-scope",
					shrink = 0,
					ds.Select {
						value = new_scope,
						name = ui.t("settings.subbots.add.scope"),
						w = 170,
						options = function(): { any }
							return {
								{ value = "", label = ui.t("settings.subbots.scope.everyone") },
								{ value = "bot", label = ui.t("settings.subbots.scope.one_bot") },
							}
						end,
					},
				},
				ui.show(function(): boolean
					return new_scope:get() == "bot"
				end, ui.div {
					id = "settings-subbots-add-owner",
					shrink = 0,
					ds.Select {
						value = new_owner,
						name = ui.t("settings.subbots.add.owner"),
						w = 170,
						options = function(): { any }
							local out: { any } = {}
							for _, b in sessions.bots:get() do
								table.insert(out, { value = b.id, label = b.name })
							end
							return out
						end,
					},
				}),
				ui.div {
					id = "settings-subbots-add-model",
					shrink = 0,
					ds.ModelSetting {
						model = function(): string
							return new_model:get()
						end,
						effort = function(): string?
							return new_effort:get()
						end,
						none = ui.t("settings.subbots.model.inherited_shared"),
						label = ui.t("settings.subbots.model.label"),
						harnesses = harnesses,
						models = catalog_models,
						loading = catalog_loading,
						on_write = function(value: string, effort: string?, _revert: () -> ())
							new_model:set(value)
							new_effort:set(effort)
						end,
						on_clear = function(_revert: (() -> ())?)
							new_model:set("")
							new_effort:set(nil)
						end,
					},
				},
				ui.row {
					gap = "$space.2",
					items = "center",
					shrink = 0,
					ui.text {
						ui.t("settings.subbots.read_only.label"),
						text_size = "$font.size.sm",
						color = "$text.secondary",
					},
					ui.div {
						id = "settings-subbots-add-read-only",
						shrink = 0,
						ds.Switch {
							value = new_read_only,
							label = ui.t("settings.subbots.read_only.label"),
						},
					},
				},
				ds.Button {
					id = "settings-subbots-add",
					ui.t("settings.subbots.add.action"),
					tone = "secondary",
					size = "sm",
					disabled = function(): boolean
						return adding:get() or new_name:get() == "" or (new_scope:get() == "bot" and new_owner:get() == "")
					end,
					on_click = function()
						M.add()
					end,
				},
			},
		},
	}
end

-- Make a subbot from the form: its name, whose it is, the model it follows and
-- whether its runs may write. The engine refuses a name already taken by name.
function M.add()
	if adding:get() or new_name:get() == "" then
		return
	end
	if new_scope:get() == "bot" and new_owner:get() == "" then
		return
	end
	adding:set(true)
	add_error:set("")
	local pick = new_model:get()
	local made = subbots.create({
		name = new_name:get(),
		description = new_description:get(),
		scope = if new_scope:get() == "bot" then "own" else "shared",
		bot = if new_scope:get() == "bot" then new_owner:get() else nil,
		model = if pick == "" then { inherit = true } else model_of_pick(pick, new_effort:get(), nil),
		readOnly = new_read_only:get(),
	})
	made:after(function()
		adding:set(false)
		new_name:set("")
		new_description:set("")
		new_model:set("")
		new_effort:set(nil)
		subbots.load()
	end, function(err: any)
		adding:set(false)
		add_error:set(said(err))
	end)
end

function M.view(): Node
	ui.effect(function()
		if chat_store.catalog:get().state == "looking" then
			pcall(chat_store.load_catalog)
		end
	end)
	ui.effect(function()
		if subbots.now:get().state ~= "ready" then
			pcall(subbots.load)
		end
	end)
	local rows = ui.computed(function(): { subbots.Subbot }
		return subbots.now:get().rows
	end)
	return ds.Settings.Page {
		title = ui.t("settings.subbots.title"),
		description = ui.t("settings.subbots.description"),
		ds.Settings.Section {
			title = ui.t("settings.subbots.list.title"),
			description = ui.t("settings.subbots.list.description"),
			trail = ui.text {
				function(): string
					return retire_note(rows:get())
				end,
				shrink = 0,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
			search.anchor(
				"list",
				ui.column {
					w_full = true,
					gap = "$space.2",
					ds.Settings.Each(rows, subbot_rows, {
						key = function(s: subbots.Subbot): string
							return s.id
						end,
					}),
					ui.show(function(): boolean
						return #rows:get() == 0
					end, ds.Settings.Group { ds.Settings.Row { label = ui.t("settings.subbots.list.empty") } }),
				}
			),
		},
		ds.Settings.Section {
			search.anchor("add", ds.Settings.Group { add_form() }),
		},
	}
end

return M

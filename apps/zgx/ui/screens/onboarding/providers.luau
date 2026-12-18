-- The coding agents on this computer, the last numbered step either way, in
-- Settings → Providers' own cards (ds.ProviderCard): each agent with its
-- version and switch, its accounts with their plan and usage, and at its
-- foot the way to connect one, so several can be connected here as in
-- Settings. The gallery's Your agents is the design, and its states are
-- this step's: looking, found, a sign-in waiting or failed (in the card's
-- foot), none installed (the agents to install, each a click, and Check
-- again; Skip for now is the explicit way past it), installs under way, no
-- agent switched on, agents installed but none signed in (a callout under
-- the cards says so, and Check again sits beside Skip), and this computer couldn't be
-- checked (Skip for now again). No usable agent means Continue waits: Skip
-- for now is how the person moves on, and the ending says what is missing.
--
-- What's found is the engine's (account/agents), read through readiness.
-- The cards and install rows are mark-only (ProviderCard draws a mark): an
-- ACP registry agent has an icon instead and is counted by readiness for
-- the step's state, not drawn in those rows. The cards are a keyed
-- `ui.each` whose rows get their agent as state: an
-- agent's card is built once and changes in place as its switch flips, its
-- sign-in starts and ends, its accounts come and go and their usage moves,
-- so the button just pressed stays, and the page keeps its scroll
-- (tests/providers_stability). Only the step's own states swap (`presence`),
-- as only they replace what shows.

local ds = require("@ds")
local agents = require("@account/agents")
local toast = require("@ds/toast")
local state = require("./state")
local readiness = require("./readiness")
local Onboarding = ds.Onboarding

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

local function by_id(a: agents.Agent): string
	return a.id
end

-- The state of the step: looking, unavailable, install, disabled, signin or
-- found (readiness).
local function kind(): readiness.Kind
	return readiness.kind()
end

-- No agent can answer yet: Continue waits and Skip for now is the way on.
local function needs_skip(): boolean
	local k = kind()
	return k == "install" or k == "disabled" or k == "signin" or k == "unavailable"
end

-- Looking again is worth offering wherever an install or sign-in can land
-- from outside Crosspond (an unavailable computer has its own Try again).
local function can_check(): boolean
	local k = kind()
	return k == "install" or k == "disabled" or k == "signin"
end

-- An agent's card, from its row of the list (`row`, the agent as it
-- stands): built once, everything on it read from the row.
local function card(row: State<agents.Agent>): Node
	local first = row:peek()
	local id = first.id
	-- The switch is the card's own, for as long as the card stands. It
	-- follows the engine, and a flip goes to the engine, whose answer comes
	-- back in the row.
	local on = ui.use_state(first.enabled)
	local engine_said = first.enabled
	ui.effect(function()
		local said, flipped = row:get().enabled, on:get()
		if said ~= engine_said then
			engine_said = said
			if flipped ~= said then
				on:set(said)
			end
		elseif flipped ~= said then
			agents.set_enabled(id, flipped)
		end
	end)
	return ds.ProviderCard.Card {
		provider = { id = id, name = first.name, mark = first.mark :: string },
		version = function()
			return row:get().version
		end,
		accounts = function()
			return row:get().accounts :: any
		end,
		foot = function()
			return row:get().login
		end,
		enabled = on,
		active = function()
			for _, acc in row:get().accounts do
				if acc.active then
					return acc.email
				end
			end
			return nil
		end,
		settings = false,
		on_add = function()
			agents.sign_in(id)
		end,
		-- An agent with a login per model provider: its accounts by provider,
		-- each group adding its own.
		groups = if first.groups
			then function()
				return (row:get().groups or {}) :: any
			end
			else nil,
		login_for = function(): string?
			return row:get().login_for
		end,
		on_add_to = function(provider: string)
			agents.sign_in_to(id, provider)
		end,
		-- API keys: typed on this Mac for this Mac's agents only.
		on_add_key = function(provider: string, key: string, name: string?): any
			return agents.add_key(id, provider, key, name)
		end,
		on_rename = function(acc, name: string): any
			return agents.rename(id, acc.id, name)
		end,
		keys_here = function(): boolean
			return agents.now:get().target == nil
		end,
		key_request = function(): string?
			local agent, provider = string.match(agents.key_request:get(), "^([^:]+):(.+)$")
			return if agent == id then provider else nil
		end,
		key_request_seen = function()
			agents.key_request:set("")
		end,
		on_code = function(code: string)
			-- (A code the engine refuses says why: never a click that
			-- does nothing.)
			agents.complete(id, code):after(function() end, function(err: any)
				local message = if type(err) == "table" then err.message else tostring(err)
				-- (Given up by the person: nothing to say.)
				if message == "cancelled" then
					return
				end
				toast.show {
					title = ui.t("settings.providers.couldnt_finish", { name = first.name }):get(),
					body = if message == "offline" then nil else message,
					tone = "danger",
				}
			end)
		end,
		settle = function(next: string)
			local login = row:peek().login
			if next == "waiting" then
				agents.retry(row:peek())
			elseif login == "waiting" or login == "code" then
				agents.cancel(id)
			else
				agents.dismiss(id)
			end
		end,
		on_switch = function(acc)
			if acc.id then
				-- (Refused or out of reach: said, never swallowed.)
				agents.switch(id, acc.id):after(function() end, function(err: any)
					local message = if type(err) == "table" then err.message else nil
					toast.show {
						title = ui.t("settings.providers.couldnt_switch"):get(),
						body = if message == "offline" then nil else message,
						tone = "danger",
					}
				end)
			end
		end,
		on_remove = function(acc)
			if acc.id then
				agents.remove(id, acc.id)
			end
		end,
	}
end

local function cards(): Node
	return ui.column {
		w_full = true,
		gap = "$space.4",
		ui.each(ui.computed(readiness.marked_installed), function(_a: agents.Agent, _i: number, row: State<agents.Agent>): Node
			return card(row)
		end, { key = by_id }),
	}
end

-- Nothing on this Mac: the agents Crosspond can install, a click each; one it
-- can't says to install it yourself. A row each, keyed, its install under
-- way read from its row; each brings the rule above it but the first.
local function install(): Node
	local function top(): string?
		local list = readiness.marked()
		return if list[1] then list[1].id else nil
	end
	return ds.Settings.Group {
		ui.column {
			w_full = true,
			ui.each(ui.computed(readiness.marked), function(_a: agents.Agent, _i: number, row: State<agents.Agent>): Node
				local a = row:peek()
				return ui.column {
					w_full = true,
					ui.show(function()
						return top() ~= a.id
					end, ds.Settings.Rule()),
					ds.ProviderCard.InstallRow({ name = a.name, mark = a.mark :: string, manual = not a.can_install }, function()
						return row:get().installing
					end, function()
						agents.install(a.id)
					end),
				}
			end, { key = by_id }),
		},
	}
end

-- Why setup can't go on yet, and the one thing to do about it: install an
-- agent, turn one on, or sign in. Check again asks the engine again (an
-- install or sign-in finished outside Crosspond, or a sign-in landed).
local function guidance(k: string): Node?
	if k == "install" then
		return ds.Callout {
			tone = "info",
			title = ui.t("onboarding.providers.install_title"),
			body = ui.t("onboarding.providers.install_body"),
		}
	elseif k == "signin" then
		return ds.Callout {
			tone = "warning",
			title = ui.t("onboarding.providers.signin_title"),
			body = ui.t("onboarding.providers.signin_body"),
		}
	elseif k == "disabled" then
		return ds.Callout {
			tone = "warning",
			title = ui.t("onboarding.providers.disabled_title"),
			body = ui.t("onboarding.providers.disabled_body"),
		}
	end
	return nil
end

-- The states that swap what shows: looking, unavailable, and nothing
-- installed. Found, signin and disabled are one screen — the cards stay
-- the same nodes as a switch flips or a sign-in lands (tests/providers_
-- stability), and only the guidance under them comes and goes.
local function state_key(k: string): string
	if k == "looking" or k == "unavailable" or k == "install" then
		return k
	end
	return "cards"
end

local function body(k: string): Node
	if k == "looking" then
		return ds.ProviderCard.Loading()
	elseif k == "unavailable" then
		return ds.ProviderCard.Unavailable(function()
			return ui.t("onboarding.providers.this_mac"):get()
		end, agents.load)
	elseif k == "install" then
		return ui.column { w_full = true, gap = "$space.4", guidance(k) :: any, install() }
	end
	return ui.column {
		w_full = true,
		gap = "$space.4",
		cards(),
		-- (Under the cards: the list above never moves when the state changes.
		-- Keyed by state so the callout's words change with it.)
		ui.presence(function()
			local k = kind()
			return if k == "found" then "none" else k
		end, function(k: string): Node
			if k == "none" then
				return ui.column {}
			end
			return guidance(k) :: any
		end, { w_full = true }),
	}
end

return function(props: Props): Node
	-- (Once a visit: a hot reload doesn't ask again.)
	state.once_a_visit("agents", agents.load)
	-- The words and the cards scroll together (ds.Onboarding.ScrollStep).
	return Onboarding.ScrollStep {
		-- (A reload puts its titles back as they were.)
		place = "providers",
		step = props.step,
		count = props.count,
		back = Onboarding.Back { on_click = props.on_back },
		aside = ui.show(needs_skip, function()
			return ui.row {
				gap = "$space.2",
				items = "center",
				ui.show(can_check, Onboarding.Quiet { label = ui.t("onboarding.providers.check_again") :: any, on_click = agents.load }),
				Onboarding.Quiet { label = ui.t("onboarding.skip_for_now") :: any, on_click = props.on_continue },
			}
		end),
		continue = {
			label = ui.t("common.continue") :: any,
			disabled = function()
				return not readiness.ok()
			end,
			on_click = props.on_continue,
		},
		form = {
			measure = Onboarding.LIST_MEASURE,
			-- Nothing to run yet: the title asks for one.
			title = function()
				return if kind() == "install" then ui.t("onboarding.providers.title_install"):get() else ui.t("onboarding.providers.title"):get()
			end :: any,
			-- (One line in every state, so the title never moves.)
			body = function()
				local k = kind()
				if k == "looking" then
					return ui.t("onboarding.providers.looking"):get()
				elseif k == "unavailable" then
					return ui.t("onboarding.providers.unavailable"):get()
				elseif k == "install" then
					return ui.t("onboarding.providers.none"):get()
				elseif k == "disabled" then
					return ui.t("onboarding.providers.off", { n = #readiness.installed() }):get()
				elseif k == "signin" then
					return ui.t("onboarding.providers.signed_out", { n = #readiness.installed() }):get()
				end
				return ui.t("onboarding.providers.found", { n = #readiness.ready() }):get()
			end,
		},
		-- The step's own states: these alone swap what shows.
		ui.presence(function()
			return state_key(kind())
		end, body, { w_full = true, enter = { opacity = { 0, 1 }, duration = 140 }, exit = { opacity = 0, duration = 80 }, mode = "wait" }),
	}
end

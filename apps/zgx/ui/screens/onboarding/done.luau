-- Setup's ending: the agent this computer runs, the chats staying here, and
-- the way into Crosspond. Not a numbered step, so no dots. The gallery's All
-- set is the design.
--
-- When no coding agent can answer yet (none installed, none signed in, or
-- every one switched off), the agent's row says so plainly and where to fix
-- it (Settings → Providers), so the seeded Settings bot never meets a person
-- with nothing to go on. Looking for agents is said once, then the row
-- follows the engine's answer in place.

local ds = require("@ds")
local Onboarding = ds.Onboarding
local actions = require("./actions")
local readiness = require("./readiness")
local state = require("./state")

export type Props = { on_back: () -> () }

-- A row's lead for a truth: the gallery's tick when all is well, or a tone's
-- glyph when something still needs attention.
local function lead(kind: readiness.Kind): Node
	local tone = if kind == "found" then "success" elseif kind == "looking" or kind == "unavailable" then "neutral" else "warning"
	local glyph = if kind == "found" then "check-circle" elseif kind == "looking" or kind == "unavailable" then "info-circle" else "danger-triangle"
	return ui.row {
		w = 32,
		h = 32,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = `$zeron.tone.{tone}.wash`,
		color = `$zeron.tone.{tone}.ink`,
		ds.Icon { name = glyph :: any, size = 16 },
	}
end

local function agent_label(k: readiness.Kind): string
	if k == "found" then
		return ui.t("onboarding.done.agent_ready"):get()
	elseif k == "install" then
		return ui.t("onboarding.done.agent_none"):get()
	elseif k == "disabled" then
		return ui.t("onboarding.done.agent_off"):get()
	elseif k == "signin" then
		return ui.t("onboarding.done.agent_missing"):get()
	end
	return ui.t("onboarding.done.agent_looking"):get()
end

local function agent_body(k: readiness.Kind): string
	if k == "found" then
		local names: { string } = {}
		for _, a in readiness.ready() do
			table.insert(names, a.name)
		end
		return ui.t("onboarding.done.agent_ready_names", { names = table.concat(names, ", ") }):get()
	elseif k == "looking" or k == "unavailable" then
		return ui.t("onboarding.done.agent_looking_body"):get()
	end
	local body = if k == "install"
		then ui.t("onboarding.done.agent_none_body"):get()
		elseif k == "disabled"
			then ui.t("onboarding.done.agent_off_body"):get()
			else ui.t("onboarding.done.agent_missing_body"):get()
	return `{body} {ui.t("onboarding.done.agent_need"):get()}`
end

local function agent_row(): Node
	return ds.Settings.Row {
		label = function()
			return agent_label(readiness.kind())
		end,
		description = function()
			return agent_body(readiness.kind())
		end,
		lead = ui.presence(function()
			return readiness.kind()
		end, lead),
	}
end

local function tick(): Node
	return ui.row {
		w = 32,
		h = 32,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = "$zeron.tone.success.wash",
		color = "$zeron.tone.success.ink",
		ds.Icon { name = "check-circle", size = 16 },
	}
end

return function(props: Props): Node
	-- (Once a visit: the agents as Providers left them, or asked for now.)
	state.once_a_visit("agents", readiness.load)
	local rows: { Node } = {
		agent_row(),
		ds.Settings.Row {
			label = ui.t("onboarding.done.local.label"),
			description = ui.t("onboarding.done.local.description"),
			lead = tick(),
		},
	}
	return Onboarding.Step {
		back = Onboarding.Back { on_click = props.on_back },
		continue = {
			label = ui.t("onboarding.done.open_zeron") :: any,
			max_w = 260,
			on_click = actions.finish,
		},
		Onboarding.Form {
			wide = true,
			title = ui.t("onboarding.done.title") :: any,
			body = ui.t("onboarding.done.body") :: any,
			ds.Settings.Group(rows :: any),
		},
	}
end

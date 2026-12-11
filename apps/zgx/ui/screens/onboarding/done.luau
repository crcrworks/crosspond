-- Setup's ending: the chats stay on this Mac, and the way into Crosspond.
-- Not a numbered step, so no dots. The gallery's All set is the design.
--
-- Not wired yet: the shell doesn't exist in this app, so the way in
-- finishes setup (the window closes; the shell opens here once it exists).

local ds = require("@ds")
local Onboarding = ds.Onboarding
local actions = require("./actions")

export type Props = { on_back: () -> () }

-- A row's lead for a fact rather than a thing: the gallery's tick.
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
	local rows: { Node } = {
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

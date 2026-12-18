-- Setup's ending for this device: the coding agent it runs, the chats
-- staying on this computer, and the way into Crosspond. Not a numbered step,
-- so no dots. When no agent is ready (none installed, none signed in, or
-- switched off), the agent's row says what is missing and where to fix it
-- (Settings → Providers). The gallery's All set is the design.

local ds = require("@ds")
local kit = require("@demos/example_kit")

local shown = ui.state("ex_sd_state", "ready")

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

local function warn(): Node
	return ui.row {
		w = 32,
		h = 32,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = "$zeron.tone.warning.wash",
		color = "$zeron.tone.warning.ink",
		ds.Icon { name = "danger-triangle", size = 16 },
	}
end

return {
	id = "ex_setup_done",
	title = "You're all set",
	about = "The ending of this device's setup: the coding agent (or what to do when none is signed in), the chats staying on this computer, and the way into Crosspond.",
	demo = function()
		local function ready(): boolean
			return shown:get() == "ready"
		end
		local rows: { Node } = {
			ds.Settings.Row {
				label = function()
					return if ready() then "Coding agent ready" else "No coding agent is signed in yet"
				end,
				description = function()
					return if ready()
						then "Signed in: Claude Code"
						else "Open Settings → Providers and install one, then sign in. Bots, including Settings, need an agent to answer."
				end,
				lead = ui.presence(function(): string
					return if ready() then "ok" else "warn"
				end, function(k: string): Node
					return if k == "ok" then tick() else warn()
				end),
			},
			ds.Settings.Row {
				label = "Chats stay on this computer",
				description = "Stored on this computer. Pair a device when you want them there too.",
				lead = tick(),
			},
		}
		return kit.stage {
			states = {
				{ value = "ready", label = "Agent ready" },
				{ value = "none", label = "No agent yet" },
			},
			state = shown,
			w = 680,
			h = 500,
			kit.step {
				back = kit.back {},
				continue = { label = "Open Crosspond" },
				kit.form {
					wide = true,
					title = "You're all set",
					body = "Here's what was set up.",
					ds.Settings.Group(rows :: any),
				},
			},
		}
	end,
}

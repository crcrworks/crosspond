-- The update button and panel with Crosspond's own row, for the before/after
-- pictures in docs/screenshots/crosspond-icon: the fixture sets the rows the
-- shell's updates watch would give it, then opens the panel.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local Updates = require("@app/screens/shell/updates")
ui.after(0, function()
	ui.shared("updates", {} :: any):set({
		rows = {
			{
				id = "metal:zeron",
				device = "metal",
				device_name = "metal",
				here = false,
				connected = true,
				kind = "zeron",
				phase = "available",
				installed = "1.0",
				latest = "1.1",
				action = "update",
				active = false,
			},
			{
				id = "here:claude-code",
				device = "here",
				device_name = "here",
				here = true,
				connected = true,
				kind = "agent",
				harness = "claude-code",
				name = "Claude Code",
				mark = "claude",
				phase = "available",
				installed = "1.0",
				latest = "1.1",
				action = "update",
				active = false,
			},
		},
	})
end)
return ui.column {
	w_full = true,
	h_full = true,
	items = "end",
	p = "$space.3",
	Updates.Button {},
	require("@ds/toast").Host {},
}

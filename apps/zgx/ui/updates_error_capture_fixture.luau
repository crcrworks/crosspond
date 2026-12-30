-- The top-right update panel with a failed Crosspond row carrying the updater's
-- staged-binary error, for the before/after pictures in
-- docs/screenshots/update-error-wrap. Click `#updates-button` to open it.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local Updates = require("@app/screens/shell/updates")

local MESSAGE = [[staged binary reported "Crosspond 0.3.28" (exit exit status: 0), expected "zeron 0.3.28"]]

ui.after(0, function()
	ui.shared("updates", {} :: any):set({
		rows = {
			{
				id = "here:zeron",
				device = "",
				device_name = "",
				here = true,
				connected = true,
				kind = "zeron",
				phase = "failed",
				installed = "0.3.27",
				latest = "0.3.28",
				action = "retry",
				active = false,
				message = MESSAGE,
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

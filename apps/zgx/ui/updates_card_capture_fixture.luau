-- The shell fixture with this Mac's Crosspond update card at the sidebar's
-- foot, for the before/after pictures in docs/screenshots/update-error-wrap:
-- available by default, with `fixture.update_error` switching it to the
-- updater's staged-binary failure.
local node = require("./shell_fixture")

local MESSAGE = [[staged binary reported "Crosspond 0.3.28" (exit exit status: 0), expected "zeron 0.3.28"]]
local about = ui.shared("about", { app_version = "0.3.27", available = false } :: any)
local function set(fields: { [string]: any })
	local now: any = {
		app_version = "0.3.27",
		app_build = "1793000000",
		engine_version = "0.3.27",
		self_updating = true,
		latest = "0.3.28",
		available = true,
		flow = "idle",
		flow_version = nil,
		flow_error = nil,
	}
	for k, v in fields do
		now[k] = v
	end
	about:set(now)
end
ui.after(0, function()
	set({})
end)
ui.command {
	id = "fixture.update_error",
	title = "Fixture: failed update",
	run = function()
		set({ flow = "failed", flow_version = "0.3.28", flow_error = MESSAGE })
	end,
}
ui.command {
	id = "fixture.update_available",
	title = "Fixture: available update",
	run = function()
		set({})
	end,
}
return node

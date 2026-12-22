-- Settings → Workflow's update-available state (issue #849) on the shell
-- fixture. The update itself is published by `settings_stub.workflow_updates`
-- (ui/settings_stub.luau); this fixture only opens Workflow so the state can
-- be driven by a test or an audit shot. `workflow_updates_fixture` is
-- ui/shell_fixture.luau with the page's command added.

local node = require("./shell_fixture")
local route = require("@app/screens/shell/route")

ui.command {
	id = "workflow_updates.open",
	title = "Open Settings → Workflow",
	run = function()
		route.settings("workflows")
	end,
}

return node

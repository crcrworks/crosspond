-- A Task row's GitHub issue and thread pull request (issue #861), for the
-- before/after pictures in docs/screenshots/task-link-icons: the shell with
-- the GitHub plugin loaded as a dev plugin and the engine's watch telling
-- t-pr's pull request. Run with:
--   ZERON_ZGX_DEV_PLUGINS=plugins-builtin/github
--   ZERON_ZGX_DEV_GITHUB=../../docs/screenshots/task-link-icons/dev-github.json
-- (src/audit_shots.rs; see that folder's README).
local node = require("./shell_fixture")
ui.after(0, function()
	ui.shared("plugin.github.github", {} :: any):set({
		["t-pr"] = {
			number = 1264,
			title = "Thread pull request",
			url = "https://github.com/zeronsh/zgx/pull/1264",
			state = "open",
			ci = "failed",
		},
	})
end)
return node

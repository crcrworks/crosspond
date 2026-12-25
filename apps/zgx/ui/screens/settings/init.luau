-- Settings' pages: General, Appearance and Notifications; Providers (this
-- Mac's agents), **Models** (the models every bot shares, and the preset
-- recipes a new bot is born from), Bot, Subbot and Workflow; Devices and
-- Projects (the folders your sessions work in); Cloud and Billing (a Cloud
-- machine's, while it has one). There is no account page any more (ADR 0083):
-- Devices is where this machine and the hosts it paired with live.
-- Each is a module of its own with `ID`, `TITLE` and `view`, added to the
-- shell's settings (screens/shell/settings: the list, the page beside it),
-- ahead of Plugins and the shell's Archived. Also the search atop the list (⌘F,
-- search.luau), and the sessions' chimes (chimes.luau).
--
-- The shell preloads this module (screens/shell/init.luau's list), so a
-- broken save here shows as that failure, not a blank window.

local settings = require("@app/screens/shell/settings")
local route = require("@app/screens/shell/route")
local search = require("@app/screens/settings/search")
require("@app/screens/settings/chimes")

local general = require("@app/screens/settings/general")
local appearance = require("@app/screens/settings/appearance")
local activity_page = require("@app/screens/settings/activity")
local notifications = require("@app/screens/settings/notifications")
local providers = require("@app/screens/settings/providers")
local mcp_page = require("@app/screens/settings/mcp")
local vault_page = require("@app/screens/settings/vault")
local bots_page = require("@app/screens/settings/bots")
local subbots_page = require("@app/screens/settings/subbots")
local workflows_page = require("@app/screens/settings/workflows")
-- Issue #1081: the Preset page became the **Models** page — every app-wide model
-- setting (the shared bot default, the Decision Model, the Title Model) at its
-- top, and the preset recipes below — and it stands above Bot.
local models_page = require("@app/screens/settings/presets")
local devices = require("@app/screens/settings/devices")
local projects_page = require("@app/screens/settings/projects")
local files = require("@app/screens/settings/files")
local browser = require("@app/screens/settings/browser")
local browser_history = require("@app/screens/settings/browser_history")
local shortcuts = require("@app/screens/settings/shortcuts")
local voice = require("@app/screens/settings/voice")
local appshots = require("@app/screens/settings/appshots")
local about = require("@app/screens/settings/about")
local cloud_page = require("@app/screens/settings/cloud")
local billing_page = require("@app/screens/settings/billing")
local cloud = require("@account/cloud")

type Module = { ID: string, TITLE: string, view: () -> Node }

-- Ahead of the pages others add (Plugins, which joins Organization after
-- Members; the shell's Archived): whichever of them is listed first.
local function ahead(): string
	for _, id in settings.pages:peek() do
		if id == "plugins" or id == "archived" then
			return id
		end
	end
	return "archived"
end

local function add(m: Module, icon: string, group: string, private: boolean?)
	settings.add {
		id = m.ID,
		title = m.TITLE,
		icon = icon,
		group = group,
		-- (The shell centres each page in the room beside the list.)
		view = m.view,
		before = ahead(),
		private = private,
	}
end

-- Bots and models first (issues #690 and #1081): Providers (the agents/models
-- this Mac offers), then Models (the app-wide models every bot shares and the
-- presets a new bot is born from), then Bot, Subbot and Workflow — ahead of
-- Personal. Providers is included here with the models it supplies.
add(providers, "widget", "Bots & Models")
-- Every app-wide model setting, and the preset recipes (issue #1081): one page
-- called Models, above Bot, because a new bot is born from these rather than
-- owning them. (It was the Preset page, under Bot.)
add(models_page, "magic-stick", "Bots & Models")
-- Every bot at once: the model each runs, and the thread models they may be
-- started on (the per-bot view of the same is its own pane, ADR 0016).
add(bots_page, "bot", "Bots & Models")
-- The identities those bots' threads run as (ADR 0046): account-level, beside
-- Bot, and never somebody you message.
add(subbots_page, "access-supervised", "Bots & Models")
-- The procedure side: templates and role names, each owning its own settings.
add(workflows_page, "checklist", "Bots & Models")
add(general, "settings-minimalistic", "Personal")
add(appearance, "tuning", "Personal")
add(activity_page, "inbox", "Personal")
add(notifications, "bell", "Personal")
add(voice, "microphone", "Personal")
add(files, "folder", "Personal")
add(shortcuts, "keyboard", "Personal")
add(appshots, "gallery", "Personal")
-- The panel's browser, under a heading of its own (room for what it grows:
-- site data, permissions, downloads).
add(browser, "global", "Browser")
add(browser_history, "clock-circle", "Browser")
add(mcp_page, "remote-server", "Devices", true)
add(vault_page, "lock-keyhole-unlocked", "Personal")
add(devices, "laptop", "Devices")
add(projects_page, "folder-with-files", "Devices")
-- Last, under Crosspond's own heading (the shipping app's About and its
-- updates, in its app menu): after everything, Archived too.
settings.add {
	id = about.ID,
	title = about.TITLE,
	icon = "info-square",
	group = "Crosspond",
	view = about.view,
}

-- Cloud and Billing, only while the account has Cloud (the shipping app's
-- `cloud_offered`): listed ahead of Crosspond's own, and found by the search
-- only then.
settings.extra("cloud", function(): { any }
	if not cloud.offered() then
		return {}
	end
	return {
		{ id = cloud_page.ID, title = cloud_page.TITLE, icon = "cloud", group = "Cloud", view = cloud_page.view, private = true },
		{ id = billing_page.ID, title = billing_page.TITLE, icon = "wallet", group = "Cloud", view = billing_page.view, private = true },
	}
end)
ui.effect(function()
	if cloud.offered() then
		search.index(cloud_page.ID, ui.t("settings.cloud.title"), cloud_page.TERMS, cloud_page.ROWS)
		search.index(billing_page.ID, ui.t("settings.billing.title"), billing_page.TERMS, billing_page.ROWS)
	else
		search.unindex(cloud_page.ID)
		search.unindex(billing_page.ID)
	end
end)
-- Cloud's status, once, as Settings opens (whether it has Cloud lists the
-- pages, and the new chat's Work in offers it). A Cloud machine is a
-- provisioned one; there is no account to sign in or out of here.
ui.effect(function()
	if cloud.now:peek().phase == "unknown" then
		cloud.load()
	end
end)

-- The search: its field heads the list, and while something is typed its
-- results stand in the pages' place.
settings.head(search.Field, {
	replaces = function(): boolean
		return search.query:get() ~= ""
	end,
})

-- The account's old pages (a link, a history entry, a saved route): Profile
-- is Devices now, and the organization's pages are gone with the account.
ui.effect(function()
	local r = route.current:get()
	if r.name == "settings" and (r.page == "profile" or r.page == "account") then
		search.open({ page = "devices", key = "", title = "", where = "", score = 0 })
	end
end)

return {}

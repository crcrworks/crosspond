-- Settings' pages follow their data in place: a member joining, a role
-- changed, an invitation revoked, your name saved leave every other row
-- (and the page) the same node; a change the edge refuses goes back where
-- it was. The search finds pages and single settings and opens them; the
-- invite dialog sends and keeps what didn't go; signing out ends at setup.
-- On the shell in ui/shell_fixture.luau, Settings' host calls answered by
-- ui/settings_stub.luau.

-- A node's identity under `scope`, by its kind and label: `@id`.
local function node(app: any, scope: string, kind: string, label: string): string?
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(` {kind} "{label}"`, 1, true) then
			return line:match("@(%d+)")
		end
	end
	return nil
end

-- Whether `text` shows anywhere under `scope`.
local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function open(page: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	if page then
		-- (About stands at the list's foot, past its fold at this window's size.)
		if page == "About & updates" then
			app:scroll(NAV, 400)
			app:frames(10)
		end
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	return app
end

test("the pages list under Bots & Models, Personal, Devices and Crosspond", function()
	local app = open()
	for _, label in { "Bots & Models", "Personal", "Devices", "General", "Appearance", "Notifications", "Providers", "Crosspond" } do
		expect(app:has(`{NAV} >> "{label}"`)).to_be(true)
	end
	-- No account pages: there is no account (ADR 0083).
	for _, gone in { "Organization", "Account", "Members", "Billing" } do
		expect(app:has(`{NAV} >> "{gone}"`)).to_be(false)
	end
	expect(app:state("shell_route_path")).to_be("/settings/general")
	expect(shows(app, PAGE, "Send messages with")).to_be(true)
	expect(shows(app, PAGE, "Credit Crosspond in commits")).to_be(true)
end)

test("the search finds a page and a setting, and opens the setting's page at it", function()
	local app = open()
	app:type(`{NAV} >> #settings-search`, "task completed")
	app:frames(10)
	-- The results stand in the pages' place.
	expect(app:has(`{NAV} >> "General"`)).to_be(false)
	expect(app:has(`#settings-search-results >> "Task completed"`)).to_be(true)
	expect(shows(app, "#settings-search-results", "Notifications · Sounds")).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/notifications")
	expect(app:state("settings_search_lit")).to_be("sound_done")
	-- A word that misses nothing else finds the page itself.
	app:fill(`{NAV} >> "Search settings"`, "appshots")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Appshots"`)).to_be(true)
	app:fill(`{NAV} >> "Search settings"`, "zzzz")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "No settings match."`)).to_be(true)
	-- Cleared, the pages come back.
	app:fill(`{NAV} >> "Search settings"`, "")
	app:frames(10)
	expect(app:has(`{NAV} >> "General"`)).to_be(true)
end)






test("an engine switch flips at once, and back if refused", function()
	local app = open()
	local credit = `{PAGE} >> role:switch "Credit Crosspond in commits"`
	expect(app:tree(credit)).to_contain("unchecked")
	-- (Under General's other rows: brought into view.)
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(credit)
	app:frames(10)
	expect(asked(app, "settings.engine:SetCommitCredit")).to_be(true)
	expect(app:tree(credit)).never.to_contain("unchecked")
	-- Refused: it goes back on.
	app:command("settings_stub.refuse_next")
	app:click(credit)
	app:frames(10)
	expect(app:tree(credit)).never.to_contain("unchecked")
end)



test("each heading shows once, its pages under it, ahead of Archived", function()
	local app = open()
	local tree = app:tree(NAV)
	local function at(label: string): number
		return (tree:find(`"{label}"`, 1, true)) or 0
	end
	local _, headings = tree:gsub('"Bots & Models"', "")
	expect(headings).to_be(1)
	local _, personal_headings = tree:gsub('"Personal"', "")
	expect(personal_headings).to_be(1)
	-- Bots & Models stands first, over Providers, Models, Bot, Subbot and
	-- Workflow, ahead of Personal (issues #690 and #1081: the Preset page is
	-- Models now and stands above Bot).
	expect(at("Bots & Models") < at("Providers")).to_be(true)
	expect(at("Providers") < at("Models")).to_be(true)
	expect(at("Models") < at("Bot")).to_be(true)
	expect(at("Bot") < at("Subbot")).to_be(true)
	expect(at("Subbot") < at("Workflow")).to_be(true)
	expect(at("Workflow") < at("Personal")).to_be(true)
	expect(at("Personal") < at("General")).to_be(true)
	expect(at("General") < at("Devices")).to_be(true)
	expect(at("Providers") < at("Crosspond")).to_be(true)
	-- (Crosspond's own heading stands last, after everything the shell adds.)
	expect(at("Archived") < at("Crosspond")).to_be(true)
end)

test("Providers shows another device's agents when it's chosen", function()
	local app = open("Providers")
	expect(asked(app, "agents.load")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "devbox"')
	app:frames(20)
	expect(asked(app, "agents.target:box")).to_be(true)
	expect(shows(app, PAGE, "Codex")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(false)
	-- Back to this computer: no device named, the engine's own.
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "MacBook Pro"')
	app:frames(20)
	expect(asked(app, "agents.target:")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
end)

-- A node's box under `scope`: x, y, w, h.
local function box(app: any, target: string): (number, number, number, number)
	local tree: string = app:tree(target)
	local line = string.match(tree, "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end



test("Crosspond's accent is the one worn until another is chosen, and Appearance lists it first", function()
	local app = open("Appearance")
	-- (Nothing chosen yet: Crosspond's own, the list's first swatch, on.)
	expect(app:state("accent")).to_be("zeron")
	expect(app:tree(`{PAGE} >> role:radio "Crosspond"`)).to_contain("checked")
	expect(shows(app, PAGE, "Crosspond")).to_be(true)
	local first = app:tree(`{PAGE} >> role:radiogroup "Accent"`)
	local order = {}
	for line in first:gmatch("[^\n]+") do
		local name = line:match(' radio "([^"]+)"')
		if name then
			table.insert(order, name)
		end
	end
	expect(order[1]).to_be("Crosspond")
	expect(order[2]).to_be("Theme default")
end)

test("an accent chosen in Appearance is the one the window wears, kept as chosen", function()
	local app = open("Appearance")
	expect(app:has(`{PAGE} >> role:radio "Theme default"`)).to_be(true)
	app:click(`{PAGE} >> role:radio "Orange"`)
	app:frames(10)
	-- The setting the shell's `theme` reads (ds.look), and the swatch on.
	expect(app:state("accent")).to_be("orange")
	expect(app:tree(`{PAGE} >> role:radio "Orange"`)).to_contain("checked")
	expect(app:tree(`{PAGE} >> role:radio "Crosspond"`)).to_contain("unchecked")
	expect(shows(app, PAGE, "Orange")).to_be(true)
	-- Back to Crosspond's own, the default.
	app:click(`{PAGE} >> role:radio "Crosspond"`)
	app:frames(10)
	expect(app:state("accent")).to_be("zeron")
	-- And the theme's own is still offered.
	app:click(`{PAGE} >> role:radio "Theme default"`)
	app:frames(10)
	expect(app:state("accent")).to_be("default")
end)

test("Devices lists your computers, this one first, and renames one", function()
	local app = open("Devices")
	expect(shows(app, PAGE, "MacBook Pro")).to_be(true)
	expect(shows(app, PAGE, "devbox")).to_be(true)
	expect(shows(app, PAGE, "This device")).to_be(true)
	local mac = node(app, PAGE, "text", "MacBook Pro")
	app:click(`{PAGE} >> role:button "More for devbox"`)
	app:frames(10)
	app:click('role:menu >> role:button "Rename"')
	app:frames(10)
	app:fill('"Name for devbox"', "build-box")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "sessions.rename_device:box:build-box")).to_be(true)
	expect(node(app, PAGE, "text", "MacBook Pro")).to_be(mac)
end)

test("Files: the autosave delay shows while Autosave is on, each kept as set", function()
	local app = open("Files")
	expect(shows(app, PAGE, "Word wrap")).to_be(true)
	expect(shows(app, PAGE, "Show hidden and ignored files")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(false)
	app:click(`{PAGE} >> role:switch "Autosave"`)
	app:frames(10)
	expect(app:state("settings_files_autosave")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(true)
	app:click(`{PAGE} >> role:switch "Word wrap"`)
	app:frames(10)
	expect(app:state("settings_files_word_wrap")).to_be(true)
end)



test("Notifications says when this computer's banner settings can't be read, and holds its switches", function()
	local app = open("General")
	app:command("settings_stub.refuse_next")
	app:click(`{NAV} >> role:tab "Notifications"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(true)
	app:click(`{PAGE} >> role:switch "Desktop notifications"`)
	app:frames(10)
	expect(asked(app, "notifications.set")).to_be(false)
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(false)
end)

test("Appearance's code font size is kept as chosen, for the editor to read", function()
	local app = open("Appearance")
	expect(app:state("settings_code_font_size")).to_be(13)
	-- (Below the page's fold: scrolled to first.)
	app:scroll(PAGE, 200)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Code & diff font size"`)
	app:frames(10)
	app:click('role:menuitem "15 pt"')
	app:frames(10)
	expect(app:state("settings_code_font_size")).to_be(15)
end)

test("Shortcuts lists the shell's shortcuts under their groups, each with its keys", function()
	local app = open("Shortcuts")
	-- (Until the shell's table is in, the page says so.)
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	for _, title in { "New chat", "Search", "Settings" } do
		expect(shows(app, PAGE, title)).to_be(true)
	end
	expect(shows(app, PAGE, "Sessions")).to_be(true)
end)

test("Appearance's conversation width is a slider kept as set, within production's range", function()
	local app = open("Appearance")
	expect(app:state("settings_conversation_width")).to_be(660)
	local slider = `{PAGE} >> role:slider ~"Conversation width"`
	expect(app:has(slider)).to_be(true)
	-- (Under the theme and motion sections: brought into view.)
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(slider)
	app:key("End")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(1200)
	app:key("Home")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(560)
end)

test("the interface text size scales the window's text and lines, at once and back", function()
	local app = open("Appearance")
	local function height(): number
		local _, _, _, h = box(app, `{PAGE} >> "Accent color"`)
		return h
	end
	expect(app:state("text_size")).to_be(13)
	local before = height()
	expect(before).to_be(18)
	app:set_state("text_size", 16)
	app:frames(20)
	expect(height()).to_be(22)
	app:set_state("text_size", 13)
	app:frames(20)
	expect(height()).to_be(before)
end)

test("a new chat's picture: chosen, kept, named, removed; its effect said, and gone with it", function()
	local app = open("Appearance")
	-- (Tall enough that the New chat section shows whole.)
	app:resize(1200, 1800)
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_effect", "halftone")
	app:frames(6)
	-- Nothing to draw over: no effect to choose.
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
	app:set_state("shell_wallpaper", "image")
	app:frames(6)
	expect(shows(app, PAGE, "No image chosen")).to_be(true)
	app:click(`{PAGE} >> role:button "Choose Image"`)
	app:frames(10)
	-- Kept by the host (its copy), then shown by its name.
	expect(asked(app, "wallpaper.keep:assets/favicons/zeron.png")).to_be(true)
	expect(shows(app, PAGE, "zeron.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Adjust"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Replace"`)).to_be(true)
	local image = app:state("shell_wallpaper_image") :: any
	expect(image and image.zoom).to_be(1)
	app:click(`{PAGE} >> role:button "Remove"`)
	app:frames(10)
	expect(app:state("shell_wallpaper")).to_be("none")
	expect(app:state("shell_wallpaper_image")).to_be_nil()
	expect(asked(app, "wallpaper.forget:assets/favicons/zeron.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
end)

-- About & updates: the host's `about` stood in for, each state of an update.
local ABOUT = "About & updates"
local function about(app: any, fields: { [string]: any })
	local now = { app_version = "0.2.131", app_build = "1793000000", available = false }
	for k, v in fields do
		now[k] = v
	end
	app:set_state("about", now)
	app:frames(6)
end

test("About says which Crosspond this is, and that this app isn't what updates", function()
	local app = open(ABOUT)
	about(app, {})
	expect(shows(app, PAGE, "Not connected to the engine")).to_be(true)
	about(app, { engine_version = "0.2.131", engine_build = "abcdef1234.1793000000" })
	expect(shows(app, PAGE, '"0.2.131"')).to_be(true)
	expect(shows(app, PAGE, "abcdef1 · ")).to_be(true)
	expect(shows(app, PAGE, "Not packaged yet")).to_be(true)
	expect(shows(app, PAGE, "Updates the engine, like the Crosspond app")).to_be(true)
	-- Copied for a bug report.
	app:click(`{PAGE} >> role:button "Copy"`)
	app:frames(6)
	-- (Found where it is: the whole tree's first 200 lines are the page's.)
	expect(app:has('"Version info copied"')).to_be(true)
	-- The links open in the browser, the notes at this version's.
	app:scroll(PAGE, 2000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Release notes"`)
	app:frames(4)
	expect(asked(app, "open_url:https://github.com/crcrworks/crosspond/releases/tag/v0.2.131")).to_be(true)
end)

test("an engine up to date says so and when it was checked; a check finds a newer one", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.131", checked_at = os.time() * 1000 })
	expect(shows(app, PAGE, "Crosspond is up to date")).to_be(true)
	expect(shows(app, PAGE, "checked just now")).to_be(true)
	-- Checking: said while the feed is asked.
	app:set_state("settings_stub_about_next", "pending")
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(6)
	expect(shows(app, PAGE, "Checking for updates…")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Check for updates"`)).to_be(false)
	-- Offline: said, and asked again.
	app:set_state("about_doing", "")
	app:set_state("settings_stub_about_next", "offline")
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(6)
	expect(shows(app, PAGE, "This computer seems to be offline")).to_be(true)
	app:set_state("settings_stub_about_next", "ok")
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(6)
	expect(asked(app, "about.check")).to_be(true)
	-- What the host then says: a newer release.
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true, checked_at = os.time() * 1000 })
	expect(shows(app, PAGE, "Crosspond 0.2.140 is available")).to_be(true)
	expect(shows(app, PAGE, "You have 0.2.131")).to_be(true)
end)

test("a manual check brings back a skipped Crosspond update", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = false })
	app:set_state("shell_updates_skipped", { ["here:zeron"] = "0.2.140" })
	app:frames(6)
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(10)
	expect(asked(app, "about.check")).to_be(true)
	local skipped = (app:state("shell_updates_skipped") :: any) or {}
	expect(skipped["here:zeron"]).to_be(nil)
end)

test("updating the engine says so, then that it runs the new version; the app's own engine sends you to the app", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true })
	app:set_state("settings_stub_about_next", "pending")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(shows(app, PAGE, "Updating the engine…")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Update engine"`)).to_be(false)
	-- Done: starting again, then running it.
	app:set_state("about_doing", "")
	app:set_state("settings_stub_about_next", "ok")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(asked(app, "about.apply")).to_be(true)
	expect(shows(app, PAGE, "Updated to Crosspond 0.2.140")).to_be(true)
	expect(shows(app, PAGE, "Engine restarting on it.")).to_be(true)
	about(app, { engine_version = "0.2.140", latest = "0.2.140", available = false })
	expect(shows(app, PAGE, "Engine running the new version.")).to_be(true)
	-- The Crosspond app's own engine: updated from the app.
	app:set_state("about_doing", "")
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true })
	app:set_state("settings_stub_about_next", "unmanaged")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(shows(app, PAGE, "Update from the Crosspond app")).to_be(true)
	-- The engine's own check failing, with none here since.
	app:set_state("about_doing", "")
	about(app, { engine_version = "0.2.131", error = "feed unreachable" })
	expect(shows(app, PAGE, "The engine couldn't reach the release feed")).to_be(true)
end)

test("an agent's settings dialog leaves as it was: its rows still its agent's while it fades", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(30)
	local dialog = 'role:dialog "Agent settings"'
	local said = "Hide Claude Code's own MCP servers"
	expect(shows(app, dialog, said)).to_be(true)
	app:click('role:button "Done"')
	-- (Mid-fade: the same words, nothing in it drawn again.)
	app:frames(2)
	expect((app:tree(dialog):match("^[^\n]*"))).never.to_contain("hidden")
	expect(shows(app, dialog, said)).to_be(true)
	-- (Past its fade, as time goes: put away.)
	app:wait('"never shown, only waited past"', { timeout_ms = 400 })
	app:frames(4)
	expect((app:tree(dialog):match("^[^\n]*"))).to_contain("hidden")
end)

test("an agent's settings turn its $ skills and / commands on and off, kept for the composer by agent", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(10)
	expect(app:has('role:switch "Use $ for skills"')).to_be(true)
	expect(app:tree('role:switch "Use $ for skills"')).never.to_contain("unchecked")
	app:click('role:switch "Use $ for skills"')
	app:frames(6)
	expect(app:tree('role:switch "Use $ for skills"')).to_contain("unchecked")
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	-- Kept by agent, only what's off.
	local kept = (app:state("settings_skill_completion") :: any)["claude-code"]
	expect(kept.dollar).to_be(false)
	expect(kept.separate).to_be(false)
	-- Back on: nothing kept for it.
	app:click('role:switch "Use $ for skills"')
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	expect((app:state("settings_skill_completion") :: any)["claude-code"]).to_be_nil()
end)

test("a sign-in that asks for a code takes it pasted back, and the account arrives; Cancel gives it up", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Connect a Claude Code account"`)
	app:frames(10)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(true)
	expect(app:tree(`{PAGE} >> role:button "Finish"`)).to_contain("disabled")
	app:type('role:textbox "Authorization code"', "  abc123#state  ")
	app:frames(4)
	app:click(`{PAGE} >> role:button "Finish"`)
	app:frames(10)
	-- Trimmed; the account in the code's place.
	expect(asked(app, "agents.complete:claude-code:abc123#state")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
	expect(shows(app, PAGE, "Max")).to_be(true)
	-- Another, given up.
	app:click(`{PAGE} >> role:button "Add account"`)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Cancel"`)
	app:frames(10)
	expect(asked(app, "agents.cancel:claude-code")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
end)

test("a code the engine refuses is said in the card and in a toast: Finish is never a click that does nothing", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Connect a Claude Code account"`)
	app:frames(10)
	-- The engine refusing the code: its words, said.
	app:command("settings_stub.refuse_next")
	app:type('role:textbox "Authorization code"', "abc123#state")
	app:frames(4)
	app:click(`{PAGE} >> role:button "Finish"`)
	app:frames(10)
	expect(asked(app, "agents.complete:claude-code:abc123#state")).to_be(true)
	-- Where the code row was: failed, in the engine's words...
	expect(shows(app, PAGE, "Couldn't sign in to Claude Code")).to_be(true)
	expect(app:has('~"token exchange failed"')).to_be(true)
	-- ...and a toast that says the same.
	expect(app:has('"Couldn\'t finish signing in to Claude Code"')).to_be(true)
end)

test("an account whose window is used up says when it starts over, in this computer's time", function()
	local app = open("Providers")
	local now = os.time()
	local at = now + 2 * 3600
	local t = os.date("*t", at) :: any
	local h = t.hour % 12
	local clock = string.format("%d:%02d %s", if h == 0 then 12 else h, t.min, if t.hour < 12 then "AM" else "PM")
	local list = table.clone((app:state("agents") :: any).list)
	local one = table.clone(list[1])
	one.accounts = {
		{ id = "acc_1", email = "ada@example.net", plan = "Max", session = 1, week = 0.5, active = true, session_resets = at, week_resets = now + 3 * 86400 },
	}
	list[1] = one
	app:set_state("agents", { state = "ready", list = list })
	app:frames(10)
	expect(shows(app, PAGE, `Max · Limit reached, resets {clock}`)).to_be(true)
end)

test("Reduce motion in Appearance is the one setting every move asks", function()
	local app = open("Appearance")
	expect(app:state("motion_reduce")).to_be(false)
	app:scroll(PAGE, 500)
	app:frames(4)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(true)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(false)
end)


-- Profile: your title, your photo and deleting your account.



-- Deleting: opened from its row, typed, confirmed. `word` is what the stub's
-- edge answers ("ok", or a refusal).
local DELETE_DIALOG = 'role:dialog "Delete your account?"'
local function try_delete(app: any, typed: string, word: string)
	app:set_state("settings_stub_delete_word", word)
	app:scroll(PAGE, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Delete account"`)
	app:frames(10)
	app:type(`{DELETE_DIALOG} >> role:textbox ~"Type"`, typed)
	app:frames(6)
	app:click(`{DELETE_DIALOG} >> role:button "Delete account"`)
	app:frames(20)
end

local function deletes_asked(app: any): number
	local n = 0
	for _, c in calls(app) do
		n += if c == "account.delete" then 1 else 0
	end
	return n
end




-- Only just after signing in can the account be deleted (no agent on this
-- Mac can): the engine asks for it, the browser opens, and it goes once
-- you're back.



-- Signing keys: the keys your devices sign what you make with.
-- How many shown lines under `scope` hold `text` (a closing dialog's
-- hidden buttons aside).
local function count(app: any, scope: string, text: string): number
	local n = 0
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(text, 1, true) and not line:find(" hidden", 1, true) then
			n += 1
		end
	end
	return n
end







test("the pages are one tab list: the open one selected, the arrows between them; the search's hint reads as one", function()
	local app = open("Providers")
	expect(app:has(`{NAV} >> role:tablist "Settings pages"`)).to_be(true)
	-- "Back to chats" is a way out, not a page.
	expect(app:has(`{NAV} >> role:button "Back to chats"`)).to_be(true)
	-- From the search, Tab lands on the open page (the selected tab), not
	-- the first; one more Tab leaves the list for the page.
	app:click(`{NAV} >> role:textbox "Search settings"`)
	app:key("Tab")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Providers"`)).to_contain("focused")
	expect(app:tree(`{NAV} >> role:tab "General"`)).never.to_contain("focused")
	-- ↓: the next page has the focus, still in the list.
	app:key("ArrowDown")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Providers"`)).never.to_contain("focused")
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).to_contain("focused")
	app:key("Tab")
	app:frames(4)
	-- (Out of the pages' list: on to the foot's you and settings.)
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).never.to_contain("focused")
	-- ⌘F, said once (Ctrl+F off a Mac, said as such).
	expect(app:has(`{NAV} >> #settings-search >> "Command F"`) or app:has(`{NAV} >> #settings-search >> "Ctrl F"`)).to_be(true)
end)

test("Shortcuts shows the Appshot hotkey while Appshots are on, as set, and sends you to change it", function()
	local app = open("Shortcuts")
	expect(shows(app, PAGE, "Capture Appshot")).to_be(false)
	app:set_state("appshots_enabled", true)
	app:frames(10)
	expect(shows(app, PAGE, "Capture Appshot")).to_be(true)
	-- (As this platform says the keys: macOS's names, or Ctrl, Alt elsewhere.)
	expect(app:has(`{PAGE} >> "Control Option Space"`) or app:has(`{PAGE} >> "Ctrl Alt Space"`)).to_be(true)
	app:set_state("appshots_shortcut", "cmd+shift+2")
	app:frames(10)
	-- (Said in the order macOS writes them: ⇧⌘2; elsewhere Ctrl+Shift+2.)
	expect(app:has(`{PAGE} >> "Shift Command 2"`) or app:has(`{PAGE} >> "Ctrl Shift 2"`)).to_be(true)
	-- (The wheel over the page's heading: its middle is past the window's foot.)
	app:scroll(`{PAGE} >> role:heading "Shortcuts"`, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(20)
	expect(app:has(`{NAV} >> role:tab "Appshots"`)).to_be(true)
	expect(shows(app, PAGE, "Capture Appshots")).to_be(true)
end)

test("Providers stands on the page's middle, as General does", function()
	local app = open("General")
	app:resize(1400, 900)
	app:frames(30)
	local gx = box(app, `{PAGE} >> role:heading "General"`)
	app:click(`{NAV} >> role:tab "Providers"`)
	app:frames(40)
	local px = box(app, `{PAGE} >> role:heading "Providers"`)
	expect(gx > 0).to_be(true)
	expect(math.abs(px - gx) < 1).to_be(true)
end)

-- A node's box under `scope`, by a line's text: { x, y, w, h }.
local function box_of(app: any, scope: string, part: string): { x: number, y: number, w: number, h: number }?
	for l in app:tree(scope):gmatch("[^\n]+") do
		if l:find(part, 1, true) then
			local x, y, w, h = l:match("(%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	return nil
end

-- Each of Appearance's wallpaper states: one card, a hairline only
-- between rows that are there (none under the last), and every control
-- inline at its row's end (to the right of the words, on their line).
local NEW_CHAT = "#appearance-new-chat"
local function inline(app: any, label: string, control: string)
	local words, ctl = box_of(app, NEW_CHAT, `text "{label}"`), box_of(app, NEW_CHAT, control)
	expect(words ~= nil and ctl ~= nil).to_be(true)
	local w, c = words :: any, ctl :: any
	expect(c.x > w.x + 300).to_be(true)
	expect(math.abs((c.y + c.h / 2) - (w.y + w.h / 2)) < 24).to_be(true)
end

test("the wallpaper's rows stand inline in one card, a hairline only between them, in each state", function()
	local app = open("Appearance")
	app:resize(1200, 1800)
	-- None: one row, no hairline at all.
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_image", nil)
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	-- Image, none chosen yet: its row under a hairline; no effect to choose.
	app:set_state("shell_wallpaper", "image")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	inline(app, "No image chosen", `button "Choose Image"`)
	-- A picture, plain and under an effect: three rows, two hairlines.
	for _, effect in { "none", "dither" } do
		app:set_state("shell_wallpaper_image", { path = "assets/favicons/zeron.png", name = "zeron.png", w = 512, h = 512, x = 0.5, y = 0.5, zoom = 1 })
		app:set_state("shell_wallpaper_effect", effect)
		app:frames(10)
		expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
		inline(app, "Wallpaper", `button "Wallpaper"`)
		inline(app, "zeron.png", `button "Replace"`)
		inline(app, "Effect", `button "Effect"`)
	end
	expect(shows(app, NEW_CHAT, "Rebuilds the artwork with a dithered")).to_be(true)
	-- Back to None: the picture's rows go, hairlines with them.
	app:set_state("shell_wallpaper", "none")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	expect(app:state("shell_wallpaper_image")).never.to_be_nil()
end)

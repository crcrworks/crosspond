-- Plugin Bot Dashboard widgets (issue #678, plugin opt-in): a plugin lists a
-- widget in `plugins.widgets`, which appears only in the Dashboard's add
-- palette (never in the default layout); adding it wraps it in the Dashboard's
-- card and CappedScroll with the same height controls and saved layout as the
-- built-in widgets; with the plugin off it is not drawn, not listed, and its
-- saved placement stays for when it is on again.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("plugin_surfaces_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bot_chats")
	app:command("fixture.bot_work")
	app:command("widgets")
	app:frames(30)
	app:click("#sidebar-bots-entry")
	app:frames(20)
	app:click("#bot-directory-row-umi")
	app:frames(30)
	return app
end

local function box(app: any, target: string): any
	local x, y, w, h = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x), y = tonumber(y), w = tonumber(w), h = tonumber(h) }
end

test("a plugin widget is opt-in through the add palette and keeps a capped inner scroll", function()
	local app = open()
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello")).to_be(false)
	expect(app:has(".plugin-widget.plugin-demo")).to_be(false)
	app:click("#bot-dashboard-edit")
	app:frames(30)
	app:click("#bot-dashboard-widget-add")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-palette-plugin-demo-hello")).to_be(true)
	expect(app:has('#bot-dashboard-widget-palette-plugin-demo-hello >> ~"Hello widget"')).to_be(true)
	expect(app:has('#bot-dashboard-widget-palette-plugin-demo-hello >> ~"A demo widget"')).to_be(true)
	app:click("#bot-dashboard-widget-add-plugin-demo-hello")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello")).to_be(true)
	expect(app:has("#bot-dashboard-plugin-demo-hello-card")).to_be(true)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello-scroll")).to_be(true)
	expect(app:has(".plugin-widget.plugin-demo")).to_be(true)
	local capped = box(app, "#bot-dashboard-widget-plugin-demo-hello-scroll")
	expect(capped.h <= 161).to_be(true)
	-- Its height cap is editable like a built-in widget's.
	app:click("#bot-dashboard-widget-add")
	app:frames(20)
	app:scroll("#bot-dashboard-body", 2000)
	app:frames(20)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello-height-taller")).to_be(true)
	app:click("#bot-dashboard-widget-plugin-demo-hello-height-taller")
	app:frames(30)
	app:click("#bot-dashboard-widget-plugin-demo-hello-height-taller")
	app:frames(30)
	local taller = box(app, "#bot-dashboard-widget-plugin-demo-hello-scroll")
	expect(taller.h > capped.h + 20).to_be(true)
	app:click("#bot-dashboard-widget-done")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello-height-taller")).to_be(false)
	-- The next launch reads the saved plugin widget and its height back.
	local again = open()
	expect(again:has("#bot-dashboard-widget-plugin-demo-hello")).to_be(true)
	local saved = box(again, "#bot-dashboard-widget-plugin-demo-hello-scroll")
	expect(math.abs(saved.h - taller.h) < 4).to_be(true)
	expect(again:error()).to_be(nil)
end)

test("a plugin widget stays out while its plugin is off, then returns to its saved place", function()
	local app = open()
	app:click("#bot-dashboard-edit")
	app:frames(30)
	app:click("#bot-dashboard-widget-add")
	app:frames(30)
	app:click("#bot-dashboard-widget-add-plugin-demo-hello")
	app:frames(30)
	app:click("#bot-dashboard-widget-done")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello")).to_be(true)
	-- Plugin off: no widget drawn, no placeholder, and not in the palette.
	app:command("widgets_empty")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello")).to_be(false)
	expect(app:has(".plugin-widget.plugin-demo")).to_be(false)
	expect(app:has("#bot-dashboard-plugin-demo-hello-card")).to_be(false)
	app:click("#bot-dashboard-edit")
	app:frames(30)
	app:click("#bot-dashboard-widget-add")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-palette-plugin-demo-hello")).to_be(false)
	app:click("#bot-dashboard-widget-done")
	app:frames(30)
	-- Plugin on again: the saved layout still had it, so it comes back.
	app:command("widgets")
	app:frames(30)
	expect(app:has("#bot-dashboard-widget-plugin-demo-hello")).to_be(true)
	expect(app:has(".plugin-widget.plugin-demo")).to_be(true)
	expect(app:error()).to_be(nil)
end)

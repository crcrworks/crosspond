-- The update card at the sidebar's foot (screens/shell/updates Card): what's
-- waiting, its version in words, its action and its skip; the top bar's button
-- stays beside it.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	return app
end

local function about(app: any, fields: { [string]: any })
	local now = { app_version = "0.2.131", app_build = "1793000000", engine_version = "0.2.131", available = false }
	for k, v in fields do
		now[k] = v
	end
	app:set_state("about", now)
	app:frames(10)
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, name: string): number
	local n = 0
	for _, c in calls(app) do
		if c == name then
			n += 1
		end
	end
	return n
end

local function top(app: any, scope: string): number
	local line: string = (app:tree(scope):match("[^\n]+")) or ""
	return tonumber(line:match(" %-?%d+,(%-?%d+) ")) or 0
end

local function metrics(app: any, target: string): { x: number, y: number, w: number, h: number }
	local line = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = string.match(line, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
	return { x = tonumber(x) or 0, y = tonumber(y) or 0, w = tonumber(w) or 0, h = tonumber(h) or 0 }
end

local function text_metrics(tree: string, words: string): { x: number, y: number, w: number, h: number }
	for line in string.gmatch(tree, "[^\n]+") do
		if string.find(line, `text "{words}`, 1, true) then
			local x, y, w, h = string.match(line, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
			return { x = tonumber(x) or 0, y = tonumber(y) or 0, w = tonumber(w) or 0, h = tonumber(h) or 0 }
		end
	end
	return { x = 0, y = 0, w = 0, h = 0 }
end

local function row(id: string, name: string, harness: string): any
	return {
		id = `here:{id}`,
		device = "here",
		device_name = "here",
		here = true,
		connected = true,
		kind = "agent",
		harness = harness,
		name = name,
		mark = "claude",
		phase = "available",
		installed = "1.0",
		latest = "1.1",
		action = "update",
		active = false,
	}
end

test("an available update shows a version card at the bottom of the sidebar", function()
	local app = open()
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.140", available = true, flow = "idle" })
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card >> "Crosspond"`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card >> "0.2.131 → 0.2.140"`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card >> role:button "Update · Crosspond"`)).to_be(true)
	-- The top bar's button stays.
	expect(app:has("#updates-button")).to_be(true)
	-- It stands below the chat list and above the foot's machine row.
	expect(top(app, `{SIDE} >> #updates-card`) > top(app, `{SIDE} >> role:button "Fix the build"`)).to_be(true)
	expect(top(app, `{SIDE} >> #updates-card`) < top(app, `{SIDE} >> #sidebar-foot`)).to_be(true)
end)

test("the card's Update and Restart run the existing update action", function()
	local app = open()
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.140", available = true, flow = "idle" })
	app:click(`{SIDE} >> #updates-card >> role:button "Update · Crosspond"`)
	app:frames(10)
	expect(asked(app, "about.apply")).to_be(1)
	about(app, {
		self_updating = true,
		app_version = "0.2.131",
		engine_version = "0.2.131",
		latest = "0.2.140",
		flow = "ready",
		flow_version = "0.2.140",
		available = true,
	})
	expect(app:has(`{SIDE} >> #updates-card >> role:button "Restart · Crosspond"`)).to_be(true)
	app:click(`{SIDE} >> #updates-card >> role:button "Restart · Crosspond"`)
	app:frames(10)
	expect(asked(app, "about.apply")).to_be(2)
end)

test("dismissing the card skips it until a newer version, and Undo brings it back", function()
	local app = open()
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.140", available = true, flow = "idle" })
	app:click(`{SIDE} >> #updates-card >> role:button "Skip"`)
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	expect((app:state("shell_updates_skipped") :: any)["here:zeron"]).to_be("0.2.140")
	-- Undo from the toast.
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(true)
	-- Skipped again, the same version stays hidden; a newer one shows.
	app:click(`{SIDE} >> #updates-card >> role:button "Skip"`)
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.140", available = true, flow = "idle" })
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.141", available = true, flow = "idle" })
	expect(app:has(`{SIDE} >> #updates-card >> "0.2.131 → 0.2.141"`)).to_be(true)
end)

test("an update under way can't be dismissed", function()
	local app = open()
	about(app, {
		self_updating = true,
		app_version = "0.2.131",
		latest = "0.2.140",
		flow = "downloading",
		flow_version = "0.2.140",
		available = true,
	})
	expect(app:has(`{SIDE} >> #updates-card >> "Downloading…"`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card-dismiss`)).to_be(false)
end)

local function zeron(device: string): any
	return {
		id = `{device}:zeron`,
		device = device,
		device_name = device,
		here = false,
		connected = true,
		kind = "zeron",
		phase = "available",
		installed = "0.170.0",
		latest = "0.179.0",
		action = "update",
		active = false,
	}
end

local function failed_zeron(device: string, installed: string, latest: string, message: string): any
	local r = zeron(device)
	r.phase = "failed"
	r.installed = installed
	r.latest = latest
	r.message = message
	r.action = "retry"
	return r
end

test("an already-current Crosspond failure makes no card and offers no retry", function()
	local app = open()
	app:set_state("updates", {
		rows = { failed_zeron("box-a", "0.3.32", "0.3.32", "already up to date (0.3.32)") },
	})
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	expect(app:has('role:button "Retry update · Crosspond"')).to_be(false)
	expect(app:has("#updates-button")).to_be(false)
end)

test("dismissing the card skips only real failures, never an already-current one", function()
	local app = open()
	app:set_state("updates", {
		rows = {
			failed_zeron("box-a", "0.3.32", "0.3.32", "already up to date (0.3.32)"),
			failed_zeron("box-b", "0.3.32", "0.3.33", "The new version crashed"),
		},
	})
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card >> "already up to date (0.3.32)"`)).to_be(false)
	expect(app:has(`{SIDE} >> #updates-card >> "The new version crashed"`)).to_be(true)
	app:click(`{SIDE} >> #updates-card-dismiss`)
	app:frames(10)
	local skipped = app:state("shell_updates_skipped") :: any
	expect(skipped["box-a:zeron"]).to_be(nil)
	expect(skipped["box-b:zeron"]).to_be("0.3.33")
	expect(app:has('"Skipped 1 update"')).to_be(true)
end)

test("agents alone make no card, though the top bar still counts them", function()
	local app = open()
	app:set_state("updates", {
		rows = {
			row("claude-code", "Claude Code", "claude-code"),
			row("codex", "Codex", "codex"),
		},
	})
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	expect(app:has("#updates-button")).to_be(true)
	expect(app:has('role:button "2 updates"')).to_be(true)
end)

test("the card counts and shows Crosspond alone, not the agents beside it", function()
	local app = open()
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.140", available = true, flow = "idle" })
	app:set_state("updates", {
		rows = {
			row("claude-code", "Claude Code", "claude-code"),
			row("codex", "Codex", "codex"),
		},
	})
	app:frames(10)
	-- One Crosspond update, though three things wait in all.
	expect(app:has(`{SIDE} >> #updates-card >> "Crosspond"`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card >> "0.2.131 → 0.2.140"`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card >> "3 updates"`)).to_be(false)
	expect(app:has(`{SIDE} >> #updates-card >> "Claude Code"`)).to_be(false)
	-- Nothing to run together: no Update all for a lone Crosspond.
	expect(app:has(`{SIDE} >> #updates-card-update-all`)).to_be(false)
	-- The top bar's list still holds them all.
	expect(app:has('role:button "3 updates"')).to_be(true)
end)

test("dismissing the card skips Crosspond alone, not the agents beside it", function()
	local app = open()
	about(app, { self_updating = false, engine_version = "0.2.131", latest = "0.2.140", available = true, flow = "idle" })
	app:set_state("updates", { rows = { row("claude-code", "Claude Code", "claude-code") } })
	app:frames(10)
	app:click(`{SIDE} >> #updates-card >> role:button "Skip"`)
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	local skipped = app:state("shell_updates_skipped") :: any
	expect(skipped["here:zeron"]).to_be("0.2.140")
	expect(skipped["here:claude-code"]).to_be(nil)
	-- The agent is still waiting in the top bar's list.
	expect(app:has("#updates-button")).to_be(true)
end)

test("several Crosspond updates make an Update all card that still asks first, agents left out", function()
	local app = open()
	app:set_state("updates", {
		rows = {
			zeron("box-a"),
			zeron("box-b"),
			row("claude-code", "Claude Code", "claude-code"),
			row("codex", "Codex", "codex"),
		},
	})
	app:frames(10)
	expect(app:has(`{SIDE} >> #updates-card >> "2 updates"`)).to_be(true)
	expect(app:has(`{SIDE} >> #updates-card >> "0.170.0 → 0.179.0"`)).to_be(true)
	app:click(`{SIDE} >> #updates-card-update-all`)
	app:frames(20)
	expect(app:has("#updates-review")).to_be(true)
	expect(app:has('"Update all?"')).to_be(true)
	expect(app:has('"2 updates across 2 devices"')).to_be(true)
	-- The review is the card's: Crosspond on both devices, no agents.
	expect(app:has('#updates-review >> "Claude Code"')).to_be(false)
	expect(app:has('#updates-review >> "Codex"')).to_be(false)
	-- Confirm runs Crosspond's updates alone, never the agents'.
	app:click('role:dialog "Update all?" >> role:button "Update all"')
	app:frames(10)
	expect(asked(app, "updates.apply_zeron")).to_be(2)
	expect(asked(app, "updates.run")).to_be(0)
end)

test("the card's Update all review skips Crosspond alone, not the agents beside it", function()
	local app = open()
	app:set_state("updates", {
		rows = {
			zeron("box-a"),
			zeron("box-b"),
			row("claude-code", "Claude Code", "claude-code"),
		},
	})
	app:frames(10)
	app:click(`{SIDE} >> #updates-card-update-all`)
	app:frames(20)
	app:click('role:dialog "Update all?" >> role:button "Skip all"')
	app:wait('"never shown, only waited past"', { timeout_ms = 200 })
	app:frames(10)
	local skipped = app:state("shell_updates_skipped") :: any
	expect(skipped["box-a:zeron"]).to_be("0.179.0")
	expect(skipped["box-b:zeron"]).to_be("0.179.0")
	expect(skipped["here:claude-code"]).to_be(nil)
	expect(app:has(`{SIDE} >> #updates-card`)).to_be(false)
	-- The agent is still waiting in the top bar's list.
	expect(app:has("#updates-button")).to_be(true)
end)

test("a long failed message wraps in full in the sidebar card, above its action", function()
	local app = open()
	about(app, {
		app_version = "0.3.27",
		self_updating = true,
		engine_version = "0.3.27",
		latest = "0.3.28",
		available = true,
		flow = "failed",
		flow_version = "0.3.28",
		flow_error = 'staged binary reported "Crosspond 0.3.28" (exit exit status: 0), expected "zeron 0.3.28"',
	})
	local card_box = metrics(app, `{SIDE} >> #updates-card`)
	local action_box = metrics(app, `{SIDE} >> #updates-card-action-here:zeron`)
	local text = text_metrics(app:tree(`{SIDE} >> #updates-card`), "staged binary reported")
	-- Wrapped inside the card in more than one line, and the action sits below
	-- it: nothing is clipped and nothing overlaps.
	expect(text.w <= card_box.w).to_be(true)
	expect(text.h > 20).to_be(true)
	expect(text.y + text.h <= action_box.y).to_be(true)
	expect(action_box.y + action_box.h <= card_box.y + card_box.h).to_be(true)
end)

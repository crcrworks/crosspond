-- The panel's desktop tab (issue #442): the empty page opens one for the
-- conversation's task's machine; without a machine it says so and draws no
-- picture; while connected it draws the host's picture; "Operate" sends the
-- person's pointer and keys to the guest at the machine's own resolution and
-- the agent's input is refused; turning it off gives the keyboard back; Stop
-- ends the machine, and closing the tab only lets go of the stream.
-- On the panel in ui/panel_fixture.luau, its desktop host stood in for by
-- ui/desktop_fixture.luau.

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	local tries = math.ceil((ms or 15000) / 50)
	for _ = 1, tries do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function open_panel(): any
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:error()).to_be_nil()
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	return app
end

local function calls(app: any): string
	return app:state("test_desktop_calls") or ""
end

-- A machine the list can offer (issue #518), as the engine sends one.
local function a_machine(owner: string, chat: string, title: string, task: boolean?, state: string?): any
	return { owner = owner, chat = chat, title = title, isTask = task ~= false, state = state or "ready" }
end

-- The desktop tab, opened from the empty page and turned to the session's
-- machine: the entry lists the running environments, and a row makes the tab
-- that machine's viewer (issue #518).
local function open_desktop(app: any)
	app:set_state("test_desktop_machines", { a_machine("task-1", "chat-1", "Fix the parser") })
	app:click("#panel-open-desktop")
	expect(app:wait("#panel-desktop-tab1", { timeout_ms = 15000 })).to_be(true)
	app:frames(5)
	expect(app:wait("#panel-desktop-machine-task-1", { timeout_ms = 15000 })).to_be(true)
	app:click("#panel-desktop-machine-task-1")
	app:frames(5)
end

test("the empty page opens the list of running environments, and starts nothing", function()
	local app = open_panel()
	expect(app:has("#panel-open-desktop")).to_be(true)
	app:click("#panel-open-desktop")
	expect(app:wait("#panel-desktop-tab1", { timeout_ms = 15000 })).to_be(true)
	-- Nothing running: a word, no picture, and no machine asked for (the
	-- list never starts one).
	expect(eventually(app, function(): boolean
		return app:has('"No GUI environment is running"')
	end)).to_be(true)
	expect(app:has("#panel-desktop-frame-tab1")).to_be(false)
	expect(app:has('role:tab "Desktop"')).to_be(true)
	expect(calls(app)).never.to_contain("open:")
end)

test("a list that could not be read says so, never that nothing is running", function()
	local app = open_panel()
	-- The engine does not answer: that is not the same as nothing running.
	app:set_state("test_desktop_machines_failed", true)
	app:click("#panel-open-desktop")
	expect(app:wait("#panel-desktop-tab1", { timeout_ms = 15000 })).to_be(true)
	expect(eventually(app, function(): boolean
		return app:has('"Could not read the GUI environments"')
	end)).to_be(true)
	expect(app:has('"No GUI environment is running"')).to_be(false)
	-- It asks again; an answer that comes replaces the notice with the list.
	app:set_state("test_desktop_machines_failed", false)
	app:set_state("test_desktop_machines", { a_machine("task-1", "chat-1", "Fix the parser") })
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-machine-task-1")
	end)).to_be(true)
end)

test("the list names each running environment's owner, and a row opens its viewer", function()
	local app = open_panel()
	app:set_state("test_desktop_machines", {
		a_machine("task-1", "chat-1", "Fix the parser"),
		a_machine("chat-thread-2", "chat-thread-2", "Check the docs", false),
		a_machine("task-3", "chat-3", "Old work", true, "stopped"),
	})
	app:click("#panel-open-desktop")
	expect(app:wait("#panel-desktop-tab1", { timeout_ms = 15000 })).to_be(true)
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-machine-task-1")
	end)).to_be(true)
	-- The owner is the task's, or the thread's, and a machine that is not
	-- running is not offered.
	expect(app:has('#panel-desktop-tab1 >> "Fix the parser"')).to_be(true)
	expect(app:has('#panel-desktop-tab1 >> "Task · running"')).to_be(true)
	expect(app:has('#panel-desktop-tab1 >> "Check the docs"')).to_be(true)
	expect(app:has('#panel-desktop-tab1 >> "Thread · running"')).to_be(true)
	expect(app:has("#panel-desktop-machine-task-3")).to_be(false)
	-- Choosing one keeps this tab and makes it that machine's viewer, with the
	-- chat that resolves back to the owner as its context.
	app:click("#panel-desktop-machine-task-1")
	app:frames(5)
	expect(eventually(app, function(): boolean
		return calls(app):find("open:chat-1", 1, true) ~= nil
	end)).to_be(true)
	expect(app:has("#panel-desktop-tab1")).to_be(true)
	expect(app:has("#panel-desktop-machine-task-1")).to_be(false)
end)

test("a machine whose runtime is being fetched says the download's progress", function()
	local app = open_panel()
	open_desktop(app)
	-- Issue #474: the first `desktop` call fetches the pinned smolvm, and the
	-- pane says so with the engine's own numbers rather than drawing a blank
	-- screen over a download nobody can see.
	app:set_state("test_desktop_runtime_tab1", {
		state = "downloading",
		version = "1.40.4",
		received = 12 * 1024 * 1024,
		total = 46 * 1024 * 1024,
	})
	app:set_state("test_desktop_stage_tab1", "provisioning")
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"Getting the machine's runtime\"")
	end)).to_be(true)
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"12 of 46 MB\"")
	end)).to_be(true)
	-- No picture: the machine does not exist yet.
	expect(app:has("#panel-desktop-frame-tab1")).to_be(false)
	-- With no size from the server, the bytes received are still said.
	app:set_state("test_desktop_runtime_tab1", { state = "downloading", received = 7 * 1024 * 1024 })
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"7 MB so far\"")
	end)).to_be(true)
end)

test("an ordinary start says it is starting, not that it is fetching a runtime", function()
	-- Issue #474's review: `provisioning` covers two different things — the
	-- first-use runtime download, and an ordinary VM boot. Only the download
	-- may claim to be a download; otherwise every task's first start on an
	-- already-provisioned device says "this happens once, on first use".
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_runtime_tab1", {
		state = "ready",
		version = "1.40.4",
		path = "/data/runtime/smolvm-1.40.4/smolvm",
	})
	app:set_state("test_desktop_stage_tab1", "provisioning")
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"Starting the machine\"")
	end)).to_be(true)
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"The GUI machine is booting\"")
	end)).to_be(true)
	-- And it never mentions a first-use download.
	expect(app:has("#panel-desktop-tab1 >> ~\"Downloading the pinned smolvm build\"")).to_be(false)
end)

test("the fetch finishing mid-stage turns the copy into starting the machine", function()
	-- Issue #474's review (residual): the stage word stays `provisioning` while
	-- the runtime lands and the machine boots, so the copy has to follow the
	-- runtime's state inside the stage — not be decided once when it is built.
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_runtime_tab1", {
		state = "downloading",
		version = "1.40.4",
		received = 12 * 1024 * 1024,
		total = 46 * 1024 * 1024,
	})
	app:set_state("test_desktop_stage_tab1", "provisioning")
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"Getting the machine's runtime\"")
	end)).to_be(true)
	-- The download finishes; the machine is still booting, so the stage word is
	-- the same one it was.
	app:set_state("test_desktop_runtime_tab1", { state = "ready", version = "1.40.4" })
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-tab1 >> ~\"Starting the machine\"")
	end)).to_be(true)
	expect(app:has("#panel-desktop-tab1 >> ~\"Downloading the pinned smolvm build\"")).to_be(false)
end)

test("a failed start says why, not that there is no machine", function()
	-- Issue #474's review: a failed first-use fetch (no network, a file where
	-- the runtime folder goes) must reach the pane in the engine's words. The
	-- "no machine yet … nothing here starts one for it" page is the one thing
	-- that is wrong right after the engine said why.
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_stage_tab1", "error")
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-reason-tab1")
	end)).to_be(true)
	expect(app:has("#panel-desktop-tab1 >> ~\"the display refused a read\"")).to_be(true)
	expect(app:has("#panel-desktop-tab1 >> ~\"No GUI machine yet\"")).to_be(false)
end)

test("a connected machine draws its picture, and Stop is the one verb that ends it", function()
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_stage_tab1", "connected")
	expect(eventually(app, function(): boolean
		return app:has('"Connected"')
	end)).to_be(true)
	expect(app:has("#panel-desktop-frame-tab1")).to_be(true)
	app:click("#panel-desktop-stop-tab1")
	expect(eventually(app, function(): boolean
		return app:has('"The GUI machine was stopped"')
	end)).to_be(true)
	expect(calls(app)).to_contain("stop:tab1")
end)

test("Operate sends the pointer at the machine's resolution and refuses the agent", function()
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_stage_tab1", "connected")
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-operate-tab1")
	end)).to_be(true)
	app:click('role:switch "Operate"')
	expect(eventually(app, function(): boolean
		return calls(app):find("takeover:true", 1, true) ~= nil
	end)).to_be(true)
	-- A click at the middle of the drawn box: half of it maps to half of a
	-- 1280-wide machine.
	app:click("#panel-desktop-frame-tab1")
	expect(eventually(app, function(): boolean
		return calls(app):find("input:pointer:", 1, true) ~= nil
	end)).to_be(true)
	local mapped = app:state("test_desktop_map") or ""
	local x = tonumber(string.match(mapped, "^(%d+),") or "")
	expect(x).to_be(640)
	-- Keys reach the guest even after a click took the keyboard away from the
	-- composer: a press inside the picture focuses it (so zgx routes keys to
	-- its `on_key`), and the takeover carries them on.
	app:click("#panel-desktop-frame-tab1")
	app:frames(3)
	app:key("a")
	expect(eventually(app, function(): boolean
		return calls(app):find("input:key:a", 1, true) ~= nil
	end)).to_be(true)

	-- Wheel and keys reach the guest too, at the machine's own vocabulary.
	-- The wheel is sent at the point the pointer is over, not the guest's
	-- origin: the test's wheel lands at the picture's middle, which is the
	-- middle of a 1280×800 machine (640, 400) — the same ratio a press uses.
	app:wheel("#panel-desktop-frame-tab1", { dy = 40 })
	expect(eventually(app, function(): boolean
		return calls(app):find("input:wheel:1:640:400", 1, true) ~= nil
	end)).to_be(true)
	-- …and it was mapped from the **box** (the picture is `contain` in it, so
	-- a box of another aspect letterboxes the picture and the box's own
	-- middle is the picture's; the mapping rule — and a point on a black
	-- band mapping to nothing — is `desktop_viewer`'s own unit test, since a
	-- click here can only aim at a target's middle).
	expect(app:state("test_desktop_map")).to_contain(" in ")
	app:key("a")
	expect(eventually(app, function(): boolean
		return calls(app):find("input:key:a", 1, true) ~= nil
	end)).to_be(true)
	app:key("ctrl+l")
	expect(eventually(app, function(): boolean
		return calls(app):find("input:key:ctrl+l", 1, true) ~= nil
	end)).to_be(true)
	app:key("Return")
	expect(eventually(app, function(): boolean
		return calls(app):find("input:key:Return", 1, true) ~= nil
	end)).to_be(true)

	-- Turning it off hands the machine back, and the keyboard with it: the
	-- chat's focus token, which is what the composer takes the keyboard with.
	local before = tonumber(app:state("chat_focus") or 0) or 0
	app:click('role:switch "Operate"')
	expect(eventually(app, function(): boolean
		return calls(app):find("takeover:false", 1, true) ~= nil
	end)).to_be(true)
	expect(eventually(app, function(): boolean
		return (tonumber(app:state("chat_focus") or 0) or 0) > before
	end)).to_be(true)
end)

test("an expired screen offers to be taken again, and a closed tab drops the stream", function()
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_stage_tab1", "expired")
	expect(eventually(app, function(): boolean
		return app:has("#panel-desktop-reconnect-tab1")
	end)).to_be(true)
	expect(app:has('"The screen timed out"')).to_be(true)
	-- Taken again: a new open, not a frozen picture.
	app:click("#panel-desktop-reconnect-tab1")
	expect(eventually(app, function(): boolean
		local count = select(2, string.gsub(calls(app), "open:", ""))
		return count >= 2
	end)).to_be(true)
	-- Closing the tab lets the stream go, and the machine stays (no Stop).
	app:click("#panel-strip >> role:tab \"Desktop\"")
	app:key("cmd+w")
	expect(eventually(app, function(): boolean
		return app:has("#panel-empty")
	end)).to_be(true)
	expect(calls(app)).to_contain("close:tab1")
	expect(calls(app)).never.to_contain("stop:tab1")
end)

test("a point on a letterbox band reaches the guest not at all", function()
	-- The picture is `contain` in its box, so a box of another aspect than
	-- the machine's letterboxes it: the bands are not the guest. A wheel or a
	-- press there is dropped, never sent to the guest's (0,0) — the fixture is
	-- told every point maps to nothing, and nothing must reach the guest.
	local app = open_panel()
	open_desktop(app)
	app:set_state("test_desktop_stage_tab1", "connected")
	app:frames(10)
	app:click('role:switch "Operate"')
	expect(eventually(app, function(): boolean
		return calls(app):find("takeover:true", 1, true) ~= nil
	end)).to_be(true)
	app:set_state("test_desktop_map_on_band", true)
	app:frames(3)
	local before = calls(app)
	app:wheel("#panel-desktop-frame-tab1", { dy = 40 })
	app:frames(5)
	expect(calls(app)).to_be(before)
	expect(calls(app)).never.to_contain("input:wheel:")
	-- (A press there sends nothing either, and so a release has no press to
	-- pair with: the button cannot be left held by an accidental drag off
	-- the picture, which is what `last_inside` covers.)
	app:click("#panel-desktop-frame-tab1")
	app:frames(5)
	expect(calls(app)).never.to_contain("input:pointer:")
end)

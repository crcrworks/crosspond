-- The desktop tab's host (screens/panel/desktop_api), stood in for: a
-- machine whose stage, size and frames a test sets, whose input calls are
-- noted, and whose pixels are a made-up PNG-free `host:` picture the pane
-- draws as it would a real one.
--
-- What a test sets, by the first tab the viewer makes:
--   `M.first_stage("none" | "connecting" | "connected" | "expired" | "error" | "stopped" | "provisioning")`
--   `M.first_taken(true)`            whether the person holds the input
--   `M.first_size(w, h)`             the machine's own resolution
--   `M.first_runtime({...})`         the runtime a `provisioning` stage is
--                                    waiting for (issue #474): `{state,
--                                    received, total, version}`, as the engine's
--                                    `DesktopRuntime` answers
--   `M.first_machine(state)`         the machine the first tab's chat has,
--                                    as `desktop.machine` answers it (issue
--                                    #518): a state word (`ready`,
--                                    `provisioning`, `error`, …), or nil for
--                                    no machine at all
--   `M.machines_are({...})`          what `desktop.machines` lists (issue
--                                    #518): rows as the engine sends them
-- What a test reads (`ui.state`):
--   test_desktop_calls               "open:1,takeover:true,input:pointer:640:320,…"
--   test_desktop_map                 the last mapped point, "x,y"
--
-- The tab's stage and size are `ui.state`s, so setting one redraws the pane
-- exactly as a published frame would.

local M = {}

local said = ui.state("test_desktop_calls", "")
-- A test puts the whole picture on a letterbox band: every point maps to
-- nothing (a wheel or press there must reach the guest not at all).
local map_on_band = ui.state("test_desktop_map_on_band", false)
local mapped = ui.state("test_desktop_map", "")
-- The row `desktop.machine` answers with (issue #518): nil for no machine,
-- or a row as the engine sends it, and the list `desktop.machines` answers
-- with.
local machine_row = ui.state("test_desktop_machine_row", nil :: any)
local machine_list = ui.state("test_desktop_machines", {} :: { any })
-- Whether `desktop.machines` fails (the engine did not answer).
local machine_list_failed = ui.state("test_desktop_machines_failed", false)
-- A stage set before the tab exists (`M.first_stage`), applied as it is made.
local pending_stage: string? = nil

local function note(what: string)
	said:set(if said:peek() == "" then what else `{said:peek()},{what}`)
end

local function state_of(tab: string): any
	return {
		stage = ui.state(`test_desktop_stage_{tab}`, "none"),
		taken = ui.state(`test_desktop_taken_{tab}`, false),
		size = ui.state(`test_desktop_size_{tab}`, { width = 1280, height = 800 }),
		runtime = ui.state(`test_desktop_runtime_{tab}`, nil),
		tab = tab,
	}
end

local published: { [string]: any } = {}

-- A promise settled a beat later, as a host's is.
local function settled(value: any): any
	return {
		after = function(_self: any, done: ((any) -> ())?, _failed: ((any) -> ())?)
			ui.after(0, function()
				if done then
					done(value)
				end
			end)
		end,
	}
end

-- A promise that fails a beat later, as a host's does when the engine does
-- not answer.
local function rejected(why: string): any
	return {
		after = function(_self: any, _done: ((any) -> ())?, failed: ((any) -> ())?)
			ui.after(0, function()
				if failed then
					failed(why)
				end
			end)
		end,
	}
end

-- The first tab's slot: what a test that does not name a tab means.
function M.first_stage(stage: string)
	for _, s in pairs(published) do
		s.stage:set(stage)
	end
	if next(published) == nil then
		pending_stage = stage
	end
end

function M.first_taken(on: boolean)
	for _, s in pairs(published) do
		s.taken:set(on)
	end
end

function M.first_size(width: number, height: number)
	for _, s in pairs(published) do
		s.size:set({ width = width, height = height })
	end
end

function M.first_runtime(runtime: any)
	for _, s in pairs(published) do
		s.runtime:set(runtime)
	end
end

function M.state(tab: string): any
	local s = published[tab]
	if not s then
		s = state_of(tab)
		if pending_stage then
			s.stage:set(pending_stage)
		end
		published[tab] = s
	end
	-- What the pane reads: the tab's stage, size and takeover, followed.
	return {
		get = function(_self: any): any
			local stage = s.stage:get()
			local size = s.size:get()
			local taken = s.taken:get()
			return {
				stage = stage,
				taken = taken,
				width = size.width,
				height = size.height,
				owner = "task-test",
				-- (`:get`, not `:peek`: a runtime that moves — a download's
				-- progress — is what redraws the pane, issue #474.)
				runtime = s.runtime:get(),
				reason = if stage == "error" then "the display refused a read" else nil,
			}
		end,
		peek = function(_self: any): any
			local stage = s.stage:peek()
			local size = s.size:peek()
			return {
				stage = stage,
				taken = s.taken:peek(),
				width = size.width,
				height = size.height,
				owner = "task-test",
			}
		end,
	}
end

function M.open(tab: string, chat: string?): any
	note(`open:{chat}`)
	-- (The stage is the test's: opening a viewer says what the machine is,
	-- and a machine that does not exist keeps saying `none`.)
	return settled(nil)
end

-- The machine a chat reaches (issue #518): nil unless a test set one, so a
-- thread lane's Desktop action is absent by default.
function M.machine(_chat: string?): any
	return settled(machine_row:peek())
end

-- Every machine this device holds (issue #518): a test sets the rows, and the
-- pane filters them to the running ones.
function M.machines(): any
	if machine_list_failed:peek() == true then
		return rejected("the engine did not answer")
	end
	return settled(machine_list:peek())
end

-- Whether `desktop.machines` fails, as a read with no answer does.
function M.machines_fail(on: boolean)
	machine_list_failed:set(on)
end

-- What `desktop.machine` says the first tab's chat has: a real machine in
-- that state (`ready`, `provisioning`, `error`, …), or nil for none.
function M.first_machine(state: string?)
	if state == nil then
		machine_row:set(nil)
		return
	end
	machine_row:set({
		owner = "task-test",
		machine = "crosspond-task-test",
		isTask = true,
		state = state,
		title = "Fix the parser",
		chat = "chat-1",
	})
end

-- Exactly the row a test wants, as `desktop.machine` answers it — including
-- the engine's machine-less `provisioning` placeholder while a runtime is
-- fetched (issue #474), which names no machine and must not offer an action
-- (issue #518).
function M.first_machine_row(row: any)
	machine_row:set(row)
end

-- What `desktop.machines` lists, as the engine's rows.
function M.machines_are(rows: { any })
	machine_list:set(rows)
end

function M.close(tab: string): any
	note(`close:{tab}`)
	return settled(nil)
end

function M.status(_tab: string): any
	return settled(nil)
end

function M.takeover(tab: string, _chat: string?, on: boolean): any
	note(`takeover:{tostring(on)}`)
	local s = published[tab]
	if s then
		s.taken:set(on)
	end
	return settled(nil)
end

function M.input(_tab: string, _chat: string?, event: { [string]: any }): any
	local kind = tostring(event.kind)
	if kind == "pointer" then
		note(`input:pointer:{tostring(event.x)}:{tostring(event.y)}`)
	elseif kind == "wheel" then
		-- (The position too: a wheel at the guest's origin scrolls the wrong
		-- place, and a fixture that dropped x/y would not catch it.)
		note(`input:wheel:{tostring(event.wheel)}:{tostring(event.x)}:{tostring(event.y)}`)
	elseif kind == "key" then
		note(`input:key:{tostring(event.key)}`)
	else
		note(`input:{kind}`)
	end
	return settled(nil)
end

function M.stop(tab: string, _chat: string?): any
	note(`stop:{tab}`)
	local s = published[tab]
	if s then
		s.stage:set("stopped")
	end
	return settled(nil)
end

-- A point in the picture's box to the machine's pixels, as `contain` draws it
-- (the same rule the host's `desktop.map` has, in Luau for the test): one
-- scale both ways, the picture centred, and `nil` for a point on a band.
function M.map(x: number, y: number, box_w: number, box_h: number, guest_w: number, guest_h: number): { x: number, y: number }?
	-- (A test puts the whole picture on a band: every point maps to nothing.)
	if map_on_band:peek() == true then
		return nil
	end
	if box_w <= 0 or box_h <= 0 or guest_w <= 0 or guest_h <= 0 then
		return nil
	end
	local scale = math.min(box_w / guest_w, box_h / guest_h)
	if scale <= 0 then
		return nil
	end
	local drawn_w, drawn_h = guest_w * scale, guest_h * scale
	local left, top = (box_w - drawn_w) / 2, (box_h - drawn_h) / 2
	local gx, gy = x - left, y - top
	if gx < 0 or gy < 0 or gx > drawn_w or gy > drawn_h then
		return nil
	end
	local function axis(local_: number, guest: number): number
		return math.clamp(math.round(local_ / scale), 0, guest - 1)
	end
	local point = { x = axis(gx, guest_w), y = axis(gy, guest_h) }
	-- (What the pane passed, so a test can see it is the box — not the
	-- picture as drawn — that the contain rule measures.)
	mapped:set(`{point.x},{point.y} in {box_w}x{box_h}`)
	return point
end

-- zgx's key and its modifiers to a chord the engine's `input::keysym` knows.
function M.chord(key: string, ctrl: boolean?, alt: boolean?, shift: boolean?, meta: boolean?): string?
	local lower = string.lower(key)
	local body = if lower == "enter" or lower == "return" then "Return"
		elseif lower == "tab" then "Tab"
		elseif lower == "escape" then "Escape"
		elseif lower == "backspace" then "Backspace"
		elseif lower == "space" then "space"
		elseif #key == 1 then key
		else nil
	if not body then
		return nil
	end
	local parts = {}
	if ctrl then
		table.insert(parts, "ctrl")
	end
	if alt then
		table.insert(parts, "alt")
	end
	if shift then
		table.insert(parts, "shift")
	end
	if meta then
		table.insert(parts, "meta")
	end
	local out = table.concat(parts, "+")
	return if out == "" then body else `{out}+{body}`
end

return M

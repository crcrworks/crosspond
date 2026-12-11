-- A desktop tab's host (src/desktop_viewer.rs), behind one module so tests
-- can stand in for it (ui/desktop_fixture.luau).
--
--   api.open(tab, chat)              follow the chat's machine from this tab:
--                                     `desktop.state:<tab>` (a shared state)
--   api.close(tab)                   let go of the stream (the machine stays)
--   api.status(tab)                  that state, now (nil: no viewer yet)
--   api.machine(chat)                the machine a chat (or its task) has,
--                                     nil when none: never starts one
--   api.machines()                   every machine this device holds, each
--                                     with its owner's title and a chat to
--                                     open it with (issue #518)
--   api.takeover(tab, chat, on)      the person takes / gives back the input
--   api.input(tab, chat, event)      one pointer or key event (the machine's
--                                     own pixels: `api.map` first)
--   api.stop(tab, chat)              stop the machine (the one verb a person has)
--   api.map(x, y, box_w, box_h, guest_w, guest_h)        a point in the box's
--                                 points -> the guest's pixels, for a picture
--                                 drawn `contain` (nil on a letterbox band)
--   api.chord(key, ctrl, alt, shift, meta)              zgx's key -> a chord
--
-- `api.state(tab)` is the shared state itself, for `ui.presence` and text:
-- `{ stage, owner, taken, width?, height?, reason? }`, with `stage` one of
-- "none", "connecting", "connected", "expired", "error", "stopped", "idle".

local M = {}

function M.open(tab: string, chat: string?): any
	return ui.call("desktop.open", { tab = tab, chat = chat })
end

function M.close(tab: string): any
	return ui.call("desktop.close", { tab = tab })
end

function M.status(tab: string): any
	return ui.call("desktop.status", { tab = tab })
end

-- The machine a chat reaches (its task's, or its own), as the engine's
-- `DesktopStatus` answers it: nil when there is none, and a row whose `state`
-- is `ready` or `provisioning` while one runs. Reading it never starts one.
function M.machine(chat: string?): any
	return ui.call("desktop.machine", { chat = chat })
end

-- Every GUI machine this device holds (issue #518), each with the owning
-- task's or thread's `title` and a `chat` that resolves back to it. Reading
-- the list starts nothing.
function M.machines(): any
	return ui.call("desktop.machines", {})
end

function M.takeover(tab: string, chat: string?, on: boolean): any
	return ui.call("desktop.takeover", { tab = tab, chat = chat, on = on })
end

-- `event`: `{ kind = "pointer", x, y, buttons?, wheel? }`, `{ kind = "key",
-- key }`, `{ kind = "key_event", keysym, down }`, `{ kind = "type", text }`.
function M.input(tab: string, chat: string?, event: { [string]: any }): any
	local arg = table.clone(event)
	arg.tab, arg.chat = tab, chat
	return ui.call("desktop.input", arg)
end

function M.stop(tab: string, chat: string?): any
	return ui.call("desktop.stop", { tab = tab, chat = chat })
end

function M.map(x: number, y: number, box_w: number, box_h: number, guest_w: number, guest_h: number): { x: number, y: number }?
	local mapped: any = (ui :: any).call_sync("desktop.map", {
		x = x,
		y = y,
		boxW = box_w,
		boxH = box_h,
		guestW = guest_w,
		guestH = guest_h,
	})
	if type(mapped) == "table" then
		return mapped
	end
	return nil
end

function M.chord(key: string, ctrl: boolean?, alt: boolean?, shift: boolean?, meta: boolean?): string?
	local chord: any = (ui :: any).call_sync("desktop.chord", {
		key = key,
		ctrl = ctrl == true,
		alt = alt == true,
		shift = shift == true,
		meta = meta == true,
	})
	return if type(chord) == "string" and chord ~= "" then chord else nil
end

function M.state(tab: string): any
	return ui.shared(`desktop.state:{tab}`, nil)
end

return M

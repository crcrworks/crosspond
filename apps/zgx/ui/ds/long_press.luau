-- A press held still on a row, for touch screens (and a mouse held down):
-- after half a second it opens the row's context menu at the press. The
-- press's own box, the window's root and a row's click feed it pointer
-- moves, releases and clicks (`move`, `finish`, `clicked`), so scrolling or
-- a quick tap cancels it before the menu opens; a row calling `clicked` on
-- its click skips the click that would otherwise follow the release of a
-- long press.
--
-- `begin(x, y, fire)` starts a press, answering a token `cancel` can stop.

local M = {}

-- How long a press is held before it opens its menu (the phone's long press),
-- and how far the pointer may drift while it is held (a finger's tremor,
-- short of the drag threshold).
local HOLD_MS = 500
local SLOP = 8

local pending: { x: number, y: number, stop: () -> () }? = nil
local suppress = false

local function stop()
	if pending then
		local entry = pending
		pending = nil
		entry.stop()
	end
end

function M.begin(x: number, y: number, fire: () -> boolean?): any
	stop()
	suppress = false
	local entry: any = { x = x, y = y }
	entry.stop = ui.after(HOLD_MS, function()
		if pending ~= entry then
			return
		end
		pending = nil
		-- Only a menu that actually opened swallows the release's click.
		suppress = fire() ~= false
	end)
	pending = entry
	return entry
end

-- Cancel the press identified by `token`, if it is still waiting.
function M.cancel(token: any?)
	if token ~= nil and pending == token then
		stop()
	end
end

function M.move(x: number, y: number)
	local p = pending
	if p == nil then
		return
	end
	local dx, dy = x - p.x, y - p.y
	if dx * dx + dy * dy > SLOP * SLOP then
		stop()
	end
end

function M.finish()
	stop()
end

-- A click arrived: an ordinary tap cancels its pending press, while the
-- release after the menu already opened consumes the click once so the
-- row's tap action is skipped.
function M.clicked(): boolean
	stop()
	local held = suppress
	suppress = false
	return held
end

return M

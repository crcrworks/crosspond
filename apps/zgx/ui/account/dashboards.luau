--!strict
-- A bot's own Dashboard script (issue #425, Phase 2), as the app has it: the
-- `dashboard.luau` in the bot's home, read through the engine
-- (`GetBotDashboard`, src/dashboards.rs) and run in the visual sandbox.
--
--   dashboards.follow(bot, device?, data?)  read the bot's script — one read,
--                                    with the bot's data and the device that
--                                    holds its home — and again whenever the
--                                    stamp says it changed (a bot that
--                                    rewrote the file, a home that moved).
--                                    Never two reads for one page: the data
--                                    rides with the first, so a page is
--                                    started with it. A read never polls: the
--                                    stamp comes from the host's shared
--                                    `dashboards` record.
--   dashboards.data(bot, data)       hand a page already read its newer bot
--                                    data (the stores moved): the same page,
--                                    the same state, the newer tables — and
--                                    never a second `GetBotDashboard`, which
--                                    would ask this device for a bot whose
--                                    home is elsewhere.
--   dashboards.of(bot)               what the Dashboard draws, as plain data:
--                                    `{ state, stamp, error?, tree? }` —
--                                    `state` is "loading", "missing",
--                                    "broken" or "ready". "missing" is the
--                                    ordinary case: the default Dashboard
--                                    draws.
--   dashboards.event(bot, handler, arg)  a control's handler, then the view
--                                    rendered again.
--   dashboards.ask(bot)              what the page asked the app to do, each
--                                    `{ what, id? }`: the seam. Only
--                                    `chat`, `new-chat`, `task`, `settings`
--                                    and `home` are honoured (`dashboards.act`),
--                                    so a page can navigate and cannot spawn
--                                    a turn, write a file, or fill the
--                                    sidebar with chats.
--
-- A page is the bot's file, not a plugin: it is shown only inside that bot's
-- Dashboard, and the sandbox it runs in has no I/O and no engine beside these
-- calls.

local M = {}

export type Snapshot = {
	state: string,
	stamp: string,
	error: string?,
	tree: any?,
}

export type Ask = { what: string, id: string? }

-- The host's record of every bot's page (`ui.shared("dashboards")`). Read as
-- the newest stamp, so a rewritten script is read again.
local REVS = ui.shared("dashboards", {} :: { [string]: { stamp: string, rev: number, gen: number } })

-- What a page may be asked to do, by name: a navigation, and one chat made on
-- purpose. Anything else is refused by name (the seam, not a convention).
M.ALLOWED = {
	chat = true,
	["new-chat"] = true,
	task = true,
	settings = true,
	home = true,
}

-- Whether a page's ask is one the Dashboard honours.
function M.allowed(ask: Ask): boolean
	return M.ALLOWED[ask.what] == true
end

-- The stamp the page of `bot` was read at, from the host's record.
local function stamp_of(bot: string): string
	local now = REVS:get()[bot]
	return if now then now.stamp or "" else ""
end

-- Each bot's last ask, so a mounted-again page at the same stamp asks nothing.
local asked_at: { [string]: string } = {}

-- The bots whose read the host does not offer at all (an older host, a
-- fixture with no engine behind it): they read as `missing`, so the default
-- Dashboard draws instead of the window failing over a call it never had.
local unsupported: { [string]: boolean } = {}

-- Ask the host something, and say whether it answered at all: a host without
-- the call (an older one, a fixture's) is not an error the person should see.
local function ask(name: string, args: any): boolean
	local ok, promise = pcall(ui.call, name, args)
	if ok and promise then
		promise:after(function() end, function() end)
	end
	return ok
end

local function ask_now(name: string, args: any): any
	local ok, answer = pcall(ui.call_sync, name, args)
	return if ok then answer else nil
end

-- Read `bot`'s script once, at this stamp. `device` names the device that
-- holds the bot's home when it is not this one; the engine asks it for the
-- file, so the same bytes draw wherever the Dashboard is shown. `data` is the
-- bot's tables, read with the script: a page started from this read has them
-- from its first render.
function M.follow(bot: string?, device: string?, data: any): ()
	if bot == nil or bot == "" then
		return
	end
	local stamp = stamp_of(bot)
	local asked = asked_at[bot]
	if asked == stamp and asked ~= nil then
		return
	end
	asked_at[bot] = stamp
	-- (One read, carrying both: the page is started from it, so there is
	-- never a second read at the same stamp whose data would be ignored.)
	local args: any = { bot = bot, device = device }
	if data ~= nil then
		args.data = data
	end
	if not ask("dashboards.load", args) then
		unsupported[bot] = true
	end
end

-- The bot's newer data, handed to a page already read. `data` is plain tables
-- (the bot's profile, chats, threads, tasks, automations): read-only by
-- construction — the page reads a copy, and writing it writes nothing of the
-- stores' (`src/dashboards.rs`). Nothing is read from the engine here: the
-- script is the one already on screen, and only its tables move.
function M.data(bot: string?, data: any): ()
	if bot == nil or bot == "" then
		return
	end
	if unsupported[bot] then
		return
	end
	-- (A handler, not a redraw: the host must not hear this ask as the page
	-- pressing a control.)
	pcall(ui.invoke, "dashboards.data", { bot = bot, data = data })
end

-- What the Dashboard draws for `bot`: a snapshot, or a page that is not here
-- yet (nil, so a caller shows its loading state).
function M.of(bot: string?): Snapshot?
	if bot == nil or bot == "" then
		return nil
	end
	if unsupported[bot] then
		-- (No host call at all: as if the bot had no script.)
		return { state = "missing", stamp = "" }
	end
	local snapshot = ask_now("dashboards.get", { bot = bot })
	if type(snapshot) == "table" then
		return snapshot
	end
	return nil
end

-- The host's revisions (a page's tree changed shape, or a canvas needs its
-- next frame), watched by a Dashboard drawing it.
function M.revision(bot: string?): number
	if bot == nil then
		return -1
	end
	local now = REVS:get()[bot]
	return if now then now.rev or -1 else -1
end

function M.generation(bot: string?): number
	if bot == nil then
		return -1
	end
	local now = REVS:get()[bot]
	return if now then now.gen or -1 else -1
end

-- A control's handler with its value (nil, a string, a boolean, a number, or
-- `{ x, y }`), then the view rendered again.
function M.event(bot: string?, handler: number?, arg: any?): ()
	if bot == nil or handler == nil then
		return
	end
	pcall(ui.invoke, "dashboards.event", { bot = bot, h = handler, arg = arg })
end

-- A canvas's drawing at a size and time (`{ cmds, pointer }` or `{ error }`).
function M.draw(bot: string?, arg: any): any
	local drawn = ask_now("dashboards.draw", { bot = bot, table.unpack(arg or {}) })
	if type(drawn) == "table" then
		return drawn
	end
	return nil
end

-- What the page asked for since the last read: `{ { what, id? }, … }`.
function M.asks(bot: string?): { Ask }
	if bot == nil or bot == "" then
		return {}
	end
	local asks = ask_now("dashboards.ask", { bot = bot })
	if type(asks) == "table" then
		return asks
	end
	return {}
end

-- The page is gone from the screen: its VM may go with it.
function M.release(bot: string?): ()
	if bot == nil or bot == "" then
		return
	end
	pcall(ui.invoke, "dashboards.release", { bot = bot })
end

return M

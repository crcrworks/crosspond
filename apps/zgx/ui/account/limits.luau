-- The thread limits for bots (issue #406, revised by #453): how many of one bot
-- may be open at once, and how many one task may hold.
--
-- There is no per-turn cap. It used to be 3, and it refused ordinary work — a
-- thread stopped and restarted as another subbot, a `start_task` after a
-- `create_thread` — while the open cap already bounds a runaway loop and gives
-- its slot back when a thread settles.
--
-- Two tiers, resolved by the engine in one order — the bot's own overrides,
-- then this device's defaults, then the built-in ones (6, 12). Nothing here
-- decides a number; this store only carries what the engine holds, so the
-- settings pages and the bot's pane show one answer.
--
--   limits.now             this device's defaults, as last read:
--                          `{ state, settings, resolved }`, where `settings` is
--                          what the person chose here (a field absent is the
--                          built-in default) and `resolved` is what a bot with
--                          no override is actually held to
--   limits.load()          read them (the page's first look, and after a write)
--   limits.set(settings)   a promise of the status now; the engine checks the
--                          ranges (1..=24, 1..=48) and refuses the rest by
--                          name, so this store holds no rule of its own
--   limits.of(bot)         a bot's own overrides (`sessions.Bot.threadLimits`),
--                          nil for one that overrides nothing
--   limits.write(bot, limits)  a promise of the bot's row: the caps, a field
--                          nil to follow the device's
--   limits.resolved(bot)   what `bot` is held to: its own value, then this
--                          device's, then the built-in default — the same
--                          fall-through the engine's admission check makes,
--                          for a pane that has to say which number will bite
--   limits.range           the ranges, as the constants declare them
--
-- The device's defaults are the engine's file on this device
-- (`thread-limits.json`), written through `SetThreadLimits`; a
-- bot's own are a field on its synced row, written through
-- `SetBotThreadLimits`. Both are the person's: no agent writes either.

local sessions = require("@account/sessions")

local M = {}

-- The two caps, in the order every surface reads them: the one every bot thread
-- counts against, then the one a task's container counts.
export type Limits = { openPerBot: number?, maxPerTask: number? }
export type Resolved = { openPerBot: number, maxPerTask: number }
export type Now = { state: string, settings: Limits, resolved: Resolved }

-- The built-in defaults and the inclusive bounds, as `crates/proto`'s
-- `bot_thread.rs` declares them: the stepper's own limits, and what a pane says
-- when it has to explain the range.
M.range = {
	openPerBot = { default = 6, min = 1, max = 24 },
	maxPerTask = { default = 12, min = 1, max = 48 },
}

local function resolved_of(row: any): Resolved
	local source = if type(row) == "table" and type(row.resolved) == "table" then row.resolved else nil
	local function pick(key: string): number
		if source and type(source[key]) == "number" then
			return source[key]
		end
		return (M.range :: any)[key].default
	end
	return { openPerBot = pick("openPerBot"), maxPerTask = pick("maxPerTask") }
end

-- This device's answer wraps what was chosen in `settings` (`GetThreadLimits`
-- answers `{ state, settings, resolved }`), so a page reads it one field down.
-- A bot's row is not that shape — `sessions.Bot.threadLimits` is the flat
-- `{openPerBot?, maxPerTask?}` — and `overrides_of` reads it as it is:
-- handing it to this parser would find no `settings` and call every cap unset.
local function settings_of(row: any): Limits
	local source = if type(row) == "table" and type(row.settings) == "table" then row.settings else {}
	local function pick(key: string): number?
		if type(source[key]) == "number" then
			return source[key]
		end
		return nil
	end
	return { openPerBot = pick("openPerBot"), maxPerTask = pick("maxPerTask") }
end

-- A bot's own overrides: the same fields, but on the flat row itself
-- (`sessions.Bot.threadLimits`), which has no `settings` wrapper around them.
local function overrides_of(row: any): Limits
	local source = if type(row) == "table" then row else {}
	local function pick(key: string): number?
		if type(source[key]) == "number" then
			return source[key]
		end
		return nil
	end
	return { openPerBot = pick("openPerBot"), maxPerTask = pick("maxPerTask") }
end

M.now = ui.shared("bot_thread_limits", {
	state = "looking",
	settings = {},
	resolved = { openPerBot = 6, maxPerTask = 12 },
} :: Now)

function M.load()
	-- (A host without the action — a fixture's, a test's — keeps what it has
	-- rather than the page failing.)
	local ok, promise = pcall(ui.call, "settings.engine", { method = "GetThreadLimits", params = {} })
	if not ok then
		return
	end
	promise:after(function(row: any)
		M.now:set({
			state = "ready",
			settings = settings_of(row),
			resolved = resolved_of(row),
		})
	end, function()
		M.now:set({ state = "failed", settings = M.now:peek().settings, resolved = M.now:peek().resolved })
	end)
end

-- Write this device's defaults: `{ openPerBot?, maxPerTask? }`, a field nil for
-- "the built-in default". The promise rejects with the engine's words when a
-- value is out of range.
function M.set(settings: Limits): any
	local promise = ui.call("settings.engine", {
		method = "SetThreadLimits",
		params = { settings = settings },
	})
	promise:after(function(row: any)
		M.now:set({ state = "ready", settings = settings_of(row), resolved = resolved_of(row) })
	end)
	return promise
end

-- A bot's own overrides, from its flat row (`sessions.Bot.threadLimits`):
-- `{openPerBot?, maxPerTask?}`, a field nil for "follow the device".
function M.of(bot: sessions.Bot): Limits
	return overrides_of(bot.threadLimits)
end

-- Write one bot's overrides. The bot's row comes back through `WatchBots`, as
-- everything of a bot does.
function M.write(bot: string, limits: Limits): any
	return ui.call("sessions.set_bot_thread_limits", {
		bot = bot,
		openPerBot = limits.openPerBot,
		maxPerTask = limits.maxPerTask,
	})
end

-- What `bot` is held to: its own value, then this device's, then the built-in
-- default — read off `sessions`' rows, so a pane does not need a second read of
-- the engine.
function M.resolved(bot: sessions.Bot): Resolved
	local own = M.of(bot)
	local device = M.now:peek().settings
	local function pick(key: string): number
		local range = (M.range :: any)[key]
		local value = if own[key] ~= nil then own[key] else device[key]
		if type(value) == "number" and value >= range.min and value <= range.max then
			return value
		end
		return range.default
	end
	return { openPerBot = pick("openPerBot"), maxPerTask = pick("maxPerTask") }
end

return M
